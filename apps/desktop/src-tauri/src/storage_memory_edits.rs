//! The reader's own edits to Memory: every Memory tab and what it holds
//! can be edited.
//!
//! Every edit here is the reader's word: marked `user_written`, so the
//! passes that learn from their days never write over it, and a thing they
//! forget is remembered as forgotten so it is not learned again.

use super::{add_column_if_missing, now_ms, Storage};
use rusqlite::{params, Connection, OptionalExtension};

pub(super) fn create_tables(conn: &Connection) {
    add_column_if_missing(conn, "world_entities", "user_written INTEGER NOT NULL DEFAULT 0");
    add_column_if_missing(conn, "workstreams", "user_written INTEGER NOT NULL DEFAULT 0");
    add_column_if_missing(conn, "episodes", "user_written INTEGER NOT NULL DEFAULT 0");
    // A forgotten taste, project or tool, so the digest does not bring it
    // back from the same conversations.
    let _ = conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS forgotten_entities (
             name TEXT NOT NULL COLLATE NOCASE,
             kind TEXT NOT NULL,
             at   INTEGER NOT NULL,
             PRIMARY KEY (name, kind)
         );",
    );
}

/// Inside the forget walk: the entity is gone and stays gone.
pub(super) fn remember_forgotten_entity(tx: &rusqlite::Transaction, name: &str, kind: &str, now: i64) -> Result<(), String> {
    tx.execute(
        "INSERT INTO forgotten_entities (name, kind, at) VALUES (?1, ?2, ?3) ON CONFLICT(name, kind) DO UPDATE SET at = ?3",
        params![name.trim(), kind, now],
    )
    .map(|_| ())
    .map_err(|e| e.to_string())
}

pub(super) fn entity_is_forgotten(conn: &Connection, name: &str, kind: &str) -> bool {
    conn.query_row("SELECT 1 FROM forgotten_entities WHERE name = ?1 AND kind = ?2", params![name.trim(), kind], |_| Ok(()))
        .optional()
        .ok()
        .flatten()
        .is_some()
}

impl Storage {
    // ---- tastes, projects, companies, tools --------------------------------

    /// Something the reader adds: a taste, a project, a company, a tool.
    /// Saying it undoes an earlier forget.
    pub fn add_world_entity_by_user(&self, name: &str, kind: &str, summary: &str) -> Result<(), String> {
        let (name, summary) = (name.trim(), summary.trim());
        if name.is_empty() {
            return Err("Give it a name.".into());
        }
        let now = now_ms();
        let conn = self.conn.lock().unwrap();
        let _ = conn.execute("DELETE FROM forgotten_entities WHERE name = ?1 AND kind = ?2", params![name, kind]);
        conn.execute(
            "INSERT INTO world_entities (name, kind, summary, updated_at, source_app, origin, user_written)
             VALUES (?1, ?2, ?3, ?4, 'You', 'user', 1)
             ON CONFLICT(name COLLATE NOCASE, kind) DO UPDATE SET summary = ?3, updated_at = ?4, user_written = 1",
            params![name, kind, summary, now],
        )
        .map(|_| ())
        .map_err(|_| "Jelly could not save that.".to_string())
    }

    /// The reader's own wording for one, and its new name if they renamed
    /// it. The old name is remembered as forgotten so it does not come
    /// back beside the new one.
    pub fn edit_world_entity_by_user(&self, name: &str, kind: &str, new_name: &str, summary: &str, status: Option<&str>) -> Result<(), String> {
        let (name, new_name, summary) = (name.trim(), new_name.trim(), summary.trim());
        if new_name.is_empty() {
            return Err("Give it a name.".into());
        }
        let now = now_ms();
        let mut guard = self.conn.lock().unwrap();
        let tx = guard.transaction().map_err(|e| e.to_string())?;
        let _ = tx.execute(
            "INSERT INTO world_entity_versions
                (name, kind, summary, status, status_kind, status_until, source_app, reason, held_from, replaced_at)
             SELECT name, kind, summary, status, status_kind, status_until, source_app, 'user_correction', updated_at, ?3
             FROM world_entities WHERE name = ?1 COLLATE NOCASE AND kind = ?2",
            params![name, kind, now],
        );
        let renamed = !name.eq_ignore_ascii_case(new_name);
        if renamed {
            let taken: bool = tx
                .query_row("SELECT 1 FROM world_entities WHERE name = ?1 COLLATE NOCASE AND kind = ?2", params![new_name, kind], |_| Ok(()))
                .optional()
                .ok()
                .flatten()
                .is_some();
            if taken {
                return Err(format!("Jelly already has {new_name}. Edit that one instead."));
            }
        }
        let n = tx
            .execute(
                "UPDATE world_entities SET name = ?3, summary = ?4, status = ?5, status_kind = NULL, status_until = NULL,
                        updated_at = ?6, user_written = 1
                 WHERE name = ?1 COLLATE NOCASE AND kind = ?2",
                params![name, kind, new_name, summary, status.map(str::trim).filter(|s| !s.is_empty()), now],
            )
            .map_err(|e| e.to_string())?;
        if n == 0 {
            return Err("Jelly does not have that one any more.".into());
        }
        if renamed {
            remember_forgotten_entity(&tx, name, kind, now)?;
            let _ = tx.execute("DELETE FROM forgotten_entities WHERE name = ?1 AND kind = ?2", params![new_name, kind]);
        }
        tx.commit().map_err(|e| e.to_string())
    }

