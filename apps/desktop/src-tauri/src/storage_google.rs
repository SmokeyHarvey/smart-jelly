//! What the Google apps connector keeps (`google_sync.rs`), on this Mac
//! only, in the same encrypted database as everything else.
//!
//! * Calendar events and Drive documents are their own rows, indexed by
//!   the same memory index as notes and meetings (kinds "gcal", "gdoc"),
//!   so Ask Jelly, voice and MCP find them through the one fused search.
//! * Gmail messages are not here: each becomes a capture event and goes
//!   through the same pipeline as mail read off the screen (threads, mail
//!   triage, open loops, resolution). This table only remembers which
//!   messages were taken, so none is taken twice.
//! * Contacts are kept as cards and add to what is known about a person;
//!   they never overwrite a fact the reader settled.

use super::{index_hash, NoteHit, PendingNote, Storage, Task};
use rusqlite::{params, Connection};

pub(super) fn create_tables(conn: &Connection) {
    let _ = conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS google_calendar_events (
             id           TEXT PRIMARY KEY,
             calendar_id  TEXT NOT NULL,
             title        TEXT NOT NULL,
             description  TEXT NOT NULL DEFAULT '',
             location     TEXT NOT NULL DEFAULT '',
             start_ms     INTEGER NOT NULL,
             end_ms       INTEGER NOT NULL,
             all_day      INTEGER NOT NULL DEFAULT 0,
             attendees    TEXT NOT NULL DEFAULT '',
             organizer    TEXT NOT NULL DEFAULT '',
             meet_link    TEXT,
             html_link    TEXT,
             my_response  TEXT,
             updated_ms   INTEGER NOT NULL,
             indexed_hash TEXT
         );
         CREATE INDEX IF NOT EXISTS gcal_start ON google_calendar_events (start_ms);
         CREATE TABLE IF NOT EXISTS google_drive_files (
             id           TEXT PRIMARY KEY,
             name         TEXT NOT NULL,
             mime         TEXT NOT NULL,
             modified_ms  INTEGER NOT NULL,
             owners       TEXT NOT NULL DEFAULT '',
             link         TEXT,
             text         TEXT NOT NULL DEFAULT '',
             indexed_hash TEXT
         );
         CREATE TABLE IF NOT EXISTS google_contacts (
             resource     TEXT PRIMARY KEY,
             name         TEXT NOT NULL,
             emails       TEXT NOT NULL DEFAULT '',
             phones       TEXT NOT NULL DEFAULT '',
             org          TEXT NOT NULL DEFAULT '',
             title        TEXT NOT NULL DEFAULT '',
             birthday     TEXT NOT NULL DEFAULT '',
             other        INTEGER NOT NULL DEFAULT 0
         );
         CREATE INDEX IF NOT EXISTS gcontacts_name ON google_contacts (name COLLATE NOCASE);
         CREATE TABLE IF NOT EXISTS google_gmail_seen (
             message_id   TEXT PRIMARY KEY,
             thread_id    TEXT NOT NULL,
             event_id     INTEGER,
             ts           INTEGER NOT NULL
         );",
    );
}

/// One calendar event as Smart Jelly keeps it.
#[derive(Debug, Clone, serde::Serialize, Default)]
pub struct GcalEvent {
    pub id: String,
    pub calendar_id: String,
    pub title: String,
    pub description: String,
    pub location: String,
    pub start_ms: i64,
    pub end_ms: i64,
    pub all_day: bool,
    /// One per line: "Name <email> (accepted)".
    pub attendees: String,
    pub organizer: String,
    pub meet_link: Option<String>,
    pub html_link: Option<String>,
    pub my_response: Option<String>,
}

impl GcalEvent {
    /// The names on the invitation, without the reader and without rooms.
    pub fn attendee_names(&self) -> Vec<String> {
        self.attendees
            .lines()
            .filter(|l| !l.contains("(self)") && !l.contains("resource.calendar.google.com"))
            .map(|l| l.split(" <").next().unwrap_or(l).trim().to_string())
            .filter(|n| !n.is_empty())
            .collect()
    }

    /// The text the memory index finds it by, and what search shows.
    pub fn text(&self) -> String {
        let mut t = format!("Calendar: {}\n{}", self.title, crate::episodes::clock_date(self.start_ms));
        if !self.all_day {
            t.push_str(&format!(" {} to {}", crate::episodes::clock_time(self.start_ms), crate::episodes::clock_time(self.end_ms)));
        }
        let names = self.attendee_names();
        if !names.is_empty() {
            t.push_str(&format!("\nWith {}", names.join(", ")));
        }
        if !self.organizer.is_empty() {
            t.push_str(&format!("\nOrganised by {}", self.organizer));
        }
        if !self.location.trim().is_empty() {
            t.push_str(&format!("\nWhere: {}", self.location.trim()));
        }
        if let Some(r) = self.my_response.as_deref().filter(|r| !r.is_empty()) {
            t.push_str(&format!("\nYour answer: {r}"));
        }
        if !self.description.trim().is_empty() {
            t.push_str(&format!("\n{}", self.description.trim().chars().take(1_500).collect::<String>()));
        }
        t
    }
}

fn gcal_as_task(e: &GcalEvent) -> Task {
    let names = e.attendee_names();
    Task {
        id: format!("gcal:{}", e.id),
        description: e.title.clone(),
        source_app_name: "Google Calendar".into(),
        source_window_title: Some(e.title.clone()),
        source_snippet: format!("{}\n{}", e.meet_link.clone().unwrap_or_default(), e.description.chars().take(600).collect::<String>()).trim().to_string(),
        source_line: None,
        deadline_ts: Some(e.start_ms),
        deadline_label: Some(crate::episodes::clock_time(e.start_ms)),
        status: "open".into(),
        confidence: "high".into(),
        reasoning: Some("On your Google Calendar.".into()),
        created_at: e.start_ms,
        snoozed_until: None,
        last_reminded_at: None,
        reminder_count: 0,
        completed_by: None,
        completion_evidence: None,
        kind: "meeting".into(),
        contact: names.first().cloned(),
        also_needs_reply: false,
        is_dev: None,
        completed_at: None,
        dismissal_classification: None,
        dismissal_reasoning: None,
        source_site: Some("Google Calendar".into()),
        completion_understanding: None,
        continues_task_id: None,
    }
}

