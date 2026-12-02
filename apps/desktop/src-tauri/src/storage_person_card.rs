//! A living card per person (`person_card.rs`): how things stand with them, kept beside the
//! fact ledger (`person_facts`), which holds what is known about them.
//!
//! The card's facts go into the same ledger as everything else, so what
//! Ask Jelly, briefs and drafts read is one place: he or she (only from
//! evidence), where the two talk now, the language the reader uses with
//! them. A value the reader stated (`user_confirmed`) is never touched.

use super::Storage;
use rusqlite::{params, Connection, OptionalExtension};

pub(super) fn create_tables(conn: &Connection) {
    let _ = conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS person_cards (
             person_id TEXT PRIMARY KEY,
             name      TEXT NOT NULL,
             summary   TEXT NOT NULL,
             evidence  TEXT NOT NULL DEFAULT '[]',
             built_at  INTEGER NOT NULL
         );",
    );
}

/// The facts a card keeps, one value each at a time.
pub const CARD_FACTS: &[&str] = &["pronoun", "reach_on", "writes_in"];

impl Storage {
    /// When this person's card was last built, and its summary.
    pub fn person_card(&self, person_id: &str) -> Option<(String, i64)> {
        let conn = self.conn.lock().unwrap();
        conn.query_row("SELECT summary, built_at FROM person_cards WHERE person_id = ?1", params![person_id], |r| Ok((r.get(0)?, r.get(1)?)))
            .optional()
            .ok()
            .flatten()
    }

    pub fn save_person_card(&self, person_id: &str, name: &str, summary: &str, evidence: &[String], now: i64) {
        let conn = self.conn.lock().unwrap();
        let _ = conn.execute(
            "INSERT INTO person_cards (person_id, name, summary, evidence, built_at) VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(person_id) DO UPDATE SET name = ?2, summary = ?3, evidence = ?4, built_at = ?5",
            params![person_id, name, summary, serde_json::to_string(evidence).unwrap_or_else(|_| "[]".into()), now],
        );
    }

