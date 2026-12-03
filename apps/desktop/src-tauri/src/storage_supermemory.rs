//! What the Supermemory connection keeps (`supermemory.rs`), on this Mac in
//! the same encrypted database as everything else.
//!
//! * A document read from the person's Supermemory is one row, cut into
//!   parts of a few thousand characters. Each part is its own entry in the
//!   memory index (kind "smdoc", id "<doc>#<n>"), so a line deep in a long
//!   page is found, not only its opening (Drive keeps one entry per file).
//! * What Jelly saved to their Supermemory ("Keep a copy") is
//!   remembered by our own id and a hash, so only changes are sent and a
//!   row gone from Jelly can be removed there too.

use super::{index_hash, split_parts, NoteHit, PendingNote, Storage};
use rusqlite::{params, Connection};

pub(super) fn create_tables(conn: &Connection) {
    let _ = conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS supermemory_docs (
             key         TEXT PRIMARY KEY,
             namespace   TEXT NOT NULL,
             doc_id      TEXT NOT NULL,
             title       TEXT NOT NULL DEFAULT '',
             kind        TEXT NOT NULL DEFAULT '',
             url         TEXT,
             updated_ms  INTEGER NOT NULL,
             text_hash   TEXT NOT NULL,
             seen_ms     INTEGER NOT NULL,
             learned_hash TEXT
         );
         CREATE INDEX IF NOT EXISTS smdoc_ns ON supermemory_docs (namespace);
         CREATE TABLE IF NOT EXISTS supermemory_doc_parts (
             id           TEXT PRIMARY KEY,
             doc_key      TEXT NOT NULL,
             n            INTEGER NOT NULL,
             text         TEXT NOT NULL,
             indexed_hash TEXT
         );
         CREATE INDEX IF NOT EXISTS smpart_doc ON supermemory_doc_parts (doc_key);
         CREATE TABLE IF NOT EXISTS supermemory_pushed (
             id        TEXT PRIMARY KEY,
             hash      TEXT NOT NULL,
             pushed_ms INTEGER NOT NULL
         );",
    );
    // Added the same day the table was made (2026-11-07): which text of a
    // document Jelly last learned from.
    let _ = conn.execute("ALTER TABLE supermemory_docs ADD COLUMN learned_hash TEXT", []);
}

/// A document for Jelly to learn from: its key, title, text and date.
#[derive(Debug, Clone)]
pub struct SmToLearn {
    pub key: String,
    pub title: String,
    pub text: String,
    pub updated_ms: i64,
    pub hash: String,
}

/// How much of one document Jelly learns from.
pub const LEARN_CHARS: usize = 6_000;

/// A document as read from Supermemory.
#[derive(Debug, Clone, Default)]
pub struct SmDoc {
    pub namespace: String,
    pub doc_id: String,
    pub title: String,
    pub kind: String,
    pub url: Option<String>,
    pub updated_ms: i64,
    pub text: String,
}

impl SmDoc {
    pub fn key(&self) -> String {
        format!("{}:{}", self.namespace, self.doc_id)
    }
}

impl Storage {
    /// Keeps a document and its parts. Returns false when nothing changed.
    pub fn upsert_supermemory_doc(&self, d: &SmDoc, now_ms: i64) -> bool {
        let key = d.key();
        let hash = index_hash(&format!("{}\n{}", d.title, d.text));
        let conn = self.conn.lock().unwrap();
        let stored: Option<String> = conn.query_row("SELECT text_hash FROM supermemory_docs WHERE key = ?1", [&key], |r| r.get(0)).ok();
        if stored.as_deref() == Some(hash.as_str()) {
            let _ = conn.execute("UPDATE supermemory_docs SET seen_ms = ?1 WHERE key = ?2", params![now_ms, key]);
            return false;
        }
        let _ = conn.execute(
            "INSERT INTO supermemory_docs (key, namespace, doc_id, title, kind, url, updated_ms, text_hash, seen_ms)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9)
             ON CONFLICT(key) DO UPDATE SET title=excluded.title, kind=excluded.kind, url=excluded.url,
               updated_ms=excluded.updated_ms, text_hash=excluded.text_hash, seen_ms=excluded.seen_ms",
            params![key, d.namespace, d.doc_id, d.title, d.kind, d.url, d.updated_ms, hash, now_ms],
        );
        let _ = conn.execute("DELETE FROM supermemory_doc_parts WHERE doc_key = ?1", [&key]);
        for (n, part) in split_parts(&d.text).iter().enumerate() {
            let _ = conn.execute(
                "INSERT INTO supermemory_doc_parts (id, doc_key, n, text) VALUES (?1,?2,?3,?4)",
                params![format!("{key}#{n}"), key, n as i64, part],
            );
        }
        true
    }