fn gcal_from_row(r: &rusqlite::Row) -> rusqlite::Result<GcalEvent> {
    Ok(GcalEvent {
        id: r.get(0)?,
        calendar_id: r.get(1)?,
        title: r.get(2)?,
        description: r.get(3)?,
        location: r.get(4)?,
        start_ms: r.get(5)?,
        end_ms: r.get(6)?,
        all_day: r.get::<_, i64>(7)? != 0,
        attendees: r.get(8)?,
        organizer: r.get(9)?,
        meet_link: r.get(10)?,
        html_link: r.get(11)?,
        my_response: r.get(12)?,
    })
}

const GCAL_COLS: &str = "id, calendar_id, title, description, location, start_ms, end_ms, all_day, attendees, organizer, meet_link, html_link, my_response";

/// One Drive document as kept.
#[derive(Debug, Clone, Default)]
pub struct GdriveFile {
    pub id: String,
    pub name: String,
    pub mime: String,
    pub modified_ms: i64,
    pub owners: String,
    pub link: Option<String>,
    pub text: String,
}

impl GdriveFile {
    pub fn kind_label(&self) -> &'static str {
        match self.mime.as_str() {
            m if m.ends_with("spreadsheet") => "Google Sheet",
            m if m.ends_with("presentation") => "Google Slides",
            _ => "Google Doc",
        }
    }
}

/// Someone a name could mean, with where this Mac saw them.
#[derive(Debug, Clone)]
pub struct NamedPerson {
    pub shown: String,
    pub email: Option<String>,
    pub seen: String,
}

impl Storage {
    // ---- calendar --------------------------------------------------------------

    pub fn upsert_gcal_event(&self, e: &GcalEvent) {
        let conn = self.conn.lock().unwrap();
        let _ = conn.execute(
            &format!(
                "INSERT INTO google_calendar_events ({GCAL_COLS}, updated_ms) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14)
                 ON CONFLICT(id) DO UPDATE SET calendar_id=excluded.calendar_id, title=excluded.title, description=excluded.description,
                   location=excluded.location, start_ms=excluded.start_ms, end_ms=excluded.end_ms, all_day=excluded.all_day,
                   attendees=excluded.attendees, organizer=excluded.organizer, meet_link=excluded.meet_link, html_link=excluded.html_link,
                   my_response=excluded.my_response, updated_ms=excluded.updated_ms"
            ),
            params![
                e.id, e.calendar_id, e.title, e.description, e.location, e.start_ms, e.end_ms, e.all_day as i64, e.attendees,
                e.organizer, e.meet_link, e.html_link, e.my_response, super::now_ms()
            ],
        );
    }

    /// One event gone from the calendar (cancelled through Jelly), gone here.
    pub fn delete_gcal_event(&self, id: &str) -> bool {
        let conn = self.conn.lock().unwrap();
        conn.execute("DELETE FROM google_calendar_events WHERE id = ?1", [id]).unwrap_or(0) > 0
    }

    /// Drops events of one calendar inside a window that the latest read of
    /// that window no longer returned: cancelled or moved out of it.
    pub fn prune_gcal_window(&self, calendar_id: &str, start_ms: i64, end_ms: i64, keep: &[String]) -> usize {
        let conn = self.conn.lock().unwrap();
        let ids: Vec<String> = conn
            .prepare("SELECT id FROM google_calendar_events WHERE calendar_id = ?1 AND start_ms >= ?2 AND start_ms < ?3")
            .and_then(|mut st| st.query_map(params![calendar_id, start_ms, end_ms], |r| r.get(0)).map(|rows| rows.flatten().collect()))
            .unwrap_or_default();
        let mut n = 0;
        for id in ids.iter().filter(|id| !keep.contains(id)) {
            n += conn.execute("DELETE FROM google_calendar_events WHERE id = ?1", [id]).unwrap_or(0);
        }
        n
    }

    /// Meetings Jelly read off the Google Calendar page or a Gmail
    /// invitation that no Calendar API event clearly matches (same Meet
    /// code, contact's first name, or title), each with the API's events
    /// within an hour of it. A call deleted in Google
    /// Calendar the day before stayed on Today with a brief, because the
    /// screen's copy of a meeting wins over the calendar's
    /// (`upcoming_meeting_tasks`) and nothing checked it against the API.
    /// Only meetings the calendar read `synced_at` covers, and only ones seen
    /// before that read started. No nearby events: cancelled. Nearby but
    /// unmatched: the model decides (`google_sync::check_meetings_against_calendar`).
    pub fn meetings_to_check_against_calendar(&self, synced_at: i64, window_end: i64) -> Vec<(Task, Vec<GcalEvent>)> {
        let from_calendar = |t: &Task| {
            let site = t.source_site.as_deref().unwrap_or("");
            let invite = t.source_app_name == "Gmail"
                && ["invitation:", "updated invitation", "invitation from google calendar"]
                    .iter()
                    .any(|w| format!("{} {}", t.source_window_title.as_deref().unwrap_or(""), t.source_snippet).to_lowercase().contains(w));
            site == "Google Calendar" || t.source_app_name == "Google Calendar" || invite
        };
        self.list_tasks()
            .into_iter()
            .filter(|t| t.status == "open" && from_calendar(t) && t.created_at < synced_at - 60_000)
            .filter(|t| t.deadline_ts.is_some_and(|d| d >= synced_at - 3_600_000 && d < window_end))
            .filter_map(|t| {
                let d = t.deadline_ts.unwrap_or(0);
                let code = super::meeting_code_in_task(&format!("{} {}", t.description, t.source_snippet)).map(|c| c.to_lowercase());
                let contact = t.contact.as_deref().map(|c| c.split_whitespace().next().unwrap_or("").to_lowercase()).filter(|c| c.len() > 1);
                let desc = t.description.to_lowercase();
                let near = self.gcal_events_between(d - 3_600_000, d + 3_600_000);
                let clearly_there = near.iter().any(|e| {
                    let ecode = e.meet_link.as_deref().and_then(super::meeting_code_in_task).map(|c| c.to_lowercase());
                    let names = format!("{} {}", e.title, e.attendees).to_lowercase();
                    (code.is_some() && code == ecode) || contact.as_deref().is_some_and(|c| names.contains(c)) || e.title.to_lowercase() == desc
                });
                (!clearly_there).then_some((t, near))
            })
            .collect()
    }

