//! What the web says about a person, found before a meeting with them
//! (`meeting_brief.rs`, 2026-10-16). Kept on this Mac with everything else,
//! one row per person (their email when known, else their name), and
//! reused until it is a month old.

use super::Storage;
use rusqlite::{params, Connection};

pub(super) fn create_tables(conn: &Connection) {
    let _ = conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS person_research (
             key           TEXT PRIMARY KEY,
             name          TEXT NOT NULL,
             email         TEXT,
             summary       TEXT NOT NULL,
             sources       TEXT NOT NULL DEFAULT '[]',
             researched_at INTEGER NOT NULL
         );
         CREATE TABLE IF NOT EXISTS person_identities (
             person_key TEXT NOT NULL,
             kind       TEXT NOT NULL,
             value      TEXT NOT NULL,
             source     TEXT NOT NULL,
             seen_at    INTEGER NOT NULL,
             UNIQUE(person_key, kind, value)
         );
         CREATE TABLE IF NOT EXISTS calendly_bookings (
             uri        TEXT PRIMARY KEY,
             invitee    TEXT NOT NULL,
             email      TEXT,
             event_name TEXT NOT NULL,
             start_ts   INTEGER NOT NULL,
             join_url   TEXT,
             answers    TEXT NOT NULL DEFAULT '[]',
             status     TEXT NOT NULL,
             updated_at INTEGER NOT NULL
         );
         CREATE TABLE IF NOT EXISTS meeting_briefs (
             task_id    TEXT PRIMARY KEY,
             message    TEXT NOT NULL,
             chat_id    TEXT,
             created_at INTEGER NOT NULL,
             seen_at    INTEGER
         );",
    );
}

/// A meeting's brief as the prep page shows it.
#[derive(Clone, serde::Serialize)]
pub struct MeetingBrief {
    pub task_id: String,
    pub message: String,
    pub chat_id: Option<String>,
    pub created_at: i64,
    pub seen_at: Option<i64>,
}

/// A conversation with someone, found by its title (person_dossier.rs).
#[derive(Clone, Debug)]
pub struct ConversationRef {
    pub id: String,
    pub app_name: String,
    pub title: String,
    pub url: Option<String>,
    pub is_group: bool,
    pub last_message_at: i64,
}

/// A booking someone made on the reader's Calendly (`calendly.rs`).
#[derive(Clone, Debug, serde::Serialize)]
pub struct CalendlyBooking {
    pub uri: String,
    pub invitee: String,
    pub email: Option<String>,
    pub event_name: String,
    pub start_ts: i64,
    pub join_url: Option<String>,
    /// What they wrote when booking: (question, answer).
    pub answers: Vec<(String, String)>,
    pub status: String,
}

/// One message line, oldest-first lists.
#[derive(Clone, Debug)]
pub struct LineRef {
    pub conversation_id: String,
    pub app_name: String,
    pub title: String,
    pub direction: String,
    pub sender: Option<String>,
    pub text: String,
    pub ts_utc: i64,
}

/// One person's research: what was found, its pages, and when.
pub struct PersonResearch {
    pub summary: String,
    pub sources: Vec<(String, String)>,
    pub researched_at: i64,
}

impl Storage {
    pub fn person_research(&self, key: &str) -> Option<PersonResearch> {
        let conn = self.conn.lock().unwrap();
        conn.query_row(
            "SELECT summary, sources, researched_at FROM person_research WHERE key = ?1",
            params![key],
            |r| {
                let sources: String = r.get(1)?;
                Ok(PersonResearch {
                    summary: r.get(0)?,
                    sources: serde_json::from_str(&sources).unwrap_or_default(),
                    researched_at: r.get(2)?,
                })
            },
        )
        .ok()
    }

/// Research rows whose key starts with `prefix`, newest first: (key,
    /// summary, researched_at). Meeting research lives under
    /// "meeting3:<task id>"; a new meeting with the same people starts
    /// from the latest of these (`prep_research.rs`).
    pub fn research_with_prefix(&self, prefix: &str, limit: usize) -> Vec<(String, String, i64)> {
        let conn = self.conn.lock().unwrap();
        conn.prepare("SELECT key, summary, researched_at FROM person_research WHERE substr(key, 1, length(?1)) = ?1 ORDER BY researched_at DESC LIMIT ?2")
            .and_then(|mut st| st.query_map(params![prefix, limit as i64], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).map(|it| it.filter_map(Result::ok).collect()))
            .unwrap_or_default()
    }