    /// When a document was last read, to skip ones unchanged since.
    pub fn supermemory_doc_updated(&self, namespace: &str, doc_id: &str) -> Option<i64> {
        let conn = self.conn.lock().unwrap();
        conn.query_row("SELECT updated_ms FROM supermemory_docs WHERE key = ?1", [format!("{namespace}:{doc_id}")], |r| r.get(0)).ok()
    }

    /// Marks a document as still there without rereading it.
    pub fn touch_supermemory_doc(&self, namespace: &str, doc_id: &str, now_ms: i64) {
        let conn = self.conn.lock().unwrap();
        let _ = conn.execute("UPDATE supermemory_docs SET seen_ms = ?1 WHERE key = ?2", params![now_ms, format!("{namespace}:{doc_id}")]);
    }

    /// Drops the documents of a namespace that a full read no longer saw.
    /// Returns the part ids removed, so their vectors go too.
    pub fn drop_unseen_supermemory_docs(&self, namespace: &str, seen_before: i64) -> Vec<String> {
        let conn = self.conn.lock().unwrap();
        let keys: Vec<String> = conn
            .prepare("SELECT key FROM supermemory_docs WHERE namespace = ?1 AND seen_ms < ?2")
            .and_then(|mut st| st.query_map(params![namespace, seen_before], |r| r.get(0))?.collect())
            .unwrap_or_default();
        let mut parts = Vec::new();
        for k in &keys {
            parts.extend(
                conn.prepare("SELECT id FROM supermemory_doc_parts WHERE doc_key = ?1")
                    .and_then(|mut st| st.query_map([k], |r| r.get::<_, String>(0))?.collect::<Result<Vec<_>, _>>())
                    .unwrap_or_default(),
            );
            let _ = conn.execute("DELETE FROM supermemory_doc_parts WHERE doc_key = ?1", [k]);
            let _ = conn.execute("DELETE FROM supermemory_docs WHERE key = ?1", [k]);
        }
        parts
    }

    /// The namespaces documents were read from.
    pub fn supermemory_namespaces(&self) -> Vec<String> {
        let conn = self.conn.lock().unwrap();
        conn.prepare("SELECT DISTINCT namespace FROM supermemory_docs")
            .and_then(|mut st| st.query_map([], |r| r.get(0))?.collect())
            .unwrap_or_default()
    }

    /// The original's link for a part, when Supermemory had one.
    pub fn supermemory_part_url(&self, part_id: &str) -> Option<String> {
        let conn = self.conn.lock().unwrap();
        conn.query_row(
            "SELECT d.url FROM supermemory_doc_parts p JOIN supermemory_docs d ON d.key = p.doc_key WHERE p.id = ?1",
            [part_id],
            |r| r.get::<_, Option<String>>(0),
        )
        .ok()
        .flatten()
    }

