//! Local vector store for real semantic search -- architecture doc §5.2's
//! LanceDB-backed embedding storage. Lives at
//! `~/Library/Application Support/Jellysync/vectors.lance`, alongside the
//! SQLite database (same storage-location rule as `storage.rs`): rows here
//! are keyed by the SQLite `events.id` they belong to, so a search hit is
//! joined back to the real row (app name, window title, full content) in
//! `storage.rs` rather than duplicating that data here.
//!
//! **Known gap, not quietly skipped:** the architecture doc calls for an
//! "encrypted LanceDB volume." LanceDB has no built-in at-rest encryption,
//! and this module doesn't add one -- unlike `storage.rs`, which is
//! genuinely SQLCipher-encrypted. Embedding vectors alone are not
//! text-reconstructible in any straightforward way, which makes this a
//! lower-severity gap than an unencrypted events table would be, but it is
//! still a real, tracked gap against the doc's stated requirement.

// Imported through lancedb's own re-export (not a direct arrow-array/
// arrow-schema dependency) so the arrow types are guaranteed to be the
// exact same crate version lancedb itself was built against -- lancedb's
// own docs call out that a separately-declared arrow dependency can
// silently resolve to a different version and produce baffling "expected
// Schema, found Schema" type errors. See lancedb/lancedb#3575.
use lancedb::arrow::arrow_array::types::Float32Type;
use lancedb::arrow::arrow_array::{Float32Array, Int64Array, RecordBatch, RecordBatchIterator};
use lancedb::arrow::arrow_schema::{DataType, Field, Schema};
use lancedb::query::{ExecutableQuery, QueryBase};
use lancedb::{Connection, DistanceType, Table, connect};
use std::path::PathBuf;
use std::sync::Arc;

const TABLE_NAME: &str = "events";
const QUESTIONS_TABLE: &str = "hype_questions";

pub struct VectorStore {
    table: Table,
    /// HyPE (hypothetical prompt embeddings, RAG order #5): questions a
    /// local model generated at INDEX time, each embedded and pointing
    /// back at its source (a conversation, a task). Retrieval against
    /// this table is question-to-question matching -- precisely the
    /// style gap a spoken query has against captured prose, paid for
    /// when the machine is idle instead of when the user is waiting.
    questions: Table,
    dimension: usize,
}

fn vector_db_path() -> PathBuf {
    crate::app_paths::vectors_dir()
}

fn question_schema(dimension: usize) -> Arc<Schema> {
    Arc::new(Schema::new(vec![
        Field::new("kind", DataType::Utf8, false),
        Field::new("ref_id", DataType::Utf8, false),
        Field::new("question", DataType::Utf8, false),
        Field::new(
            "vector",
            DataType::FixedSizeList(
                Arc::new(Field::new("item", DataType::Float32, true)),
                dimension as i32,
            ),
            false,
        ),
    ]))
}

fn schema(dimension: usize) -> Arc<Schema> {
    Arc::new(Schema::new(vec![
        Field::new("id", DataType::Int64, false),
        Field::new(
            "vector",
            DataType::FixedSizeList(
                Arc::new(Field::new("item", DataType::Float32, true)),
                dimension as i32,
            ),
            false,
        ),
    ]))
}

impl VectorStore {

    /// Opens the real store at the one width the app embeds at.
    ///
    /// Deliberately takes no dimension. It used to, and callers disagreed:
    /// `lib.rs` passed the on-device encoder's 512 while the job worker
    /// wrote 1536, so every launch rebuilt -- and emptied -- the index the
    /// worker had just paid to fill. Tests that need a specific width use
    /// `open_at`.
    pub async fn open() -> Self {
        let path = vector_db_path();
        Self::open_at(
            path.to_str().expect("non-UTF8 vector store path"),
            crate::openai::EMBED_DIMENSION,
        )
        .await
    }