    /// Closes meetings as cancelled: no longer on Google Calendar. Returns
    /// the ids closed (still open until now).
    pub fn close_cancelled_meetings(&self, ids: &[String]) -> Vec<String> {
        let conn = self.conn.lock().unwrap();
        ids.iter()
            .filter(|id| {
                conn.execute(
                    "UPDATE tasks SET status = 'dismissed', dismissal_classification = 'cancelled',
                       dismissal_reasoning = 'No longer on your Google Calendar.', updated_at = ?2 WHERE id = ?1 AND status = 'open'",
                    params![id, super::now_ms()],
                )
                .unwrap_or(0)
                    > 0
            })
            .cloned()
            .collect()
    }

    pub fn gcal_events_between(&self, start_ms: i64, end_ms: i64) -> Vec<GcalEvent> {
        let conn = self.conn.lock().unwrap();
        conn.prepare(&format!(
            "SELECT {GCAL_COLS} FROM google_calendar_events WHERE start_ms < ?2 AND end_ms > ?1 ORDER BY start_ms LIMIT 200"
        ))
        .and_then(|mut st| st.query_map(params![start_ms, end_ms], gcal_from_row).map(|rows| rows.flatten().collect()))
        .unwrap_or_default()
    }

    pub fn gcal_event(&self, id: &str) -> Option<GcalEvent> {
        let conn = self.conn.lock().unwrap();
        conn.query_row(&format!("SELECT {GCAL_COLS} FROM google_calendar_events WHERE id = ?1"), [id], gcal_from_row).ok()
    }

    /// The calendar event a call belongs to: same Meet code in its link, or
    /// failing that the one running at `at_ms` with a call link.
    pub fn gcal_event_for_call(&self, meet_code: Option<&str>, at_ms: i64) -> Option<GcalEvent> {
        let around = self.gcal_events_between(at_ms - 30 * 60_000, at_ms + 30 * 60_000);
        if let Some(code) = meet_code.filter(|c| !c.is_empty()) {
            if let Some(e) = around.iter().find(|e| e.meet_link.as_deref().is_some_and(|l| l.contains(code))) {
                return Some(e.clone());
            }
        }
        around.into_iter().find(|e| !e.all_day && e.start_ms <= at_ms + 10 * 60_000 && e.end_ms >= at_ms && e.meet_link.is_some())
    }

    /// A calendar event as the meeting views' stand-in task (id "gcal:..."):
    /// prep, predictions and "Next conversation" are built on tasks. Never
    /// stored as a task and never shown in Open Loops -- a meeting on the
    /// calendar is not something the reader owes.
    pub fn gcal_task(&self, task_id: &str) -> Option<Task> {
        let e = self.gcal_event(task_id.strip_prefix("gcal:")?)?;
        Some(gcal_as_task(&e))
    }

    /// Calendar meetings in the next two days with someone else in them,
    /// that the reader has not declined and that have not already been
    /// held -- for `upcoming_meeting_tasks`, which adds them to what the
    /// screen found.
    pub(super) fn upcoming_gcal_tasks(&self, now: i64, soon: i64, held: &[(String, i64)]) -> Vec<(Task, Option<String>)> {
        self.gcal_events_between(now - 3_600_000, soon)
            .into_iter()
            .filter(|e| !e.all_day && e.start_ms >= now - 3_600_000 && e.start_ms <= soon)
            .filter(|e| e.my_response.as_deref() != Some("declined"))
            .filter(|e| !e.attendee_names().is_empty() || e.meet_link.is_some())
            .filter_map(|e| {
                let code = e.meet_link.as_deref().and_then(|l| super::meeting_code_in_task(l));
                if let Some(c) = code.as_deref() {
                    if held.iter().any(|(h, started)| h.eq_ignore_ascii_case(c) && *started + 15 * 60_000 >= e.start_ms) {
                        return None;
                    }
                }
                Some((gcal_as_task(&e), code))
            })
            .collect()
    }

    // ---- drive -----------------------------------------------------------------

    pub fn upsert_gdrive_file(&self, f: &GdriveFile) {
        let conn = self.conn.lock().unwrap();
        let _ = conn.execute(
            "INSERT INTO google_drive_files (id, name, mime, modified_ms, owners, link, text) VALUES (?1,?2,?3,?4,?5,?6,?7)
             ON CONFLICT(id) DO UPDATE SET name=excluded.name, mime=excluded.mime, modified_ms=excluded.modified_ms,
               owners=excluded.owners, link=excluded.link, text=excluded.text",
            params![f.id, f.name, f.mime, f.modified_ms, f.owners, f.link, f.text],
        );
    }