    /// A fact the card read from evidence. Taken as settled (the evidence
    /// is quoted), replacing the card's earlier value of the same kind;
    /// never written over, or beside, what the reader stated.
    pub fn set_person_fact_from_card(&self, person_id: &str, fact_type: &str, value: &str, evidence: &str, now: i64) -> bool {
        let value = value.trim();
        if value.is_empty() || !CARD_FACTS.contains(&fact_type) {
            return false;
        }
        let conn = self.conn.lock().unwrap();
        let said: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM person_facts WHERE person_id = ?1 AND fact_type = ?2 AND confidence = 'user_confirmed'
                   AND superseded_by IS NULL AND (valid_until IS NULL OR valid_until > ?3)",
                params![person_id, fact_type, now],
                |r| r.get(0),
            )
            .unwrap_or(0);
        if said > 0 {
            return false;
        }
        // The card's other value of this kind is over as of now.
        let _ = conn.execute(
            "UPDATE person_facts SET valid_until = ?3 WHERE person_id = ?1 AND fact_type = ?2 AND confidence != 'user_confirmed'
               AND value != ?4 COLLATE NOCASE AND (valid_until IS NULL OR valid_until > ?3)",
            params![person_id, fact_type, now, value],
        );
        conn.execute(
            "INSERT INTO person_facts (person_id, fact_type, value, confidence, observation_count, first_seen_at, last_seen_at, source_excerpt, app_name)
             VALUES (?1, ?2, ?3, 'confirmed', 1, ?4, ?4, ?5, 'person card')
             ON CONFLICT(person_id, fact_type, value COLLATE NOCASE) DO UPDATE SET
               confidence = CASE WHEN confidence = 'user_confirmed' THEN confidence ELSE 'confirmed' END,
               last_seen_at = ?4, source_excerpt = ?5, valid_until = NULL",
            params![person_id, fact_type, value, now, evidence],
        )
        .is_ok()
    }

    /// The reader said a new value for a one-value fact (he, she, where to
    /// reach them): their earlier word for it is over as of now.
    pub fn retire_other_user_facts(&self, person_id: &str, fact_type: &str, keep: &str) {
        let now = crate::jobs::now_ms();
        let conn = self.conn.lock().unwrap();
        let _ = conn.execute(
            "UPDATE person_facts SET valid_until = ?3 WHERE person_id = ?1 AND fact_type = ?2 AND value != ?4 COLLATE NOCASE
               AND (valid_until IS NULL OR valid_until > ?3)",
            params![person_id, fact_type, now, keep],
        );
    }

    /// A standing note the reader gave about someone ("don't email him").
    /// Notes add up: a new one never retires the others.
    pub fn add_person_note(&self, person_id: &str, note: &str, now: i64) {
        let note = note.trim();
        if note.is_empty() {
            return;
        }
        let conn = self.conn.lock().unwrap();
        let _ = conn.execute(
            "INSERT INTO person_facts (person_id, fact_type, value, confidence, observation_count, first_seen_at, last_seen_at)
             VALUES (?1, 'note', ?2, 'user_confirmed', 0, ?3, ?3)
             ON CONFLICT(person_id, fact_type, value COLLATE NOCASE) DO UPDATE SET confidence = 'user_confirmed', last_seen_at = ?3, valid_until = NULL, superseded_by = NULL",
            params![person_id, note, now],
        );
    }

    /// The reader's standing notes about someone ("don't email him"), all
    /// of them, oldest first.
    pub fn person_notes(&self, person_id: &str, now: i64) -> Vec<String> {
        let conn = self.conn.lock().unwrap();
        conn.prepare(
            "SELECT value FROM person_facts WHERE person_id = ?1 AND fact_type = 'note' AND confidence = 'user_confirmed'
               AND superseded_by IS NULL AND (valid_until IS NULL OR valid_until > ?2) ORDER BY first_seen_at",
        )
        .and_then(|mut st| st.query_map(params![person_id, now], |r| r.get::<_, String>(0)).map(|it| it.filter_map(Result::ok).collect()))
        .unwrap_or_default()
    }

    /// People worth a fresh card: someone with a one-to-one chat active in
    /// the last `since`, whose card is older than `stale_before` or older
    /// than their latest message. (conversation title, newest first)
    pub fn people_needing_cards(&self, since: i64, stale_before: i64, limit: usize) -> Vec<(String, i64)> {
        let conn = self.conn.lock().unwrap();
        let chats: Vec<(String, String, i64)> = conn
            .prepare(
                "SELECT title, app_name, last_message_at FROM conversations
                 WHERE COALESCE(is_group, 0) = 0 AND last_message_at >= ?1 ORDER BY last_message_at DESC LIMIT 200",
            )
            .and_then(|mut st| st.query_map(params![since], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).map(|it| it.filter_map(Result::ok).collect()))
            .unwrap_or_default();
        let mut out: Vec<(String, i64)> = Vec::new();
        for (title, app, last) in chats {
            if super::is_mail_or_page_conversation(&app, &title) || out.iter().any(|(t, _)| t.eq_ignore_ascii_case(&title)) {
                continue;
            }
            let Some(pid) = Self::find_person_by_name_conn_pub(&conn, &title) else { continue };
            let kind: Option<String> = conn.query_row("SELECT kind FROM people WHERE id = ?1", params![pid], |r| r.get(0)).optional().ok().flatten();
            if kind.as_deref() == Some("brand") {
                continue;
            }
            let built: Option<i64> = conn.query_row("SELECT built_at FROM person_cards WHERE person_id = ?1", params![pid], |r| r.get(0)).optional().ok().flatten();
            if built.is_some_and(|b| b > stale_before && b >= last) {
                continue;
            }
            out.push((title, last));
            if out.len() >= limit {
                break;
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn person(s: &Storage, name: &str) -> String {
        let id = uuid::Uuid::new_v4().to_string();
        s.conn_for_tests()
            .execute("INSERT INTO people (id, display_name, kind, created_at) VALUES (?1, ?2, 'person', 0)", params![id, name])
            .unwrap();
        id
    }

    #[test]
    fn a_card_fact_never_overrules_what_the_reader_said() {
        let s = Storage::in_memory_for_tests();
        let p = person(&s, "Sinead Bhatt");
        assert!(s.set_person_fact_from_card(&p, "pronoun", "she", "(evidence)", 1_000));
        // The reader: "Sinead is male".
        s.set_person_fact_user_confirmed(&p, "pronoun", "he");
        assert!(!s.set_person_fact_from_card(&p, "pronoun", "she", "(evidence)", 2_000), "the reader's word stands");
        let ctx = s.people_context_for(&p).unwrap_or_default();
        assert!(ctx.contains("pronoun: he"), "{ctx}");
        assert!(!ctx.contains("she"), "{ctx}");
    }

    #[test]
    fn the_cards_newer_value_replaces_its_older_one() {
        let s = Storage::in_memory_for_tests();
        let p = person(&s, "Harsh");
        s.set_person_fact_from_card(&p, "reach_on", "Email", "(e)", 1_000);
        s.set_person_fact_from_card(&p, "reach_on", "WhatsApp", "(e)", 2_000);
        let ctx = s.people_context_for(&p).unwrap_or_default();
        assert!(ctx.contains("reach them on WhatsApp"), "{ctx}");
        assert!(!ctx.contains("Email"), "{ctx}");
        assert!(!s.set_person_fact_from_card(&p, "birthday", "1 May", "(e)", 3_000), "only the card's own kinds");
    }

    #[test]
    fn notes_the_reader_gave_are_all_kept() {
        let s = Storage::in_memory_for_tests();
        let p = person(&s, "Pranav");
        s.add_person_note(&p, "don't email him, use WhatsApp", 1_000);
        s.add_person_note(&p, "he's in Bangalore this month", 2_000);
        assert_eq!(s.person_notes(&p, crate::jobs::now_ms()).len(), 2);
        let ctx = s.people_context_for(&p).unwrap_or_default();
        assert!(ctx.contains("don't email him, use WhatsApp") && ctx.contains("Bangalore"), "{ctx}");
    }
}