    pub(crate) async fn open_at(uri: &str, dimension: usize) -> Self {
        let db: Connection = connect(uri).execute().await.expect("failed to open LanceDB");

        let existing = db.table_names().execute().await.unwrap_or_default();
        // A table built for a different model is not usable, and silently
        // opening it turns every write into a rejected append. Replaced
        // rather than migrated: vectors from another encoder could not be
        // compared against these even if the widths matched.
        // Both tables, not just the events one. On 2026-09-14 the events
        // index was rebuilt for the switch to a 1536-wide cloud model and
        // the questions index was left at 512 -- every HyPE write was then
        // rejected for a schema mismatch and the error only logged.
        for name in [TABLE_NAME, QUESTIONS_TABLE] {
            if !existing.iter().any(|n| n == name) {
                continue;
            }
            let Ok(t) = db.open_table(name).execute().await else { continue };
            let width = t.schema().await.ok().and_then(|s| {
                s.field_with_name("vector").ok().and_then(|f| match f.data_type() {
                    lancedb::arrow::arrow_schema::DataType::FixedSizeList(_, n) => Some(*n as usize),
                    _ => None,
                })
            });
            if width.is_some_and(|w| w != dimension) {
                println!(
                    "[vector_store] {name} is {:?}-wide but the model is {dimension}-wide -- rebuilding",
                    width
                );
                let _ = db.drop_table(name, &[]).await;
            }
        }
        let existing = db.table_names().execute().await.unwrap_or_default();
        let table = if existing.iter().any(|n| n == TABLE_NAME) {
            db.open_table(TABLE_NAME)
                .execute()
                .await
                .expect("failed to open existing vector table")
        } else {
            db.create_empty_table(TABLE_NAME, schema(dimension))
                .execute()
                .await
                .expect("failed to create vector table")
        };
        let questions = if existing.iter().any(|n| n == QUESTIONS_TABLE) {
            db.open_table(QUESTIONS_TABLE)
                .execute()
                .await
                .expect("failed to open questions table")
        } else {
            db.create_empty_table(QUESTIONS_TABLE, question_schema(dimension))
                .execute()
                .await
                .expect("failed to create questions table")
        };

        Self { table, questions, dimension }
    }

    /// Drops every entry of one kind ("gcal", "gdoc") -- for removing what
    /// a disconnected Google app put in memory.
    pub async fn delete_questions_of_kind(&self, kind: &str) {
        let _ = self.questions.delete(&format!("kind = '{}'", kind.replace('\'', "''"))).await;
    }

    /// Replaces every HyPE question for one source -- regeneration is
    /// delete-then-add, so a conversation whose meaning drifted never
    /// keeps stale entry points.
    ///
    /// Returns an error rather than logging one, for the same reason
    /// `upsert_many` does: a swallowed write error here leaves the caller
    /// reporting "N questions indexed" over an empty table.
    pub async fn replace_questions(
        &self,
        kind: &str,
        ref_id: &str,
        rows: &[(String, Vec<f32>)],
    ) -> Result<(), String> {
        if let Some((_, v)) = rows.iter().find(|(_, v)| v.len() != self.dimension) {
            return Err(format!(
                "question vector is {} wide but the index is {}",
                v.len(),
                self.dimension
            ));
        }
        let kind_escaped = kind.replace('\'', "''");
        let ref_escaped = ref_id.replace('\'', "''");
        let _ = self
            .questions
            .delete(&format!("kind = '{kind_escaped}' AND ref_id = '{ref_escaped}'"))
            .await;
        if rows.is_empty() {
            return Ok(());
        }
        use lancedb::arrow::arrow_array::{FixedSizeListArray, StringArray};
        let vectors = FixedSizeListArray::from_iter_primitive::<Float32Type, _, _>(
            rows.iter().map(|(_, v)| Some(v.iter().map(|x| Some(*x)).collect::<Vec<_>>())),
            self.dimension as i32,
        );
        let batch = RecordBatch::try_new(
            question_schema(self.dimension),
            vec![
                Arc::new(StringArray::from(vec![kind; rows.len()])),
                Arc::new(StringArray::from(vec![ref_id; rows.len()])),
                Arc::new(StringArray::from(rows.iter().map(|(q, _)| q.as_str()).collect::<Vec<_>>())),
                Arc::new(vectors),
            ],
        )
        .expect("failed to build questions batch");
        self.questions
            .add(batch)
            .execute()
            .await
            .map(|_| ())
            .map_err(|e| format!("replace_questions failed for {} row(s): {e}", rows.len()))
    }