    /// The Gmail thread a synced mail's event came from.
    pub fn gmail_thread_for_event(&self, event_id: i64) -> Option<String> {
        let conn = self.conn.lock().unwrap();
        conn.query_row("SELECT thread_id FROM google_gmail_seen WHERE event_id = ?1 AND thread_id IS NOT NULL LIMIT 1", [event_id], |r| r.get(0)).ok()
    }

    pub fn gdrive_modified_ms(&self, id: &str) -> Option<i64> {
        let conn = self.conn.lock().unwrap();
        conn.query_row("SELECT modified_ms FROM google_drive_files WHERE id = ?1", [id], |r| r.get(0)).ok()
    }

    pub fn gdrive_file(&self, id: &str) -> Option<GdriveFile> {
        let conn = self.conn.lock().unwrap();
        conn.query_row("SELECT id, name, mime, modified_ms, owners, link, text FROM google_drive_files WHERE id = ?1", [id], |r| {
            Ok(GdriveFile { id: r.get(0)?, name: r.get(1)?, mime: r.get(2)?, modified_ms: r.get(3)?, owners: r.get(4)?, link: r.get(5)?, text: r.get(6)? })
        })
        .ok()
    }

    /// Drive documents edited since `since_ms`, newest first.
    pub fn gdrive_recent(&self, since_ms: i64, limit: usize) -> Vec<GdriveFile> {
        let conn = self.conn.lock().unwrap();
        conn.prepare("SELECT id, name, mime, modified_ms, owners, link, '' FROM google_drive_files WHERE modified_ms >= ?1 ORDER BY modified_ms DESC LIMIT ?2")
            .and_then(|mut st| {
                st.query_map(params![since_ms, limit as i64], |r| {
                    Ok(GdriveFile { id: r.get(0)?, name: r.get(1)?, mime: r.get(2)?, modified_ms: r.get(3)?, owners: r.get(4)?, link: r.get(5)?, text: r.get(6)? })
                })
                .map(|rows| rows.flatten().collect())
            })
            .unwrap_or_default()
    }

    /// Drive documents, optionally of one kind (a mime suffix: "document",
    /// "spreadsheet", "presentation") and whose name contains `query`,
    /// newest first, with how many there are in all.
    pub fn gdrive_list(&self, kind: Option<&str>, query: Option<&str>, limit: usize) -> (usize, Vec<GdriveFile>) {
        let conn = self.conn.lock().unwrap();
        let kind_like = kind.map(|k| format!("%{k}")).unwrap_or_else(|| "%".into());
        let name_like = format!("%{}%", query.unwrap_or("").trim());
        let total: i64 = conn
            .query_row("SELECT COUNT(*) FROM google_drive_files WHERE mime LIKE ?1 AND name LIKE ?2", params![kind_like, name_like], |r| r.get(0))
            .unwrap_or(0);
        let rows = conn
            .prepare("SELECT id, name, mime, modified_ms, owners, link, '' FROM google_drive_files WHERE mime LIKE ?1 AND name LIKE ?2 ORDER BY modified_ms DESC LIMIT ?3")
            .and_then(|mut st| {
                st.query_map(params![kind_like, name_like, limit as i64], |r| {
                    Ok(GdriveFile { id: r.get(0)?, name: r.get(1)?, mime: r.get(2)?, modified_ms: r.get(3)?, owners: r.get(4)?, link: r.get(5)?, text: r.get(6)? })
                })
                .map(|rows| rows.flatten().collect())
            })
            .unwrap_or_default();
        (total as usize, rows)
    }

    /// Mail synced from Gmail since `since_ms`, newest first, as capture
    /// events (read through `get_events_by_ids`, which undoes the storage
    /// compression older events get). `query` keeps mail whose text holds
    /// it, case-insensitively.
    pub fn gmail_recent(&self, since_ms: i64, query: Option<&str>, limit: usize) -> Vec<super::Event> {
        let ids: Vec<i64> = {
            let conn = self.conn.lock().unwrap();
            conn.prepare(
                "SELECT e.id FROM events e JOIN google_gmail_seen g ON g.event_id = e.id
                 WHERE e.ts_utc >= ?1 ORDER BY e.ts_utc DESC LIMIT ?2",
            )
            .and_then(|mut st| st.query_map(params![since_ms, 2000i64], |r| r.get(0)).map(|rows| rows.flatten().collect()))
            .unwrap_or_default()
        };
        let q = query.map(|q| q.trim().to_lowercase()).filter(|q| !q.is_empty());
        let mut out: Vec<super::Event> = Vec::new();
        for chunk in ids.chunks(200) {
            let mut evs = self.get_events_by_ids(chunk);
            evs.sort_by(|a, b| b.ts_utc.cmp(&a.ts_utc));
            for e in evs {
                if q.as_ref().is_none_or(|q| e.content.to_lowercase().contains(q.as_str())) {
                    out.push(e);
                    if out.len() >= limit {
                        return out;
                    }
                }
            }
        }
        out
    }

    // ---- contacts --------------------------------------------------------------

    #[allow(clippy::too_many_arguments)]
    pub fn upsert_gcontact(&self, resource: &str, name: &str, emails: &str, phones: &str, org: &str, title: &str, birthday: &str, other: bool) {
        let conn = self.conn.lock().unwrap();
        let _ = conn.execute(
            "INSERT INTO google_contacts (resource, name, emails, phones, org, title, birthday, other) VALUES (?1,?2,?3,?4,?5,?6,?7,?8)
             ON CONFLICT(resource) DO UPDATE SET name=excluded.name, emails=excluded.emails, phones=excluded.phones, org=excluded.org,
               title=excluded.title, birthday=excluded.birthday, other=excluded.other",
            params![resource, name, emails, phones, org, title, birthday, other as i64],
        );
    }