    pub fn save_person_research(&self, key: &str, name: &str, email: Option<&str>, summary: &str, sources: &[(String, String)], at: i64) {
        let conn = self.conn.lock().unwrap();
        let _ = conn.execute(
            "INSERT INTO person_research (key, name, email, summary, sources, researched_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT(key) DO UPDATE SET name = ?2, email = ?3, summary = ?4, sources = ?5, researched_at = ?6",
            params![key, name, email, summary, serde_json::to_string(sources).unwrap_or_else(|_| "[]".into()), at],
        );
    }

    /// The brief written for a meeting (`meeting_brief.rs`), unseen until
    /// its prep page is opened, so the prep can show a count of new briefs.
    pub fn save_meeting_brief(&self, task_id: &str, message: &str, chat_id: Option<&str>, at: i64) {
        let conn = self.conn.lock().unwrap();
        let _ = conn.execute(
            "INSERT INTO meeting_briefs (task_id, message, chat_id, created_at, seen_at) VALUES (?1, ?2, ?3, ?4, NULL)
             ON CONFLICT(task_id) DO UPDATE SET message = ?2, chat_id = COALESCE(?3, chat_id), created_at = ?4, seen_at = NULL",
            params![task_id, message, chat_id, at],
        );
    }

    pub fn meeting_brief_kept(&self, task_id: &str) -> Option<MeetingBrief> {
        let conn = self.conn.lock().unwrap();
        conn.query_row(
            "SELECT task_id, message, chat_id, created_at, seen_at FROM meeting_briefs WHERE task_id = ?1",
            params![task_id],
            |r| Ok(MeetingBrief { task_id: r.get(0)?, message: r.get(1)?, chat_id: r.get(2)?, created_at: r.get(3)?, seen_at: r.get(4)? }),
        )
        .ok()
    }

    /// Briefs not yet opened, for meetings still ahead or under way.
    pub fn unseen_meeting_briefs(&self, task_ids: &[String]) -> i64 {
        let conn = self.conn.lock().unwrap();
        task_ids
            .iter()
            .filter(|id| {
                conn.query_row("SELECT 1 FROM meeting_briefs WHERE task_id = ?1 AND seen_at IS NULL", params![id], |_| Ok(()))
                    .is_ok()
            })
            .count() as i64
    }

    pub fn delete_meeting_brief(&self, task_id: &str) {
        let conn = self.conn.lock().unwrap();
        let _ = conn.execute("DELETE FROM meeting_briefs WHERE task_id = ?1", params![task_id]);
    }

    pub fn mark_meeting_brief_seen_by_chat(&self, chat_id: &str, at: i64) -> bool {
        let conn = self.conn.lock().unwrap();
        conn.execute("UPDATE meeting_briefs SET seen_at = ?2 WHERE chat_id = ?1 AND seen_at IS NULL", params![chat_id, at]).unwrap_or(0) > 0
    }

    pub fn mark_meeting_brief_seen(&self, task_id: &str, at: i64) -> bool {
        let conn = self.conn.lock().unwrap();
        conn.execute("UPDATE meeting_briefs SET seen_at = ?2 WHERE task_id = ?1 AND seen_at IS NULL", params![task_id, at]).unwrap_or(0) > 0
    }

    /// A way to reach or recognise someone (email, X handle, LinkedIn),
    /// kept against their person record, or their name when there is none.
    pub fn add_person_identity(&self, person_key: &str, kind: &str, value: &str, source: &str, at: i64) {
        let conn = self.conn.lock().unwrap();
        let _ = conn.execute(
            "INSERT INTO person_identities (person_key, kind, value, source, seen_at) VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(person_key, kind, value) DO UPDATE SET seen_at = MAX(seen_at, ?5)",
            params![person_key, kind, value.trim().to_lowercase(), source, at],
        );
    }