    // ---- people ------------------------------------------------------------

    /// Someone the reader adds by hand: their name, what they are to the
    /// reader, and a note. Returns their id. A person already known by
    /// exactly that name is the one updated, not a second record.
    pub fn add_person_by_user(&self, name: &str, relation: &str, note: &str) -> Result<String, String> {
        let name = super::normalize_display_name(name);
        if name.trim().is_empty() {
            return Err("Give their name.".into());
        }
        if relation.trim().is_empty() && note.trim().is_empty() {
            return Err("Say what they are to you, or add a note.".into());
        }
        let id = {
            let conn = self.conn.lock().unwrap();
            let existing: Option<String> = conn
                .query_row("SELECT id FROM people WHERE display_name = ?1 COLLATE NOCASE", [&name], |r| r.get(0))
                .optional()
                .ok()
                .flatten();
            match existing {
                Some(id) => id,
                None => {
                    let id = uuid::Uuid::new_v4().to_string();
                    conn.execute(
                        "INSERT INTO people (id, display_name, kind, created_at) VALUES (?1, ?2, 'person', ?3)",
                        params![id, name, now_ms()],
                    )
                    .map_err(|_| "Jelly could not save them.".to_string())?;
                    id
                }
            }
        };
        self.write_person_words(&id, None, relation, note)?;
        Ok(id)
    }

    /// The reader's word on someone: a new name, what they are to the
    /// reader, and their note. An empty relation leaves the relation as
    /// it is; an empty note clears the reader's notes.
    pub fn edit_person_by_user(&self, person_id: &str, name: &str, relation: &str, note: &str) -> Result<(), String> {
        let name = super::normalize_display_name(name);
        if name.trim().is_empty() {
            return Err("Give their name.".into());
        }
        self.write_person_words(person_id, Some(&name), relation, note)
    }

    fn write_person_words(&self, person_id: &str, name: Option<&str>, relation: &str, note: &str) -> Result<(), String> {
        let now = now_ms();
        {
            let conn = self.conn.lock().unwrap();
            let known: bool = conn.query_row("SELECT 1 FROM people WHERE id = ?1", [person_id], |_| Ok(())).optional().ok().flatten().is_some();
            if !known {
                return Err("Jelly does not know them any more.".into());
            }
            if let Some(name) = name {
                let _ = conn.execute("UPDATE people SET display_name = ?2 WHERE id = ?1", params![person_id, name]);
                // Their name as the reader writes it finds them next time too.
                let _ = conn.execute(
                    "INSERT OR IGNORE INTO person_aliases (person_id, app_name, raw_name) VALUES (?1, 'You', ?2)",
                    params![person_id, name],
                );
            }
        }
        let relation = relation.trim();
        if !relation.is_empty() {
            let current = {
                let conn = self.conn.lock().unwrap();
                Self::effective_fact_for_conn(&conn, person_id, "relation").map(|(v, _)| v)
            };
            if current.as_deref().map(|c| !c.eq_ignore_ascii_case(&super::normalize_relation_value(relation))).unwrap_or(true) {
                self.set_person_fact_user_confirmed(person_id, "relation", relation);
            }
        }
        let note = note.trim();
        let notes = self.person_notes(person_id, now);
        if notes.len() != 1 || !notes[0].eq_ignore_ascii_case(note) {
            // One note, theirs, in place of the earlier ones.
            {
                let conn = self.conn.lock().unwrap();
                let _ = conn.execute(
                    "UPDATE person_facts SET valid_until = ?2 WHERE person_id = ?1 AND fact_type = 'note'
                       AND (valid_until IS NULL OR valid_until > ?2)",
                    params![person_id, now],
                );
            }
            if !note.is_empty() {
                self.add_person_note(person_id, note, now + 1);
            }
        }
        // They are someone the reader knows now; show them without waiting
        // for the cache to age.
        *self.known_people_cache.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = None;
        Ok(())
    }