    /// What the reader's Google contacts say about someone, by name, as one
    /// line for a person's context: "Google Contacts: Head of Growth at
    /// Acme; jay@acme.com; birthday 14 March".
    pub fn gcontact_line(&self, name: &str) -> Option<String> {
        let name = name.trim();
        if name.chars().count() < 3 {
            return None;
        }
        let conn = self.conn.lock().unwrap();
        let (emails, org, title, birthday): (String, String, String, String) = conn
            .query_row(
                "SELECT emails, org, title, birthday FROM google_contacts WHERE name = ?1 COLLATE NOCASE
                 ORDER BY other ASC, length(org) + length(title) DESC LIMIT 1",
                [name],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .ok()?;
        let mut parts: Vec<String> = Vec::new();
        match (title.trim(), org.trim()) {
            ("", "") => {}
            (t, "") => parts.push(t.to_string()),
            ("", o) => parts.push(format!("at {o}")),
            (t, o) => parts.push(format!("{t} at {o}")),
        }
        if let Some(e) = emails.lines().next().filter(|e| !e.is_empty()) {
            parts.push(e.to_string());
        }
        if !birthday.is_empty() {
            parts.push(format!("birthday {birthday}"));
        }
        (!parts.is_empty()).then(|| format!("Google Contacts: {}", parts.join("; ")))
    }

    /// The email address the reader's contacts have for a name, for an
    /// action that writes to someone ("email Jay", "invite Dana").
/// Contacts matching a name, email or company (saved ones first), and how
    /// many there are in all: (saved, other contacts, one line each).
    pub fn gcontact_search(&self, query: &str, limit: usize) -> (i64, i64, Vec<String>) {
        let conn = self.conn.lock().unwrap();
        let count = |other: i64| conn.query_row("SELECT COUNT(*) FROM google_contacts WHERE other = ?1", [other], |r| r.get::<_, i64>(0)).unwrap_or(0);
        let (saved, others) = (count(0), count(1));
        let q = query.trim().to_lowercase();
        let like = format!("%{q}%");
        let rows: Vec<String> = conn
            .prepare(
                "SELECT name, emails, phones, org, title, birthday, other FROM google_contacts
                 WHERE ?1 = '' OR lower(name) LIKE ?2 OR lower(emails) LIKE ?2 OR lower(org) LIKE ?2
                 ORDER BY other ASC, (lower(name) LIKE ?3) DESC, name COLLATE NOCASE LIMIT ?4",
            )
            .and_then(|mut st| {
                st.query_map(rusqlite::params![q, like, format!("{q}%"), limit as i64], |r| {
                    let (name, emails, phones, org, title, birthday, other): (String, String, String, String, String, String, i64) =
                        (r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?);
                    let mut parts = vec![if name.is_empty() { "(no name)".to_string() } else { name }];
                    let role = match (title.is_empty(), org.is_empty()) {
                        (false, false) => format!("{title} at {org}"),
                        (false, true) => title,
                        (true, false) => org,
                        _ => String::new(),
                    };
                    for p in [role, emails.replace('\n', ", "), phones.replace('\n', ", ")] {
                        if !p.is_empty() {
                            parts.push(p);
                        }
                    }
                    if !birthday.is_empty() {
                        parts.push(format!("birthday {birthday}"));
                    }
                    if other == 1 {
                        parts.push("emailed, not saved".into());
                    }
                    Ok(format!("- {}", parts.join(" · ")))
                })
                .map(|it| it.filter_map(Result::ok).collect())
            })
            .unwrap_or_default();
        (saved, others, rows)
    }

    pub fn gcontact_email_for_name(&self, name: &str) -> Option<String> {
        let name = name.trim();
        if name.contains('@') {
            return Some(name.to_lowercase());
        }
        if name.chars().count() < 2 {
            return None;
        }
        let conn = self.conn.lock().unwrap();
        let first = |sql: &str, arg: String| -> Option<String> {
            conn.query_row(sql, [arg], |r| r.get::<_, String>(0)).ok().and_then(|e| e.lines().next().map(str::to_string)).filter(|e| !e.is_empty())
        };
        first("SELECT emails FROM google_contacts WHERE name = ?1 COLLATE NOCASE AND emails != '' ORDER BY other ASC LIMIT 1", name.to_string())
            .or_else(|| first("SELECT emails FROM google_contacts WHERE name LIKE ?1 AND emails != '' ORDER BY other ASC, length(name) LIMIT 1", format!("{name} %")))
    }

    /// Whether a mail item came through the Gmail connection (its source
    /// capture is one the sync took) rather than off the screen.
    pub fn mail_item_via_gmail_api(&self, item_id: &str) -> bool {
        let conn = self.conn.lock().unwrap();
        conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM mail_items m JOIN google_gmail_seen g ON g.event_id = m.source_event_id WHERE m.id = ?1)",
            [item_id],
            |r| r.get::<_, i64>(0),
        )
        .map(|n| n > 0)
        .unwrap_or(false)
    }

    /// When the newest email taken from Gmail arrived, if any.
    pub fn newest_gmail_ts(&self) -> Option<i64> {
        let conn = self.conn.lock().unwrap();
        conn.query_row("SELECT MAX(e.ts_utc) FROM events e JOIN google_gmail_seen g ON g.event_id = e.id", [], |r| r.get::<_, Option<i64>>(0)).ok().flatten()
    }

    /// An email address for a name, from everything the Mac holds: the
    /// reader's Google Contacts, then what memory learned about the
    /// person, then the senders of mail read from Gmail (live 2026-10-25:
    /// "draft a reply to Yannick" was refused for want of an address while
    /// Yannick's mail, with the address, sat in memory).
    pub fn known_email_for_name(&self, name: &str) -> Option<String> {
        if let Some(e) = self.gcontact_email_for_name(name) {
            return Some(e);
        }
        let name = name.trim();
        if name.chars().count() < 2 {
            return None;
        }
        let keys: Vec<String> = [self.find_person_by_name(name), Some(format!("name:{}", name.to_lowercase()))].into_iter().flatten().collect();
        for key in &keys {
            if let Some(e) = self.person_identities(key).into_iter().find(|(k, _, _)| k == "email").map(|(_, v, _)| v) {
                return Some(e.to_lowercase());
            }
        }
        // Anything less than an exact match is not decided here: the
        // candidates go to the model with their evidence (`people_named`),
        // and it knows the user. Even "the only one
        // with an address" is a guess when a contact of that name has none.
        None
    }

    /// Everyone on this Mac who could be meant by `name`, with the evidence
    /// for each: the reader's contacts (with or without an address), the
    /// people memory knows (with their relation), and the senders of mail
    /// read from Gmail (with the subject and date). Gathered by name, not
    /// decided here: which of them is meant is for the model, which knows
    /// the user. Matching words is not reasoning.
    pub fn people_named(&self, name: &str) -> Vec<NamedPerson> {
        let name = name.trim();
        let first = name.split_whitespace().next().unwrap_or(name).to_lowercase();
        if first.chars().count() < 3 {
            return Vec::new();
        }
        let named = |shown: &str| -> bool { shown.to_lowercase().split(|c: char| !c.is_alphanumeric()).any(|w| w == first) };
        let mut out: Vec<NamedPerson> = Vec::new();
        let mut add = |shown: &str, email: Option<String>, seen: String| {
            let email = email.map(|e| e.trim().to_lowercase()).filter(|e| e.contains('@'));
            let shown = shown.trim().to_string();
            if let Some(e) = &email {
                if let Some(have) = out.iter_mut().find(|p| p.email.as_deref() == Some(e.as_str())) {
                    if !have.seen.contains(&seen) {
                        have.seen.push_str("; ");
                        have.seen.push_str(&seen);
                    }
                    return;
                }
            } else if out.iter().any(|p| p.email.is_none() && p.shown.eq_ignore_ascii_case(&shown)) {
                return;
            }
            out.push(NamedPerson { shown, email, seen });
        };
        let contacts: Vec<(String, String)> = {
            let conn = self.conn.lock().unwrap();
            let rows = conn
                .prepare("SELECT name, emails FROM google_contacts WHERE lower(name) LIKE ?1 ORDER BY other ASC, length(name)")
                .and_then(|mut st| st.query_map([format!("%{first}%")], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))).map(|it| it.filter_map(Result::ok).collect::<Vec<_>>()));
            rows.unwrap_or_default()
        };
        for (n, emails) in contacts {
            if named(&n) {
                let e = emails.lines().next().filter(|e| !e.is_empty()).map(str::to_string);
                add(&n, e.clone(), if e.is_some() { "in Google Contacts".into() } else { "in Google Contacts, with no email".into() });
            }
        }
        for p in self.list_people_you_know() {
            if named(&p.display_name) {
                let relation = p.relations.first().map(|r| r.value.clone()).filter(|r| !r.is_empty());
                let ids = self.person_identities(&p.person_id);
                let email = ids.iter().find(|(k, _, _)| k == "email").map(|(_, v, _)| v.clone());
                let seen = match relation {
                    Some(r) => format!("in memory as the user's {r}"),
                    None => "in memory".into(),
                };
                add(&p.display_name, email, seen);
            }
        }
        // People memory holds under a bare name key (research, corrections).
        let identities: Vec<(String, String)> = {
            let conn = self.conn.lock().unwrap();
            conn.prepare("SELECT person_key, value FROM person_identities WHERE kind = 'email' AND lower(person_key) LIKE ?1 ORDER BY seen_at DESC")
                .and_then(|mut st| st.query_map([format!("%{first}%")], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))).map(|it| it.filter_map(Result::ok).collect::<Vec<_>>()))
                .unwrap_or_default()
        };
        for (key, email) in identities {
            let shown = key.strip_prefix("name:").unwrap_or(&key).to_string();
            if named(&shown) {
                add(&shown, Some(email), "in memory".into());
            }
        }
        let bodies: Vec<(String, i64)> = {
            let conn = self.conn.lock().unwrap();
            conn.prepare(
                "SELECT e.content, e.ts_utc FROM events e JOIN google_gmail_seen g ON g.event_id = e.id
                 WHERE lower(e.content) LIKE ?1 ORDER BY e.ts_utc DESC LIMIT 200",
            )
            .and_then(|mut st| st.query_map([format!("%\nfrom: %{first}%<%>%")], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))).map(|it| it.filter_map(Result::ok).collect::<Vec<_>>()))
            .unwrap_or_default()
        };
        for (c, ts) in bodies {
            let field = |k: &str| c.lines().find_map(|l| l.strip_prefix(k)).unwrap_or("").trim().to_string();
            let from = field("From:");
            if let Some((shown, addr)) = from.rsplit_once('<') {
                if named(shown) {
                    add(shown, Some(addr.trim_end_matches('>').to_string()), format!("wrote \"{}\" on {}", field("Subject:").chars().take(60).collect::<String>(), crate::episodes::clock_date(ts)));
                }
            }
        }
        out
    }

    /// Short form: the addresses of everyone `people_named` finds who has one.
    pub fn emails_for_first_name(&self, name: &str) -> Vec<(String, String)> {
        self.people_named(name).into_iter().filter_map(|p| p.email.map(|e| (p.shown, e))).collect()
    }

    /// The name the reader's contacts give an email address.
    pub fn gcontact_name_for_email(&self, email: &str) -> Option<String> {
        let email = email.trim().to_lowercase();
        if email.is_empty() {
            return None;
        }
        let conn = self.conn.lock().unwrap();
        conn.query_row(
            "SELECT name FROM google_contacts WHERE (char(10) || lower(emails) || char(10)) LIKE ?1 AND name != '' ORDER BY other ASC LIMIT 1",
            [format!("%\n{email}\n%")],
            |r| r.get(0),
        )
        .ok()
    }

    // ---- gmail -----------------------------------------------------------------

    pub fn gmail_seen(&self, message_id: &str) -> bool {
        let conn = self.conn.lock().unwrap();
        conn.query_row("SELECT 1 FROM google_gmail_seen WHERE message_id = ?1", [message_id], |_| Ok(())).is_ok()
    }

    pub fn mark_gmail_seen(&self, message_id: &str, thread_id: &str, event_id: Option<i64>, ts: i64) {
        let conn = self.conn.lock().unwrap();
        let _ = conn.execute(
            "INSERT OR IGNORE INTO google_gmail_seen (message_id, thread_id, event_id, ts) VALUES (?1, ?2, ?3, ?4)",
            params![message_id, thread_id, event_id, ts],
        );
    }

    /// A synced message's event carries the email's own time, not the
    /// moment it was synced, so recency ranks it where it belongs.
    pub fn set_event_time(&self, event_id: i64, ts: i64) {
        let conn = self.conn.lock().unwrap();
        let _ = conn.execute("UPDATE events SET ts_utc = ?1 WHERE id = ?2", params![ts, event_id]);
    }

    // ---- the memory index ------------------------------------------------------

    pub(super) fn pending_google_index(conn: &Connection, out: &mut Vec<PendingNote>) {
        let stale = |stored: Option<String>, hash: &str| stored.as_deref() != Some(hash);
        if let Ok(mut st) = conn.prepare(&format!("SELECT {GCAL_COLS}, indexed_hash FROM google_calendar_events ORDER BY start_ms DESC LIMIT 2000")) {
            let rows = st.query_map([], |r| Ok((gcal_from_row(r)?, r.get::<_, Option<String>>(13)?)));
            for (e, stored) in rows.into_iter().flatten().flatten() {
                let text = e.text();
                let hash = index_hash(&text);
                if stale(stored, &hash) {
                    out.push(PendingNote { kind: "gcal", id: e.id, text, hash });
                }
            }
        }
        if let Ok(mut st) = conn.prepare("SELECT id, name, mime, text, indexed_hash FROM google_drive_files ORDER BY modified_ms DESC LIMIT 1000") {
            let rows = st.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?, r.get::<_, String>(3)?, r.get::<_, Option<String>>(4)?)));
            for (id, name, mime, body, stored) in rows.into_iter().flatten().flatten() {
                let label = GdriveFile { mime, ..Default::default() }.kind_label();
                let text = format!("{label}: {name}\n{}", body.chars().take(6_000).collect::<String>());
                let hash = index_hash(&text);
                if stale(stored, &hash) {
                    out.push(PendingNote { kind: "gdoc", id, text, hash });
                }
            }
        }
    }

    pub(super) fn google_note_hit(&self, kind: &str, id: &str) -> Option<NoteHit> {
        match kind {
            "gcal" => {
                let e = self.gcal_event(id)?;
                Some(NoteHit { kind: "gcal".into(), id: id.into(), title: e.title.clone(), body: e.text(), with: e.attendee_names(), at: e.start_ms })
            }
            "gdoc" => {
                let f = self.gdrive_file(id)?;
                let body: String = f.text.chars().take(1_500).collect();
                Some(NoteHit { kind: "gdoc".into(), id: id.into(), title: format!("{} ({})", f.name, f.kind_label()), body, with: Vec::new(), at: f.modified_ms })
            }
            _ => None,
        }
    }

    /// How much each Google app has put in memory, for Settings.
    pub fn google_counts(&self) -> serde_json::Value {
        let conn = self.conn.lock().unwrap();
        let n = |sql: &str| conn.query_row(sql, [], |r| r.get::<_, i64>(0)).unwrap_or(0);
        serde_json::json!({
            "gmail": n("SELECT COUNT(*) FROM google_gmail_seen WHERE event_id IS NOT NULL"),
            "calendar": n("SELECT COUNT(*) FROM google_calendar_events"),
            "contacts": n("SELECT COUNT(*) FROM google_contacts"),
            "drive": n("SELECT COUNT(*) FROM google_drive_files"),
        })
    }

    /// Removes what the Google apps put in memory: calendar events, Drive
    /// documents and contact cards, and the emails taken from Gmail with the
    /// messages and threads they made. Returns the event ids removed, so
    /// the caller can drop their vectors too.
    pub fn forget_google_data(&self) -> Vec<i64> {
        let conn = self.conn.lock().unwrap();
        let ids: Vec<i64> = conn
            .prepare("SELECT event_id FROM google_gmail_seen WHERE event_id IS NOT NULL")
            .and_then(|mut st| st.query_map([], |r| r.get(0)).map(|rows| rows.flatten().collect()))
            .unwrap_or_default();
        for chunk in ids.chunks(500) {
            let list = chunk.iter().map(|i| i.to_string()).collect::<Vec<_>>().join(",");
            let _ = conn.execute(&format!("DELETE FROM messages WHERE source_event_id IN ({list})"), []);
            let _ = conn.execute(&format!("DELETE FROM events WHERE id IN ({list})"), []);
        }
        let _ = conn.execute(
            "DELETE FROM conversations WHERE app_name = 'Gmail' AND NOT EXISTS (SELECT 1 FROM messages m WHERE m.conversation_id = conversations.id)",
            [],
        );
        let _ = conn.execute_batch(
            "DELETE FROM google_calendar_events; DELETE FROM google_drive_files; DELETE FROM google_contacts; DELETE FROM google_gmail_seen;",
        );
        ids
    }
}