    /// Nearest question entry points for a query vector: (kind, ref_id,
    /// distance), ascending by distance.
    pub async fn search_questions(&self, query_vector: &[f32], k: usize) -> Vec<(String, String, f32)> {
        self.search_questions_of(query_vector, &[], k).await
    }

    /// The same, restricted to some kinds. One index holds prose (a
    /// summary, a person's blurb) and questions (HyPE), which sit at
    /// different distances from a query; asking for them separately, each
    /// with its own k, is how a person never crowds a conversation out of
    /// one shared top-8 or the other way round. An empty `kinds` is all.
    pub async fn search_questions_of(&self, query_vector: &[f32], kinds: &[&str], k: usize) -> Vec<(String, String, f32)> {
        use futures::TryStreamExt;
        use lancedb::arrow::arrow_array::StringArray;
        use lancedb::query::QueryBase;
        let mut q = self.questions.query();
        if !kinds.is_empty() {
            let list = kinds.iter().map(|k| format!("'{}'", k.replace('\'', "''"))).collect::<Vec<_>>().join(", ");
            q = q.only_if(format!("kind IN ({list})"));
        }
        let Ok(query) = q.limit(k).nearest_to(query_vector).map(|q| q.distance_type(DistanceType::Cosine)) else {
            return Vec::new();
        };
        let Ok(stream) = query.execute().await else {
            return Vec::new();
        };
        let Ok(batches) = stream.try_collect::<Vec<RecordBatch>>().await else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for batch in batches {
            let kinds = batch.column_by_name("kind").and_then(|c| c.as_any().downcast_ref::<StringArray>());
            let refs = batch.column_by_name("ref_id").and_then(|c| c.as_any().downcast_ref::<StringArray>());
            let dists = batch
                .column_by_name("_distance")
                .and_then(|c| c.as_any().downcast_ref::<Float32Array>());
            if let (Some(kinds), Some(refs), Some(dists)) = (kinds, refs, dists) {
                for i in 0..batch.num_rows() {
                    out.push((kinds.value(i).to_string(), refs.value(i).to_string(), dists.value(i)));
                }
            }
        }
        out
    }

    fn batch_for(&self, id: i64, vector: &[f32]) -> RecordBatch {
        self.batch_for_many(std::slice::from_ref(&(id, vector.to_vec())))
    }

    fn batch_for_many(&self, rows: &[(i64, Vec<f32>)]) -> RecordBatch {
        RecordBatch::try_new(
            schema(self.dimension),
            vec![
                Arc::new(Int64Array::from(rows.iter().map(|(id, _)| *id).collect::<Vec<_>>())),
                Arc::new(
                    lancedb::arrow::arrow_array::FixedSizeListArray::from_iter_primitive::<
                        Float32Type,
                        _,
                        _,
                    >(
                        rows.iter()
                            .map(|(_, v)| Some(v.iter().map(|x| Some(*x)).collect::<Vec<_>>()))
                            .collect::<Vec<_>>(),
                        self.dimension as i32,
                    ),
                ),
            ],
        )
        .expect("failed to build vector RecordBatch")
    }

    /// Appends brand-new rows in one write. This is the hot path: every
    /// captured event gets a vector exactly once, and `events.id` is a
    /// fresh autoincrement id, so plain `add` (an append) is correct.
    ///
    /// **Why this exists instead of calling `upsert` per event:** a
    /// `merge_insert` has to look for an existing row, which costs a table
    /// scan. Measured live 2026-08-25: one upsert per event ran 40ms on an
    /// empty table and 663ms at ~1,800 rows, and that single call was the
    /// app's whole CPU profile. Appending a batch is flat in table size.
    #[cfg(test)]
    pub async fn add_new(&self, rows: &[(i64, Vec<f32>)]) {
        if rows.is_empty() {
            return;
        }
        let batch = self.batch_for_many(rows);
        if let Err(e) = self.table.add(batch).execute().await {
            eprintln!("[vector_store] add_new failed for {} row(s): {e}", rows.len());
        }
    }

