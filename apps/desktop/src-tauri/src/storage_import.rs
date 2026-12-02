//! What Import memory keeps (`import.rs`): text brought
//! from another app, cut into parts that Jelly learns from one at a time,
//! and the meetings brought from another notetaker.

use super::{index_hash, Storage};
use rusqlite::{params, Connection};

/// One part's length in characters: long enough to hold a section, short
/// enough that its one vector still means something.
pub const PART_CHARS: usize = 3_000;
/// A document longer than this is read up to here.
pub const DOC_MAX_CHARS: usize = 60_000;

/// The text cut into parts at paragraph or line breaks where it can be,
/// each at most `PART_CHARS` characters.
pub fn split_parts(text: &str) -> Vec<String> {
    let text: String = text.chars().take(DOC_MAX_CHARS).collect();
    let mut parts = Vec::new();
    let mut rest = text.trim();
    while !rest.is_empty() {
        if rest.chars().count() <= PART_CHARS {
            parts.push(rest.to_string());
            break;
        }
        let limit = rest.char_indices().nth(PART_CHARS).map(|(i, _)| i).unwrap_or(rest.len());
        let window = &rest[..limit];
        // Cut at the last paragraph, else line, else sentence, else space,
        // in the second half of the window; a hard cut only when none.
        let half = window.len() / 2;
        let cut = ["\n\n", "\n", ". ", " "]
            .iter()
            .find_map(|sep| window.rfind(sep).filter(|&i| i >= half).map(|i| i + sep.len()))
            .unwrap_or(limit);
        parts.push(rest[..cut].trim().to_string());
        rest = rest[cut..].trim_start();
    }
    parts.retain(|p| !p.is_empty());
    parts
}

pub(super) fn create_tables(conn: &Connection) {
    let _ = conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS import_parts (
             id         TEXT PRIMARY KEY,
             source     TEXT NOT NULL,
             title      TEXT NOT NULL DEFAULT '',
             text       TEXT NOT NULL,
             added_ms   INTEGER NOT NULL,
             learned_ms INTEGER
         );",
    );
}

/// One part waiting to be learned from.
pub struct ImportPart {
    pub id: String,
    pub source: String,
    pub title: String,
    pub text: String,
    pub added_ms: i64,
}

/// A meeting brought from another notetaker.
#[derive(Debug)]
pub struct ImportedMeeting {
    pub service: String,
    pub title: String,
    pub started_at: i64,
    pub ended_at: i64,
    pub summary: String,
    pub transcript: String,
    pub people: Vec<String>,
}