#[cfg(test)]
mod tests {
    /// 2026-10-25: an address is found wherever the Mac holds it, not
    /// only in Google Contacts.
    #[test]
    fn an_address_comes_from_contacts_then_memory() {
        let s = crate::storage::Storage::in_memory_for_tests();
        assert_eq!(s.known_email_for_name("yannick@example.com").as_deref(), Some("yannick@example.com"));
        assert!(s.known_email_for_name("Yannick").is_none());
        s.add_person_identity("name:yannick bergstrom", "email", "Yannick@Example.com", "research", 1);
        assert_eq!(s.known_email_for_name("Yannick Bergstrom").as_deref(), Some("yannick@example.com"));
        assert!(s.known_email_for_name("Y").is_none(), "one letter is not a name");
        // Whole words only, and one match or none: "Sam" is not Samantha,
        // and two Sams are a question, not a guess.
        s.add_person_identity("name:samantha roy", "email", "sam.roy@example.com", "research", 1);
        assert!(s.emails_for_first_name("Sam").is_empty(), "Sam is not Samantha");
        s.add_person_identity("name:sam patel", "email", "sam@patel.in", "research", 1);
        s.add_person_identity("name:sam khan", "email", "sam@khan.in", "research", 1);
        assert_eq!(s.emails_for_first_name("Sam").len(), 2);
        assert!(s.known_email_for_name("Sam").is_none(), "a first name alone is for the model to settle");
        assert_eq!(s.known_email_for_name("Sam Khan").as_deref(), Some("sam@khan.in"), "an exact name goes straight through");
        assert!(s.known_email_for_name("Sam Patel").is_some());
        s.add_person_identity("name:tara iyer", "email", "tara@iyer.in", "research", 1);
        assert!(s.known_email_for_name("Tara").is_none(), "one Tara with an address is still the model's call");
        assert_eq!(s.people_named("Tara").len(), 1);
    }