    // ---- projects and stretches of the day ---------------------------------

    /// A project the reader adds. Stretches of work with a similar title
    /// join it as they happen.
    pub fn add_workstream_by_user(&self, title: &str, summary: &str) -> Result<String, String> {
        let title = title.trim();
        if title.is_empty() {
            return Err("Give it a name.".into());
        }
        let id = uuid::Uuid::new_v4().to_string();
        let now = now_ms();
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO workstreams (id, title, status, summary, first_seen_at, last_seen_at, minutes, user_written)
             VALUES (?1, ?2, 'active', ?3, ?4, ?4, 0, 1)",
            params![id, title, Some(summary.trim()).filter(|s| !s.is_empty()), now],
        )
        .map_err(|_| "Jelly could not save that.".to_string())?;
        Ok(id)
    }

    pub fn edit_workstream_by_user(&self, id: &str, title: &str, summary: &str) -> Result<(), String> {
        let title = title.trim();
        if title.is_empty() {
            return Err("Give it a name.".into());
        }
        let conn = self.conn.lock().unwrap();
        let n = conn
            .execute(
                "UPDATE workstreams SET title = ?2, summary = ?3, user_written = 1 WHERE id = ?1",
                params![id, title, Some(summary.trim()).filter(|s| !s.is_empty())],
            )
            .unwrap_or(0);
        if n == 0 { Err("Jelly does not have that one any more.".into()) } else { Ok(()) }
    }

    pub fn edit_episode_by_user(&self, id: &str, title: &str, summary: &str) -> Result<(), String> {
        let title = title.trim();
        if title.is_empty() {
            return Err("Give it a title.".into());
        }
        let conn = self.conn.lock().unwrap();
        let n = conn
            .execute(
                "UPDATE episodes SET title = ?2, summary = ?3, user_written = 1 WHERE id = ?1",
                params![id, title, Some(summary.trim()).filter(|s| !s.is_empty())],
            )
            .unwrap_or(0);
        if n == 0 { Err("Jelly does not have that one any more.".into()) } else { Ok(()) }
    }

    /// Which of these the reader wrote: (world entities by `kind:name`,
    /// workstream ids, episode ids). For the screens and the export.
    pub fn user_written_marks(&self) -> (Vec<String>, Vec<String>, Vec<String>) {
        let conn = self.conn.lock().unwrap();
        let list = |sql: &str| -> Vec<String> {
            conn.prepare(sql)
                .and_then(|mut st| st.query_map([], |r| r.get::<_, String>(0)).map(|it| it.filter_map(Result::ok).collect()))
                .unwrap_or_default()
        };
        (
            list("SELECT kind || ':' || name FROM world_entities WHERE user_written = 1"),
            list("SELECT id FROM workstreams WHERE user_written = 1"),
            list("SELECT id FROM episodes WHERE user_written = 1"),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::FactSource;

    fn src() -> FactSource<'static> {
        FactSource { conversation_id: "c1", app_name: "WhatsApp", excerpt: "seen", origin: "thread" }
    }

    fn summary_of(s: &Storage, name: &str) -> Option<String> {
        s.list_world_entities().into_iter().find(|e| e.name.eq_ignore_ascii_case(name)).map(|e| e.summary)
    }

    #[test]
    fn a_taste_the_reader_wrote_survives_the_next_digest() {
        let s = Storage::in_memory_for_tests();
        s.upsert_world_entity("Marvel films", "preference", "Watched X-Men twice.", None, None, None, None, &[], &src());
        s.edit_world_entity_by_user("Marvel films", "preference", "Marvel films", "Loves the X-Men films most.", None).unwrap();
        s.upsert_world_entity("Marvel films", "preference", "Watched Avengers once.", None, None, None, None, &[], &src());
        assert_eq!(summary_of(&s, "Marvel films").as_deref(), Some("Loves the X-Men films most."));
        assert!(s.list_world_entities().iter().any(|e| e.name == "Marvel films" && e.user_written));
    }

    #[test]
    fn a_forgotten_taste_is_not_learned_again_until_the_reader_adds_it() {
        let s = Storage::in_memory_for_tests();
        s.upsert_world_entity("Cricket", "preference", "Watches IPL.", None, None, None, None, &[], &src());
        s.forget("entity", "preference:Cricket", true, &[], now_ms()).unwrap();
        assert!(summary_of(&s, "Cricket").is_none());
        s.upsert_world_entity("Cricket", "preference", "Watches IPL again.", None, None, None, None, &[], &src());
        assert!(summary_of(&s, "Cricket").is_none(), "a forgotten taste came back");
        s.add_world_entity_by_user("Cricket", "preference", "Test matches, not IPL.").unwrap();
        assert_eq!(summary_of(&s, "Cricket").as_deref(), Some("Test matches, not IPL."));
    }

    #[test]
    fn renaming_keeps_the_old_name_from_coming_back() {
        let s = Storage::in_memory_for_tests();
        s.upsert_world_entity("Jelly app", "project", "A memory app.", None, None, None, None, &[], &src());
        s.edit_world_entity_by_user("Jelly app", "project", "Smart Jelly", "The memory app they build.", None).unwrap();
        s.upsert_world_entity("Jelly app", "project", "A memory app.", None, None, None, None, &[], &src());
        assert!(summary_of(&s, "Jelly app").is_none());
        assert_eq!(summary_of(&s, "Smart Jelly").as_deref(), Some("The memory app they build."));
    }

    #[test]
    fn a_person_added_by_hand_is_known_with_their_relation_and_note() {
        let s = Storage::in_memory_for_tests();
        let id = s.add_person_by_user("Pranav", "brother", "Lives in Pune.").unwrap();
        let p = s.list_people_you_know().into_iter().find(|p| p.person_id == id).expect("listed");
        assert_eq!(p.display_name, "Pranav");
        assert!(p.relations.iter().any(|r| r.value == "brother" && r.confidence == "user_confirmed"));
        assert_eq!(s.person_notes(&id, now_ms() + 10), vec!["Lives in Pune.".to_string()]);
        assert!(s.add_person_by_user("  ", "brother", "").is_err());
    }

    #[test]
    fn editing_a_person_replaces_their_name_relation_and_note() {
        let s = Storage::in_memory_for_tests();
        let id = s.add_person_by_user("Rowan", "friend", "Old note.").unwrap();
        s.edit_person_by_user(&id, "Rowan Harne", "makes the launch video", "Send him the script first.").unwrap();
        let p = s.list_people_you_know().into_iter().find(|p| p.person_id == id).unwrap();
        assert_eq!(p.display_name, "Rowan Harne");
        let rel = s.with_conn(|c| Storage::effective_fact_for_conn(c, &id, "relation").map(|(v, _)| v));
        assert_eq!(rel.as_deref(), Some("makes the launch video"));
        assert_eq!(s.person_notes(&id, now_ms() + 10), vec!["Send him the script first.".to_string()]);
        s.edit_person_by_user(&id, "Rowan Harne", "", "").unwrap();
        assert!(s.person_notes(&id, now_ms() + 10).is_empty());
    }

    #[test]
    fn a_project_and_a_stretch_take_the_readers_words() {
        let s = Storage::in_memory_for_tests();
        let id = s.add_workstream_by_user("Windows build", "Ship the .exe with the Mac app.").unwrap();
        s.edit_workstream_by_user(&id, "Windows app", "Same release as the Mac.").unwrap();
        let w = s.list_workstreams().into_iter().find(|w| w.id == id).unwrap();
        assert_eq!((w.title.as_str(), w.summary.as_deref()), ("Windows app", Some("Same release as the Mac.")));
        assert!(s.user_written_marks().1.contains(&id));
        assert!(s.edit_episode_by_user("missing", "x", "").is_err());
        s.forget("workstream", &id, true, &[], now_ms()).unwrap();
        assert!(s.list_workstreams().iter().all(|w| w.id != id));
    }
}