    /// Documents updated since `since_ms` whose current text Jelly has not
    /// learned from yet, newest first.
    pub fn supermemory_docs_to_learn(&self, since_ms: i64, limit: usize) -> Vec<SmToLearn> {
        let conn = self.conn.lock().unwrap();
        let docs: Vec<(String, String, i64, String)> = conn
            .prepare(
                "SELECT key, title, updated_ms, text_hash FROM supermemory_docs
                 WHERE updated_ms >= ?1 AND (learned_hash IS NULL OR learned_hash <> text_hash)
                 ORDER BY updated_ms DESC LIMIT ?2",
            )
            .and_then(|mut st| st.query_map(params![since_ms, limit as i64], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?.collect())
            .unwrap_or_default();
        docs.into_iter()
            .map(|(key, title, updated_ms, hash)| {
                let parts: Vec<String> = conn
                    .prepare("SELECT text FROM supermemory_doc_parts WHERE doc_key = ?1 ORDER BY n")
                    .and_then(|mut st| st.query_map([&key], |r| r.get(0))?.collect())
                    .unwrap_or_default();
                let text: String = parts.join("\n").chars().take(LEARN_CHARS).collect();
                SmToLearn { key, title, text, updated_ms, hash }
            })
            .collect()
    }

    pub fn mark_supermemory_doc_learned(&self, key: &str, hash: &str) {
        let conn = self.conn.lock().unwrap();
        let _ = conn.execute("UPDATE supermemory_docs SET learned_hash = ?1 WHERE key = ?2", params![hash, key]);
    }

    pub fn supermemory_doc_count(&self) -> i64 {
        let conn = self.conn.lock().unwrap();
        conn.query_row("SELECT COUNT(*) FROM supermemory_docs", [], |r| r.get(0)).unwrap_or(0)
    }

    /// Parts not yet in the memory index, newest documents first. A part
    /// is rewritten (and its hash cleared) whenever its document changes,
    /// so "never indexed" is the whole test, and a large account's newest
    /// parts are never hidden behind thousands already indexed.
    pub(super) fn pending_supermemory_index(conn: &Connection, out: &mut Vec<PendingNote>, limit: usize) {
        let Ok(mut st) = conn.prepare(
            "SELECT p.id, d.title, p.text FROM supermemory_doc_parts p
             JOIN supermemory_docs d ON d.key = p.doc_key WHERE p.indexed_hash IS NULL
             ORDER BY d.updated_ms DESC, p.n LIMIT ?1",
        ) else {
            return;
        };
        let rows = st.query_map([limit as i64], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?)));
        for (id, title, body) in rows.into_iter().flatten().flatten() {
            let text = format!("{}\n{}", title.trim(), body.trim()).trim().to_string();
            let hash = index_hash(&text);
            out.push(PendingNote { kind: "smdoc", id, text, hash });
        }
    }

    /// For the Supermemory pass's own indexing, in large batches.
    pub fn supermemory_parts_needing_index(&self, limit: usize) -> Vec<PendingNote> {
        let conn = self.conn.lock().unwrap();
        let mut out = Vec::new();
        Self::pending_supermemory_index(&conn, &mut out, limit);
        out
    }

    pub(super) fn supermemory_note_hit(&self, id: &str) -> Option<NoteHit> {
        let conn = self.conn.lock().unwrap();
        conn.query_row(
            "SELECT d.title, d.kind, p.text, d.updated_ms FROM supermemory_doc_parts p
             JOIN supermemory_docs d ON d.key = p.doc_key WHERE p.id = ?1",
            [id],
            |r| {
                let title: String = r.get(0)?;
                let kind: String = r.get(1)?;
                let shown = if title.trim().is_empty() { "A document in your Supermemory".to_string() } else { title };
                let shown = if kind.trim().is_empty() || kind == "text" { shown } else { format!("{shown} ({kind})") };
                Ok(NoteHit { kind: "smdoc".into(), id: id.into(), title: shown, body: r.get(2)?, with: Vec::new(), at: r.get(3)? })
            },
        )
        .ok()
    }

    // ---- Keep a copy -------------------------------------------------------

    /// What was last sent for each of our ids.
    pub fn supermemory_pushed(&self) -> std::collections::HashMap<String, String> {
        let conn = self.conn.lock().unwrap();
        conn.prepare("SELECT id, hash FROM supermemory_pushed")
            .and_then(|mut st| st.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?.collect())
            .unwrap_or_default()
    }

    pub fn mark_supermemory_pushed(&self, id: &str, hash: &str, now_ms: i64) {
        let conn = self.conn.lock().unwrap();
        let _ = conn.execute(
            "INSERT INTO supermemory_pushed (id, hash, pushed_ms) VALUES (?1,?2,?3)
             ON CONFLICT(id) DO UPDATE SET hash=excluded.hash, pushed_ms=excluded.pushed_ms",
            params![id, hash, now_ms],
        );
    }

    pub fn unmark_supermemory_pushed(&self, ids: &[String]) {
        let conn = self.conn.lock().unwrap();
        for id in ids {
            let _ = conn.execute("DELETE FROM supermemory_pushed WHERE id = ?1", [id]);
        }
    }

    pub fn clear_supermemory_pushed(&self) {
        let conn = self.conn.lock().unwrap();
        let _ = conn.execute("DELETE FROM supermemory_pushed", []);
    }

    /// How many items the copy holds and when it was last written to.
    pub fn supermemory_pushed_stats(&self) -> (i64, Option<i64>) {
        let conn = self.conn.lock().unwrap();
        conn.query_row("SELECT COUNT(*), MAX(pushed_ms) FROM supermemory_pushed", [], |r| Ok((r.get(0)?, r.get(1)?))).unwrap_or((0, None))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_document_is_kept_found_by_part_and_dropped_when_gone() {
        let s = Storage::in_memory_for_tests();
        let d = SmDoc { namespace: "work".into(), doc_id: "d1".into(), title: "Launch plan".into(), kind: "notion_doc".into(), url: None, updated_ms: 10, text: "We ship on Friday.".into() };
        assert!(s.upsert_supermemory_doc(&d, 100));
        assert!(!s.upsert_supermemory_doc(&d, 200), "unchanged text is not rewritten");
        let pending = s.notes_needing_index(50);
        let p = pending.iter().find(|p| p.kind == "smdoc").expect("indexed");
        assert_eq!(p.id, "work:d1#0");
        s.mark_note_indexed("smdoc", &p.id, &p.hash);
        assert!(!s.notes_needing_index(50).iter().any(|p| p.kind == "smdoc"));
        let hit = s.note_hit("smdoc", "work:d1#0").unwrap();
        assert_eq!(hit.title, "Launch plan (notion_doc)");
        assert_eq!(hit.body, "We ship on Friday.");
        assert_eq!(s.supermemory_doc_count(), 1);
        let learn = s.supermemory_docs_to_learn(0, 10);
        assert_eq!((learn.len(), learn[0].text.as_str()), (1, "We ship on Friday."));
        s.mark_supermemory_doc_learned(&learn[0].key, &learn[0].hash);
        assert!(s.supermemory_docs_to_learn(0, 10).is_empty(), "learned once");
        assert!(s.supermemory_docs_to_learn(11, 10).is_empty(), "older than the window");
        assert!(s.supermemory_parts_needing_index(10).is_empty(), "indexed parts are not offered again");
        let d2 = SmDoc { text: "We ship on Monday now.".into(), updated_ms: 20, ..d.clone() };
        assert!(s.upsert_supermemory_doc(&d2, 150));
        assert_eq!(s.supermemory_parts_needing_index(10).len(), 1, "a changed document is indexed again");
        assert_eq!(s.supermemory_docs_to_learn(0, 10).len(), 1, "and learned from again");
        let gone = s.drop_unseen_supermemory_docs("work", 300);
        assert_eq!(gone, vec!["work:d1#0".to_string()]);
        assert_eq!(s.supermemory_doc_count(), 0);
    }

    #[test]
    fn the_copy_remembers_what_was_sent() {
        let s = Storage::in_memory_for_tests();
        s.mark_supermemory_pushed("jelly_note_1", "h1", 5);
        s.mark_supermemory_pushed("jelly_note_1", "h2", 6);
        s.mark_supermemory_pushed("jelly_task_2", "h3", 7);
        assert_eq!(s.supermemory_pushed().get("jelly_note_1").map(String::as_str), Some("h2"));
        assert_eq!(s.supermemory_pushed_stats(), (2, Some(7)));
        s.unmark_supermemory_pushed(&["jelly_task_2".to_string()]);
        assert_eq!(s.supermemory_pushed_stats().0, 1);
    }
}