    use super::*;

    fn event(id: &str, start: i64, who: &str, response: &str) -> GcalEvent {
        GcalEvent {
            id: format!("primary|{id}"),
            calendar_id: "primary".into(),
            title: format!("{who} <> Nishant"),
            start_ms: start,
            end_ms: start + 30 * 60_000,
            attendees: format!("{who} <{}@x.com> (accepted)\nNishant <n@x.com> ({response}) (self)", who.to_lowercase()),
            my_response: Some(response.into()),
            meet_link: Some("https://meet.google.com/abc-defg-hij".into()),
            ..Default::default()
        }
    }

    #[test]
    fn calendar_meetings_join_upcoming_meetings_but_never_open_loops() {
        let s = Storage::in_memory_for_tests();
        let now = super::super::now_ms();
        s.upsert_gcal_event(&event("a", now + 2 * 3_600_000, "Jay", "accepted"));
        s.upsert_gcal_event(&event("b", now + 3 * 3_600_000, "Maya", "declined"));
        s.upsert_gcal_event(&GcalEvent { all_day: true, ..event("c", now + 3_600_000, "Leo", "accepted") });
        let up = s.upcoming_meeting_tasks();
        let ids: Vec<&str> = up.iter().map(|(t, _)| t.id.as_str()).collect();
        assert_eq!(ids, vec!["gcal:primary|a"], "declined and all-day left out");
        assert_eq!(up[0].0.contact.as_deref(), Some("Jay"));
        assert_eq!(up[0].1.as_deref(), Some("abc-defg-hij"));
        assert!(s.list_tasks().is_empty(), "nothing written to the task list");
        assert_eq!(s.meeting_task("gcal:primary|a").unwrap().description, "Jay <> Nishant");
    }