    /// Compacts the many small files that appends create, and prunes old
    /// dataset versions. Every write in LanceDB is additive and lands in
    /// its own file (see `OptimizeAction::Compact`'s own docs), so a
    /// capture-rate workload must run this periodically or reads and
    /// writes both degrade and the directory grows without bound.
    pub async fn optimize(&self) {
        use lancedb::table::optimize::{Duration, OptimizeAction};

        match self
            .table
            .optimize(OptimizeAction::Compact { options: Default::default(), remap_options: None })
            .await
        {
            Ok(stats) => println!(
                "[vector_store] compaction: {:?}",
                stats.compaction.map(|c| (c.fragments_removed, c.fragments_added, c.files_removed, c.files_added))
            ),
            Err(e) => {
                eprintln!("[vector_store] compaction failed: {e}");
                return;
            }
        }
        // Compaction merges the data files but leaves every superseded
        // version behind, and a version's manifest lists every fragment
        // alive at the time -- so a store written one-append-at-a-time
        // accumulates manifests that are individually huge. Measured live
        // 2026-08-26: 11MB of data files but **140MB of `_versions`**.
        // `OptimizeAction::All` will not touch them: its prune spares
        // anything younger than 7 days.
        //
        // `delete_unverified` is required to remove versions younger than
        // that, and is safe here only because this process is the sole
        // writer (one app instance, one job worker, and this call runs on
        // that same worker thread). The 10-minute floor is the margin for
        // a concurrent *reader* -- a `search` from a command handler --
        // still holding a version it opened moments ago.
        match self
            .table
            .optimize(OptimizeAction::Prune {
                older_than: Some(Duration::minutes(10)),
                delete_unverified: Some(true),
                error_if_tagged_old_versions: Some(false),
            })
            .await
        {
            Ok(stats) => println!(
                "[vector_store] optimized; prune stats: {:?}",
                stats.prune.map(|p| (p.bytes_removed, p.old_versions))
            ),
            Err(e) => eprintln!("[vector_store] prune failed: {e}"),
        }
    }

    /// How many data files the table is spread across. Every append (and
    /// every `merge_insert` the old code did per event) writes its own
    /// file, and each one adds manifest work to *subsequent* writes -- a
    /// store left fragmented by an earlier build stays slow until it is
    /// compacted, which is why this is checked at startup and not only on
    /// the every-N-appends counter. Read straight off the filesystem
    /// because it must be cheap enough to call on every boot.
    pub fn fragment_count(&self) -> usize {
        let dir = vector_db_path().join(format!("{TABLE_NAME}.lance")).join("data");
        std::fs::read_dir(dir).map(|entries| entries.count()).unwrap_or(0)
    }

    /// Rows currently in the events table. Also read at startup: an empty
    /// index beside a database that believes it is indexed is re-seeded.
    pub async fn row_count(&self) -> usize {
        self.table.count_rows(None).await.unwrap_or(0)
    }