impl Storage {
    /// Keeps one part. The id is its text's hash, so the same file added
    /// twice adds nothing. Returns whether it was new.
    pub fn add_import_part(&self, source: &str, title: &str, text: &str, now_ms: i64) -> bool {
        let id = format!("{source}:{}", index_hash(text));
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT OR IGNORE INTO import_parts (id, source, title, text, added_ms) VALUES (?1,?2,?3,?4,?5)",
            params![id, source, title, text, now_ms],
        )
        .map(|n| n > 0)
        .unwrap_or(false)
    }

    pub fn next_import_part(&self) -> Option<ImportPart> {
        let conn = self.conn.lock().unwrap();
        conn.query_row(
            "SELECT id, source, title, text, added_ms FROM import_parts WHERE learned_ms IS NULL ORDER BY added_ms, id LIMIT 1",
            [],
            |r| Ok(ImportPart { id: r.get(0)?, source: r.get(1)?, title: r.get(2)?, text: r.get(3)?, added_ms: r.get(4)? }),
        )
        .ok()
    }

    /// Anything was ever imported: text, a file, or a meeting from a
    /// meeting notes file (for Today's first chat).
    pub fn has_imported(&self) -> bool {
        let conn = self.conn.lock().unwrap();
        conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM import_parts) OR EXISTS(SELECT 1 FROM meeting_notes WHERE service = ?1)",
            [crate::import::IMPORTED_SERVICE],
            |r| r.get::<_, bool>(0),
        )
        .unwrap_or(false)
    }

    pub fn mark_import_part_learned(&self, id: &str, now_ms: i64) {
        let conn = self.conn.lock().unwrap();
        let _ = conn.execute("UPDATE import_parts SET learned_ms = ?1 WHERE id = ?2", params![now_ms, id]);
    }

    /// Whether this meeting from this service is already kept (the same
    /// file added twice).
    pub fn imported_meeting_exists(&self, service: &str, title: &str, started_at: i64) -> bool {
        let conn = self.conn.lock().unwrap();
        conn.query_row(
            "SELECT 1 FROM meeting_notes WHERE service = ?1 AND COALESCE(title, '') = ?2 AND started_at = ?3 LIMIT 1",
            params![service, title, started_at],
            |_| Ok(()),
        )
        .is_ok()
    }

    /// Adds a finished meeting with its summary and transcript; the usual
    /// passes then index it and learn from it like one of Jelly's own.
    pub fn add_imported_meeting(&self, m: &ImportedMeeting, now_ms: i64) -> bool {
        self.add_imported_meeting_as(m, now_ms, false).is_some()
    }

    /// The same, giving the new meeting's id. `held`: its commitments are
    /// read now by the one who brought it (`brought.rs`), so the
    /// five-minute pass leaves it alone.
    pub fn add_imported_meeting_as(&self, m: &ImportedMeeting, now_ms: i64, held: bool) -> Option<String> {
        let id = uuid::Uuid::new_v4().to_string();
        let summary = Some(m.summary.trim()).filter(|s| !s.is_empty());
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO meeting_notes (id, service, title, started_at, ended_at, transcript, summary, summarised_at, participants, commitments_scanned_at)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)",
            params![id, m.service, m.title, m.started_at, m.ended_at, m.transcript, summary, summary.map(|_| now_ms), m.people.join("\n"), held.then_some(now_ms)],
        )
        .is_ok()
        .then_some(id)
    }

    /// A meeting a person brought in, as its commitments are read, with
    /// its summary: many exports carry only that.
    pub fn brought_meeting(&self, id: &str) -> Option<(super::MeetingForCommitments, String)> {
        let conn = self.conn.lock().unwrap();
        conn.query_row(
            "SELECT service, title, COALESCE(ended_at, started_at), COALESCE(transcript, ''), COALESCE(participants, ''), COALESCE(summary, '') FROM meeting_notes WHERE id = ?1",
            [id],
            |r| {
                let people: String = r.get(4)?;
                Ok((
                    super::MeetingForCommitments {
                        id: id.to_string(),
                        service: r.get(0)?,
                        title: r.get(1)?,
                        ended_at: r.get(2)?,
                        transcript: r.get(3)?,
                        participants: people.lines().map(str::trim).filter(|s| !s.is_empty()).map(str::to_string).collect(),
                        code: None,
                    },
                    r.get(5)?,
                ))
            },
        )
        .ok()
    }

    /// The meeting already kept from this pasted text, if any (the same
    /// text brought twice).
    pub fn brought_meeting_with_text(&self, service: &str, transcript: &str) -> Option<String> {
        let conn = self.conn.lock().unwrap();
        conn.query_row("SELECT id FROM meeting_notes WHERE service = ?1 AND transcript = ?2 LIMIT 1", params![service, transcript], |r| r.get(0)).ok()
    }

    /// Hands held meetings back to the five-minute pass, unread.
    pub fn release_meetings(&self, ids: &[String]) {
        let conn = self.conn.lock().unwrap();
        for id in ids {
            let _ = conn.execute("UPDATE meeting_notes SET commitments_scanned_at = NULL WHERE id = ?1", [id]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_long_document_is_cut_at_breaks_into_parts() {
        let para = "word ".repeat(400); // 2,000 chars
        let text = format!("{para}\n\n{para}\n\n{para}");
        let parts = split_parts(&text);
        assert!(parts.len() >= 2, "{}", parts.len());
        assert!(parts.iter().all(|p| p.chars().count() <= PART_CHARS));
        assert!(parts.iter().all(|p| !p.starts_with(' ') && !p.ends_with(' ')));
        assert_eq!(split_parts("  short  "), vec!["short".to_string()]);
        assert!(split_parts("   ").is_empty());
        let unbroken = "x".repeat(PART_CHARS * 2 + 10);
        assert_eq!(split_parts(&unbroken).len(), 3);
    }

    #[test]
    fn the_same_part_is_kept_once_and_learned_once() {
        let s = Storage::in_memory_for_tests();
        assert!(s.add_import_part("ai", "", "I prefer short answers.", 1));
        assert!(!s.add_import_part("ai", "", "I prefer short answers.", 2));
        let p = s.next_import_part().expect("one part waits");
        s.mark_import_part_learned(&p.id, 3);
        assert!(s.next_import_part().is_none());
    }

    #[test]
    fn an_imported_meeting_is_found_again_by_service_title_and_start() {
        let s = Storage::in_memory_for_tests();
        let m = ImportedMeeting { service: "Imported".into(), title: "Launch plan".into(), started_at: 1_000, ended_at: 1_000, summary: "Agreed the date.".into(), transcript: "…".into(), people: vec!["Sinead".into()] };
        assert!(!s.imported_meeting_exists("Imported", "Launch plan", 1_000));
        assert!(s.add_imported_meeting(&m, 5));
        assert!(s.imported_meeting_exists("Imported", "Launch plan", 1_000));
        assert!(s.meeting_overlapping(900, 1_100).is_some());
    }
}