    pub fn person_identities(&self, person_key: &str) -> Vec<(String, String, String)> {
        let conn = self.conn.lock().unwrap();
        let Ok(mut stmt) = conn.prepare("SELECT kind, value, source FROM person_identities WHERE person_key = ?1 ORDER BY seen_at DESC") else { return Vec::new() };
        stmt.query_map(params![person_key], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .map(|rows| rows.filter_map(Result::ok).collect())
            .unwrap_or_default()
    }

    /// Conversations in any app whose title is this person (a one-to-one
    /// chat is titled with the other person's name), newest first.
    pub fn conversations_titled(&self, name: &str) -> Vec<ConversationRef> {
        let conn = self.conn.lock().unwrap();
        let Ok(mut stmt) = conn.prepare("SELECT id, app_name, title, url, COALESCE(is_group, 0), last_message_at FROM conversations ORDER BY last_message_at DESC LIMIT 2000") else { return Vec::new() };
        let rows: Vec<ConversationRef> = stmt
            .query_map([], |r| {
                Ok(ConversationRef { id: r.get(0)?, app_name: r.get(1)?, title: r.get(2)?, url: r.get(3)?, is_group: r.get::<_, i64>(4)? != 0, last_message_at: r.get(5)? })
            })
            .map(|rows| rows.filter_map(Result::ok).collect())
            .unwrap_or_default();
        rows.into_iter().filter(|c| crate::resolution::same_person(&c.title, name)).collect()
    }

    /// The one-to-one chats in `app` whose title is one of `shown`, the
    /// lines a call window of that app shows. A name is matched whole,
    /// never guessed: a status line or a button is no chat's title.
    pub fn chats_named_among(&self, app: &str, shown: &[String]) -> Vec<String> {
        let plain = |t: &str| crate::retrieval::normalize_fragment(t).trim().to_lowercase();
        let wanted: std::collections::HashSet<String> = shown.iter().map(|l| plain(l)).filter(|l| !l.is_empty()).collect();
        if wanted.is_empty() {
            return Vec::new();
        }
        let conn = self.conn.lock().unwrap();
        let Ok(mut stmt) = conn.prepare("SELECT title FROM conversations WHERE app_name = ?1 COLLATE NOCASE AND COALESCE(is_group, 0) = 0 ORDER BY last_message_at DESC LIMIT 2000") else { return Vec::new() };
        let titles: Vec<String> = stmt.query_map(params![app], |r| r.get(0)).map(|rows| rows.filter_map(Result::ok).collect()).unwrap_or_default();
        let mut out: Vec<String> = Vec::new();
        for t in titles {
            let t = crate::retrieval::normalize_fragment(&t).trim().to_string();
            // The app's own name is the title of its unread summary, not a person.
            if wanted.contains(&t.to_lowercase()) && !t.eq_ignore_ascii_case(app) && !out.iter().any(|o| o.eq_ignore_ascii_case(&t)) {
                out.push(t);
            }
        }
        out
    }

    /// A conversation's last lines, oldest first.
    pub fn conversation_lines(&self, conversation_id: &str, limit: i64) -> Vec<LineRef> {
        let conn = self.conn.lock().unwrap();
        let Ok(mut stmt) = conn.prepare(
            "SELECT m.conversation_id, c.app_name, c.title, m.direction, m.sender, m.text, m.ts_utc
             FROM messages m JOIN conversations c ON c.id = m.conversation_id
             WHERE m.conversation_id = ?1 ORDER BY m.ts_utc DESC LIMIT ?2",
        ) else { return Vec::new() };
        let mut out: Vec<LineRef> = stmt
            .query_map(params![conversation_id, limit], line_ref)
            .map(|rows| rows.filter_map(Result::ok).collect())
            .unwrap_or_default();
        out.reverse();
        out
    }

    /// Messages that contain a piece of text, newest first, within a span.
    pub fn messages_containing(&self, needle: &str, from: i64, to: i64, limit: i64) -> Vec<LineRef> {
        let conn = self.conn.lock().unwrap();
        let Ok(mut stmt) = conn.prepare(
            "SELECT m.conversation_id, c.app_name, c.title, m.direction, m.sender, m.text, m.ts_utc
             FROM messages m JOIN conversations c ON c.id = m.conversation_id
             WHERE m.text LIKE '%' || ?1 || '%' AND m.ts_utc BETWEEN ?2 AND ?3
             ORDER BY m.ts_utc DESC LIMIT ?4",
        ) else { return Vec::new() };
        stmt.query_map(params![needle, from, to, limit], line_ref)
            .map(|rows| rows.filter_map(Result::ok).collect())
            .unwrap_or_default()
    }

    /// Captures of direct-message pages since a time (X chat, LinkedIn
    /// messaging), for parsing them again under the right person.
    pub fn dm_page_event_ids(&self, since: i64) -> Vec<i64> {
        let conn = self.conn.lock().unwrap();
        let Ok(mut stmt) = conn.prepare(
            "SELECT id FROM events WHERE ts_utc >= ?1 AND (content LIKE 'URL: %x.com/i/chat%' OR content LIKE 'URL: %x.com/messages%' OR content LIKE 'URL: %linkedin.com/messaging%') ORDER BY ts_utc",
        ) else { return Vec::new() };
        stmt.query_map(params![since], |r| r.get(0)).map(|rows| rows.filter_map(Result::ok).collect()).unwrap_or_default()
    }

    /// A task's description, rewritten (a meeting that learns who it is with).
    pub fn set_task_description(&self, task_id: &str, description: &str) {
        let conn = self.conn.lock().unwrap();
        let _ = conn.execute("UPDATE tasks SET description = ?2 WHERE id = ?1", params![task_id, description]);
    }

    pub fn save_calendly_booking(&self, b: &CalendlyBooking, at: i64) {
        let conn = self.conn.lock().unwrap();
        let _ = conn.execute(
            "INSERT INTO calendly_bookings (uri, invitee, email, event_name, start_ts, join_url, answers, status, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
             ON CONFLICT(uri) DO UPDATE SET invitee = ?2, email = ?3, event_name = ?4, start_ts = ?5, join_url = ?6, answers = ?7, status = ?8, updated_at = ?9",
            params![b.uri, b.invitee, b.email, b.event_name, b.start_ts, b.join_url, serde_json::to_string(&b.answers).unwrap_or_else(|_| "[]".into()), b.status, at],
        );
    }

    /// Bookings still to come, soonest first.
    pub fn upcoming_calendly_bookings(&self, now: i64, limit: i64) -> Vec<CalendlyBooking> {
        self.calendly_where("status = 'active' AND start_ts >= ?1 ORDER BY start_ts ASC LIMIT ?2", params![now, limit])
    }

    /// A person's bookings, newest first, matched by name.
    pub fn calendly_bookings_for(&self, name: &str) -> Vec<CalendlyBooking> {
        self.calendly_where("1 = 1 ORDER BY start_ts DESC LIMIT ?1", params![500])
            .into_iter()
            .filter(|b| crate::resolution::same_person(&b.invitee, name))
            .collect()
    }

    pub fn clear_calendly_bookings(&self) {
        let conn = self.conn.lock().unwrap();
        let _ = conn.execute("DELETE FROM calendly_bookings", []);
    }

    fn calendly_where(&self, clause: &str, p: impl rusqlite::Params) -> Vec<CalendlyBooking> {
        let conn = self.conn.lock().unwrap();
        let sql = format!("SELECT uri, invitee, email, event_name, start_ts, join_url, answers, status FROM calendly_bookings WHERE {clause}");
        let Ok(mut stmt) = conn.prepare(&sql) else { return Vec::new() };
        stmt.query_map(p, |r| {
            let answers: String = r.get(6)?;
            Ok(CalendlyBooking {
                uri: r.get(0)?,
                invitee: r.get(1)?,
                email: r.get(2)?,
                event_name: r.get(3)?,
                start_ts: r.get(4)?,
                join_url: r.get(5)?,
                answers: serde_json::from_str(&answers).unwrap_or_default(),
                status: r.get(7)?,
            })
        })
        .map(|rows| rows.filter_map(Result::ok).collect())
        .unwrap_or_default()
    }
}

fn line_ref(r: &rusqlite::Row) -> rusqlite::Result<LineRef> {
    Ok(LineRef { conversation_id: r.get(0)?, app_name: r.get(1)?, title: r.get(2)?, direction: r.get(3)?, sender: r.get(4)?, text: r.get(5)?, ts_utc: r.get(6)? })
}