    /// Upserts by SQLite `events.id` -- the update path (re-embedding an
    /// id that already has a vector). Costs a table scan; the capture hot
    /// path uses `add_new` instead. Covers both a brand-new event and a
    /// §2.4 recapture merge (whose content, and therefore embedding,
    /// changed) with one call, since `merge_insert` handles "insert if
    /// absent, update if present" as a single atomic operation.
    /// As `add_new`, but replaces rows whose id already exists -- the
    /// re-embed migration path (see jobs.rs), where doubling a vector
    /// would make an event match twice as hard as its neighbors.
    /// Returns an error rather than logging one.
    ///
    /// This used to `eprintln!` and return `()`. On 2026-09-14 that let a
    /// seed run mark 2,546 events as embedded while every write was being
    /// rejected for a schema mismatch -- the events were flagged done,
    /// nothing was stored, and the run reported success. A write that fails
    /// must be visible to the caller that decides whether the work is
    /// finished.
    pub async fn upsert_many(&self, rows: &[(i64, Vec<f32>)]) -> Result<(), String> {
        if rows.is_empty() {
            return Ok(());
        }
        let batch = self.batch_for_many(rows);
        let schema = batch.schema();
        let reader = RecordBatchIterator::new(vec![Ok(batch)], schema);
        let mut builder = self.table.merge_insert(&["id"]);
        builder.when_matched_update_all(None).when_not_matched_insert_all();
        builder
            .execute(Box::new(reader))
            .await
            .map(|_| ())
            .map_err(|e| format!("upsert_many failed for {} row(s): {e}", rows.len()))
    }

    pub async fn upsert(&self, id: i64, vector: &[f32]) {
        let batch = self.batch_for(id, vector);
        let schema = batch.schema();
        let reader = RecordBatchIterator::new(vec![Ok(batch)], schema);

        let mut builder = self.table.merge_insert(&["id"]);
        builder.when_matched_update_all(None).when_not_matched_insert_all();
        builder
            .execute(Box::new(reader))
            .await
            .expect("failed to upsert vector");
    }

    /// Nearest-neighbor search by cosine/L2 distance (LanceDB's default
    /// index metric) -- returns `(events.id, distance)` pairs, ascending by
    /// distance (closest first). Joined back to real event rows by the
    /// caller (`storage::Storage`), never returns content itself -- this
    /// store only ever holds ids and vectors.
    pub async fn search(&self, query_vector: &[f32], k: usize) -> Vec<(i64, f32)> {
        use futures::TryStreamExt;

        // Cosine, matching how `embeddings::cosine_similarity` was
        // validated -- LanceDB defaults to L2, which would silently rank
        // results differently than the metric these vectors were tuned
        // against (mean-pooled token vectors, not unit-normalized).
        let Ok(query) = self
            .table
            .query()
            .limit(k)
            .nearest_to(query_vector)
            .map(|q| q.distance_type(DistanceType::Cosine))
        else {
            return Vec::new();
        };
        let Ok(stream) = query.execute().await else {
            return Vec::new();
        };
        let Ok(batches) = stream.try_collect::<Vec<RecordBatch>>().await else {
            return Vec::new();
        };

        let mut results = Vec::new();
        for batch in batches {
            let Some(ids) = batch
                .column_by_name("id")
                .and_then(|c| c.as_any().downcast_ref::<Int64Array>())
            else {
                continue;
            };
            let Some(distances) = batch
                .column_by_name("_distance")
                .and_then(|c| c.as_any().downcast_ref::<Float32Array>())
            else {
                continue;
            };
            for i in 0..batch.num_rows() {
                results.push((ids.value(i), distances.value(i)));
            }
        }
        results
    }

    /// Deletes rows by SQLite `events.id` -- the LanceDB half of
    /// `Storage::purge_events_older_than`'s cleanup. `events_fts`
    /// (`storage.rs`) cleans itself up via its own AFTER DELETE trigger;
    /// this store has no equivalent since it isn't SQL-backed, so its
    /// caller (`capture.rs`'s retention pass) has to purge it explicitly
    /// with the same id list. Best-effort: a failed delete here leaves an
    /// orphaned vector row pointing at an events.id that no longer
    /// exists, which `Storage::get_events_by_ids` already silently drops
    /// (see its doc comment) -- not correctness-critical, so this doesn't
    /// panic the whole purge over it.
    pub async fn delete_ids(&self, ids: &[i64]) {
        if ids.is_empty() {
            return;
        }
        let predicate = format!(
            "id IN ({})",
            ids.iter().map(i64::to_string).collect::<Vec<_>>().join(",")
        );
        if let Err(e) = self.table.delete(predicate.as_str()).await {
            eprintln!("[vector_store] delete_ids failed: {e}");
        }
    }
}

