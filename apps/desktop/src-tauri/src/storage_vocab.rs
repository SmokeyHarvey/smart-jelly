//! "Your words" (`vocab.rs`): what Jelly learned about how the reader
//! says and spells things, on this Mac only.
//!
//! One table, two kinds of row in use:
//! * `word`     -- a name or term to spell exactly as `text`.
//! * `sound`    -- when they say `heard`, they mean `text` ("pierce" -> Pranav).
//!
//! Dictation's `shortcut` and `keep` rows went with dictation
//! (2026-11-25); old ones stay in the table, unread.
//!
//! `state` is "on" or "off" (the reader removed it; never learned again).

use super::Storage;
use rusqlite::{params, Connection};

pub(super) fn create_tables(conn: &Connection) {
    let _ = conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS vocab (
             id         TEXT PRIMARY KEY,
             kind       TEXT NOT NULL,
             text       TEXT NOT NULL,
             heard      TEXT NOT NULL DEFAULT '',
             source     TEXT NOT NULL,
             count      INTEGER NOT NULL DEFAULT 1,
             apps       TEXT NOT NULL DEFAULT '',
             state      TEXT NOT NULL DEFAULT 'on',
             created_at INTEGER NOT NULL,
             last_at    INTEGER NOT NULL
         );
         CREATE UNIQUE INDEX IF NOT EXISTS vocab_key ON vocab (kind, lower(heard), lower(text));",
    );
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct VocabRow {
    pub id: String,
    pub kind: String,
    pub text: String,
    pub heard: String,
    pub source: String,
    pub count: i64,
    pub apps: String,
    pub state: String,
    pub created_at: i64,
    pub last_at: i64,
}

const COLS: &str = "id, kind, text, heard, source, count, apps, state, created_at, last_at";

fn read_row(r: &rusqlite::Row) -> rusqlite::Result<VocabRow> {
    Ok(VocabRow {
        id: r.get(0)?,
        kind: r.get(1)?,
        text: r.get(2)?,
        heard: r.get(3)?,
        source: r.get(4)?,
        count: r.get(5)?,
        apps: r.get(6)?,
        state: r.get(7)?,
        created_at: r.get(8)?,
        last_at: r.get(9)?,
    })
}

/// How strongly a source says "this is theirs": what they added or fixed
/// themselves outranks what Jelly inferred.
fn source_rank(source: &str) -> i64 {
    match source {
        "you" => 5,
        "corrected" => 4,
        "calls" => 3,
        "typed" => 2,
        "memory" => 1,
        _ => 0,
    }
}