    #[test]
    fn calendar_events_are_searchable_notes_and_get_indexed() {
        let s = Storage::in_memory_for_tests();
        s.upsert_gcal_event(&event("a", 1_791_500_000_000, "Jay", "accepted"));
        let hit = s.note_hit("gcal", "primary|a").unwrap();
        assert!(hit.body.contains("With Jay"));
        assert_eq!(hit.with, vec!["Jay"]);
        let pending = s.notes_needing_index(50);
        let p = pending.iter().find(|p| p.kind == "gcal").expect("queued for the index");
        s.mark_note_indexed("gcal", &p.id, &p.hash);
        assert!(!s.notes_needing_index(50).iter().any(|p| p.kind == "gcal"), "indexed once");
    }

    #[test]
    fn a_contact_card_adds_to_a_person_and_names_an_address() {
        let s = Storage::in_memory_for_tests();
        s.upsert_gcontact("people/1", "Jay Mercer", "jay@acme.com\njay@example.com", "", "Acme", "Founder", "14 March", false);
        assert_eq!(s.gcontact_line("jay mercer").unwrap(), "Google Contacts: Founder at Acme; jay@acme.com; birthday 14 March");
        assert_eq!(s.gcontact_name_for_email("JAY@example.com").as_deref(), Some("Jay Mercer"));
        assert!(s.gcontact_name_for_email("ay@example.com").is_none(), "whole addresses only");
    }

    #[test]
    fn contacts_are_found_by_name_email_or_company_and_counted() {
        let s = Storage::in_memory_for_tests();
        s.upsert_gcontact("people/1", "Anurag Sethi", "anurag@acme.com", "", "Acme", "Designer", "", false);
        s.upsert_gcontact("people/2", "Dana Whitfield", "dana@x.com", "", "", "", "", false);
        s.upsert_gcontact("other/3", "Anurag K", "ak@y.com", "", "", "", "", true);
        let (saved, other, lines) = s.gcontact_search("anurag", 10);
        assert_eq!((saved, other), (2, 1));
        assert_eq!(lines.len(), 2);
        assert!(lines[0].starts_with("- Anurag Sethi · Designer at Acme · anurag@acme.com"), "{lines:?}");
        assert!(lines[1].ends_with("emailed, not saved"), "saved contacts first: {lines:?}");
        assert_eq!(s.gcontact_search("acme", 10).2.len(), 1, "by company");
        assert_eq!(s.gcontact_search("", 10).2.len(), 3, "no query lists them");
    }
}