#[cfg(test)]
mod tests {

    use super::*;
    use crate::embeddings;

    // Real integration test: a real temp LanceDB table, real
    // NLContextualEmbedding vectors (not synthetic/random ones), proving
    // the whole open -> upsert -> search path actually returns the
    // semantically closest row, not just that it type-checks.
    #[tokio::test]
    async fn add_new_batches_rows_and_search_still_ranks_them() {
        let dir = std::env::temp_dir().join(format!("jellysync-vector-batch-{}", uuid::Uuid::new_v4()));
        let store = VectorStore::open_at(dir.to_str().unwrap(), embeddings::dimension()).await;
        let rows = vec![
            (10, embeddings::embed("the cat sat on the warm windowsill")),
            (11, embeddings::embed("quarterly revenue projections for the eastern region")),
            (12, embeddings::embed("it rained heavily across the coast all afternoon")),
        ];
        store.add_new(&rows).await;
        assert_eq!(store.row_count().await, 3, "one batched append writes every row");
        let results = store.search(&embeddings::embed("a kitten resting on a sunny window ledge"), 3).await;
        assert_eq!(results[0].0, 10);
        // Compaction keeps the data intact.
        store.optimize().await;
        assert_eq!(store.row_count().await, 3);
        assert_eq!(store.search(&embeddings::embed("a kitten on a window ledge"), 1).await[0].0, 10);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// One index holds prose and questions of several kinds; a search
    /// restricted to a kind never returns another, however close.
    #[tokio::test]
    async fn question_search_can_be_restricted_to_a_kind() {
        let dir = std::env::temp_dir().join(format!("jellysync-vector-kinds-{}", uuid::Uuid::new_v4()));
        let store = VectorStore::open_at(dir.to_str().unwrap(), embeddings::dimension()).await;
        let cat = embeddings::embed("the cat sat on the warm windowsill");
        store.replace_questions("person", "p1", &[("the cat sat on the warm windowsill".into(), cat.clone())]).await.unwrap();
        store.replace_questions("conv", "c1", &[("the cat sat on the warm windowsill".into(), cat.clone())]).await.unwrap();
        store
            .replace_questions("summary", "s1", &[("quarterly revenue projections".into(), embeddings::embed("quarterly revenue projections"))])
            .await
            .unwrap();

        let all = store.search_questions(&cat, 5).await;
        assert_eq!(all.len(), 3);
        let people = store.search_questions_of(&cat, &["person"], 5).await;
        assert_eq!(people.len(), 1);
        assert_eq!((people[0].0.as_str(), people[0].1.as_str()), ("person", "p1"));
        let two = store.search_questions_of(&cat, &["person", "conv"], 5).await;
        assert_eq!(two.len(), 2);
        assert!(two.iter().all(|(k, _, _)| k != "summary"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn search_returns_the_semantically_closest_row() {
        let dir = std::env::temp_dir().join(format!("jellysync-vector-test-{}", uuid::Uuid::new_v4()));
        let store = VectorStore::open_at(dir.to_str().unwrap(), embeddings::dimension()).await;

        let cat_vec = embeddings::embed("the cat sat on the warm windowsill");
        let sales_vec = embeddings::embed("quarterly revenue projections for the eastern region");
        let weather_vec = embeddings::embed("it rained heavily across the coast all afternoon");

        store.upsert(1, &cat_vec).await;
        store.upsert(2, &sales_vec).await;
        store.upsert(3, &weather_vec).await;

        let query_vec = embeddings::embed("a kitten resting on a sunny window ledge");
        let results = store.search(&query_vec, 3).await;

        assert_eq!(results.len(), 3, "expected all 3 rows back for k=3");
        let closest_id = results[0].0;
        assert_eq!(
            closest_id, 1,
            "expected the cat/kitten row (id 1) to be the closest match to a kitten query, got id {closest_id}"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}