impl Storage {
    /// Learns one item, or counts it again. A row the reader removed stays
    /// removed: learning never brings it back. The stronger source wins, and
    /// the app it was seen in is added to the row's apps.
    /// Returns true when it is new.
    pub fn vocab_learn(&self, kind: &str, text: &str, heard: &str, source: &str, app: &str, state: &str, now_ms: i64) -> bool {
        let (text, heard) = (text.trim(), heard.trim());
        if text.is_empty() || text.chars().count() > 300 {
            return false;
        }
        let app = app.trim().to_lowercase();
        let conn = self.conn.lock().unwrap();
        let existing: Option<(String, String, String, String)> = conn
            .query_row(
                "SELECT id, source, apps, state FROM vocab WHERE kind = ?1 AND lower(heard) = lower(?2) AND lower(text) = lower(?3)",
                params![kind, heard, text],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .ok();
        match existing {
            Some((id, old_source, apps, old_state)) => {
                if old_state == "off" {
                    return false;
                }
                let source = if source_rank(source) > source_rank(&old_source) { source } else { old_source.as_str() };
                let mut list: Vec<&str> = apps.split(',').filter(|a| !a.is_empty()).collect();
                if !app.is_empty() && !list.contains(&app.as_str()) && list.len() < 12 {
                    list.push(&app);
                }
                let _ = conn.execute(
                    "UPDATE vocab SET count = count + 1, source = ?2, apps = ?3, last_at = ?4 WHERE id = ?1",
                    params![id, source, list.join(","), now_ms],
                );
                false
            }
            None => conn
                .execute(
                    &format!("INSERT INTO vocab ({COLS}) VALUES (?1, ?2, ?3, ?4, ?5, 1, ?6, ?7, ?8, ?8)"),
                    params![uuid::Uuid::new_v4().to_string(), kind, text, heard, source, app, state, now_ms],
                )
                .map(|n| n > 0)
                .unwrap_or(false),
        }
    }

    /// Everything not removed, strongest first.
    pub fn vocab_rows(&self) -> Vec<VocabRow> {
        let conn = self.conn.lock().unwrap();
        let mut rows: Vec<VocabRow> = conn
            .prepare(&format!("SELECT {COLS} FROM vocab WHERE state != 'off' ORDER BY last_at DESC LIMIT 2000"))
            .and_then(|mut st| st.query_map([], read_row).map(|r| r.filter_map(Result::ok).collect()))
            .unwrap_or_default();
        rows.sort_by(|a, b| (source_rank(&b.source), b.count, b.last_at).cmp(&(source_rank(&a.source), a.count, a.last_at)));
        rows
    }

    /// Whether the reader removed this word (as a word, or a sound-alike's meaning).
    pub fn vocab_removed(&self) -> std::collections::HashSet<String> {
        let conn = self.conn.lock().unwrap();
        conn.prepare("SELECT lower(text) FROM vocab WHERE state = 'off' AND kind = 'word'")
            .and_then(|mut st| st.query_map([], |r| r.get::<_, String>(0)).map(|r| r.filter_map(Result::ok).collect()))
            .unwrap_or_default()
    }

    /// The ids of a row, removed or not: adding by hand turns it back on.
    pub fn vocab_rows_all_for(&self, kind: &str, heard: &str, text: &str) -> Vec<String> {
        let conn = self.conn.lock().unwrap();
        conn.prepare("SELECT id FROM vocab WHERE kind = ?1 AND lower(heard) = lower(?2) AND lower(text) = lower(?3)")
            .and_then(|mut st| st.query_map(params![kind, heard, text], |r| r.get::<_, String>(0)).map(|r| r.filter_map(Result::ok).collect()))
            .unwrap_or_default()
    }

    pub fn vocab_set_state(&self, id: &str, state: &str) -> bool {
        let conn = self.conn.lock().unwrap();
        conn.execute("UPDATE vocab SET state = ?2 WHERE id = ?1", params![id, state]).map(|n| n > 0).unwrap_or(false)
    }

    /// The reader's own messages, newest first: what they type.
    pub fn own_messages_since(&self, since_ms: i64, limit: usize) -> Vec<(String, String)> {
        let conn = self.conn.lock().unwrap();
        conn.prepare(
            "SELECT m.text, c.app_name FROM messages m JOIN conversations c ON c.id = m.conversation_id
             WHERE m.direction = 'outgoing' AND m.ts_utc >= ?1 ORDER BY m.ts_utc DESC LIMIT ?2",
        )
        .and_then(|mut st| {
            st.query_map(params![since_ms, limit as i64], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
                .map(|r| r.filter_map(Result::ok).collect())
        })
        .unwrap_or_default()
    }

    /// The reader's own recent messages in one conversation, oldest first:
    /// how they write to this person.
    pub fn own_messages_in_thread(&self, app_name: &str, title: &str, limit: usize) -> Vec<String> {
        let Some((id, _)) = self.known_thread(app_name, title) else { return Vec::new() };
        let mut mine: Vec<String> = self
            .get_conversation_messages(&id)
            .into_iter()
            .filter(|m| m.direction == "outgoing" && (12..=280).contains(&m.text.chars().count()))
            .map(|m| m.text)
            .collect();
        let skip = mine.len().saturating_sub(limit);
        mine.drain(..skip);
        mine
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn learning_counts_and_a_removed_word_stays_removed() {
        let s = Storage::in_memory_for_tests();
        assert!(s.vocab_learn("word", "Deepgram", "", "typed", "Slack", "on", 1));
        assert!(!s.vocab_learn("word", "deepgram", "", "corrected", "Code", "on", 2), "same word, counted again");
        let rows = s.vocab_rows();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].count, 2);
        assert_eq!(rows[0].source, "corrected", "the stronger source wins");
        assert_eq!(rows[0].apps, "slack,code");
        assert!(s.vocab_set_state(&rows[0].id, "off"));
        assert!(!s.vocab_learn("word", "Deepgram", "", "corrected", "", "on", 3), "removed stays removed");
        assert!(s.vocab_rows().is_empty());
        assert!(s.vocab_removed().contains("deepgram"));
    }

    #[test]
    fn a_sound_alike_is_its_own_row() {
        let s = Storage::in_memory_for_tests();
        s.vocab_learn("sound", "Pranav", "pierce", "corrected", "", "on", 1);
        s.vocab_learn("word", "Pranav", "", "memory", "", "on", 1);
        assert_eq!(s.vocab_rows().len(), 2);
    }
}
