//! What Jelly got ready without being asked (`initiative.rs`):
//! a follow-up after a call, a nudge to someone
//! late on a promise, a brief before a call, a reply to a clashing invite.
//! One row each, kept until the reader sends it, says "Not needed", or (for
//! a brief) reads it. The draft card itself (`actions::PendingAction`) is
//! kept here too, so it survives a restart: the in-memory list of
//! proposals does not.

use super::Storage;
use rusqlite::{params, Connection, OptionalExtension};

pub(super) fn create_tables(conn: &Connection) {
    let _ = conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS ready_items (
             id          TEXT PRIMARY KEY,
             kind        TEXT NOT NULL,
             ref_key     TEXT NOT NULL UNIQUE,
             title       TEXT NOT NULL,
             why         TEXT NOT NULL,
             source      TEXT NOT NULL,
             contact     TEXT,
             chat_id     TEXT,
             action      TEXT,
             quotes      TEXT NOT NULL DEFAULT '[]',
             state       TEXT NOT NULL DEFAULT 'ready',
             later_until INTEGER,
             created_at  INTEGER NOT NULL,
             updated_at  INTEGER NOT NULL
         );
         CREATE INDEX IF NOT EXISTS ready_items_state ON ready_items(state, created_at);",
    );
}

/// One line of evidence: who said it, and their words.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize, PartialEq)]
pub struct ReadyQuote {
    pub who: String,
    pub text: String,
}

/// A thing Jelly got ready, as the Home card and the notch show it.
#[derive(Clone, Debug, serde::Serialize)]
pub struct ReadyItem {
    pub id: String,
    /// "followup" | "nudge" | "brief" | "clash"
    pub kind: String,
    pub title: String,
    pub why: String,
    /// What it is about, for its mark: "gmail", "x", "whatsapp", "meet", "calendar"...
    pub source: String,
    pub contact: Option<String>,
    pub chat_id: Option<String>,
    pub quotes: Vec<ReadyQuote>,
    /// "ready" | "done" | "dismissed"
    pub state: String,
    pub later_until: Option<i64>,
    pub created_at: i64,
}

/// What a new row carries.
pub struct NewReady<'a> {
    pub kind: &'a str,
    pub ref_key: &'a str,
    pub title: &'a str,
    pub why: &'a str,
    pub source: &'a str,
    pub contact: Option<&'a str>,
    pub chat_id: Option<&'a str>,
    pub action: Option<&'a serde_json::Value>,
    pub quotes: &'a [ReadyQuote],
}

fn row_to_item(r: &rusqlite::Row) -> rusqlite::Result<ReadyItem> {
    let quotes: String = r.get(7)?;
    Ok(ReadyItem {
        id: r.get(0)?,
        kind: r.get(1)?,
        title: r.get(2)?,
        why: r.get(3)?,
        source: r.get(4)?,
        contact: r.get(5)?,
        chat_id: r.get(6)?,
        quotes: serde_json::from_str(&quotes).unwrap_or_default(),
        state: r.get(8)?,
        later_until: r.get(9)?,
        created_at: r.get(10)?,
    })
}

const COLS: &str = "id, kind, title, why, source, contact, chat_id, quotes, state, later_until, created_at";

impl Storage {
    /// Whether this thing was already got ready once (whatever became of
    /// it): each call, promise and invite is looked at once.
    pub fn ready_exists(&self, ref_key: &str) -> bool {
        let conn = self.conn.lock().unwrap();
        conn.query_row("SELECT 1 FROM ready_items WHERE ref_key = ?1", params![ref_key], |_| Ok(()))
            .optional()
            .ok()
            .flatten()
            .is_some()
    }

    /// Records a new ready thing. `None` when its ref_key was already used.
    pub fn insert_ready(&self, new: &NewReady, now: i64) -> Option<String> {
        let id = uuid::Uuid::new_v4().to_string();
        let conn = self.conn.lock().unwrap();
        let n = conn
            .execute(
                "INSERT OR IGNORE INTO ready_items (id, kind, ref_key, title, why, source, contact, chat_id, action, quotes, state, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, 'ready', ?11, ?11)",
                params![
                    id,
                    new.kind,
                    new.ref_key,
                    new.title,
                    new.why,
                    new.source,
                    new.contact,
                    new.chat_id,
                    new.action.map(|a| a.to_string()),
                    serde_json::to_string(new.quotes).unwrap_or_else(|_| "[]".into()),
                    now
                ],
            )
            .unwrap_or(0);
        (n > 0).then_some(id)
    }

    /// Marks a key as looked at, with nothing got ready (a call with no
    /// follow-up worth sending), so it is not looked at again.
    pub fn mark_ready_skipped(&self, kind: &str, ref_key: &str, now: i64) {
        let conn = self.conn.lock().unwrap();
        let _ = conn.execute(
            "INSERT OR IGNORE INTO ready_items (id, kind, ref_key, title, why, source, state, created_at, updated_at)
             VALUES (?1, ?2, ?3, '', '', '', 'skipped', ?4, ?4)",
            params![uuid::Uuid::new_v4().to_string(), kind, ref_key, now],
        );
    }

    /// What is waiting for the reader now, newest first: not done, not
    /// dismissed, and not put off until later.
    pub fn ready_waiting(&self, now: i64) -> Vec<ReadyItem> {
        let conn = self.conn.lock().unwrap();
        let Ok(mut st) = conn.prepare(&format!(
            "SELECT {COLS} FROM ready_items WHERE state = 'ready' AND (later_until IS NULL OR later_until <= ?1) ORDER BY created_at DESC LIMIT 8"
        )) else {
            return Vec::new();
        };
        st.query_map(params![now], row_to_item).map(|rows| rows.filter_map(Result::ok).collect()).unwrap_or_default()
    }

    pub fn ready_item(&self, id: &str) -> Option<ReadyItem> {
        let conn = self.conn.lock().unwrap();
        conn.query_row(&format!("SELECT {COLS} FROM ready_items WHERE id = ?1"), params![id], row_to_item).optional().ok().flatten()
    }

    /// The row got ready for this thing (`followup:<meeting id>`...),
    /// whatever became of it.
    pub fn ready_by_key(&self, ref_key: &str) -> Option<ReadyItem> {
        let conn = self.conn.lock().unwrap();
        conn.query_row(&format!("SELECT {COLS} FROM ready_items WHERE ref_key = ?1"), params![ref_key], row_to_item).optional().ok().flatten()
    }

    /// What Jelly got ready about this person since `since`, newest first,
    /// in any state but skipped (`next_step.rs`: what is already drafted
    /// isn't offered again).
    pub fn ready_for_contact(&self, contact: &str, since: i64) -> Vec<ReadyItem> {
        let rows: Vec<ReadyItem> = {
            let conn = self.conn.lock().unwrap();
            let Ok(mut st) = conn.prepare(&format!(
                "SELECT {COLS} FROM ready_items WHERE state != 'skipped' AND contact IS NOT NULL AND created_at >= ?1 ORDER BY created_at DESC LIMIT 200"
            )) else {
                return Vec::new();
            };
            st.query_map(params![since], row_to_item).map(|rows| rows.filter_map(Result::ok).collect()).unwrap_or_default()
        };
        rows.into_iter().filter(|r| r.contact.as_deref().is_some_and(|c| crate::resolution::same_person(c, contact))).collect()
    }

    /// The ready thing a chat was opened for (its evidence card).
    pub fn ready_for_chat(&self, chat_id: &str) -> Option<ReadyItem> {
        let conn = self.conn.lock().unwrap();
        conn.query_row(&format!("SELECT {COLS} FROM ready_items WHERE chat_id = ?1 ORDER BY created_at DESC LIMIT 1"), params![chat_id], row_to_item)
            .optional()
            .ok()
            .flatten()
    }

    /// The saved draft cards of a chat, as JSON, for bringing them back
    /// after a restart.
    pub fn ready_actions_for_chat(&self, chat_id: &str) -> Vec<serde_json::Value> {
        let conn = self.conn.lock().unwrap();
        let Ok(mut st) = conn.prepare("SELECT action FROM ready_items WHERE chat_id = ?1 AND action IS NOT NULL ORDER BY created_at") else {
            return Vec::new();
        };
        st.query_map(params![chat_id], |r| r.get::<_, String>(0))
            .map(|rows| rows.filter_map(Result::ok).filter_map(|s| serde_json::from_str(&s).ok()).collect())
            .unwrap_or_default()
    }

    /// The draft card changed (edited, sent, saved, cancelled): kept in its
    /// row, and the row's state follows it.
    pub fn ready_mirror_action(&self, action_id: &str, action: &serde_json::Value, state: Option<&str>, now: i64) -> bool {
        let conn = self.conn.lock().unwrap();
        let n = conn
            .execute(
                "UPDATE ready_items SET action = ?1, state = COALESCE(?2, state), updated_at = ?3
                 WHERE json_extract(action, '$.id') = ?4",
                params![action.to_string(), state, now, action_id],
            )
            .unwrap_or(0);
        n > 0
    }

    /// The id of the draft card a ready thing carries.
    pub fn ready_action_id(&self, id: &str) -> Option<String> {
        let conn = self.conn.lock().unwrap();
        conn.query_row("SELECT json_extract(action, '$.id') FROM ready_items WHERE id = ?1", params![id], |r| r.get(0)).optional().ok().flatten().flatten()
    }

    /// Briefs ("brief:<task id>") waiting for a meeting that is gone: a
    /// Google Calendar event deleted or moved out of reach, or a meeting
    /// loop no longer open. Marked done, not dismissed (dismissals teach
    /// Jelly what the reader does not want). Returns how many.
    pub fn retire_briefs_for_gone_meetings(&self, now: i64) -> usize {
        let keys: Vec<(String, String)> = {
            let conn = self.conn.lock().unwrap();
            conn.prepare("SELECT id, ref_key FROM ready_items WHERE state = 'ready' AND ref_key LIKE 'brief:%'")
                .and_then(|mut st| st.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).map(|rows| rows.flatten().collect()))
                .unwrap_or_default()
        };
        let mut n = 0;
        for (id, key) in keys {
            let task_id = key.trim_start_matches("brief:");
            let gone = if task_id.starts_with("gcal:") {
                self.gcal_task(task_id).is_none()
            } else {
                self.get_task(task_id).is_none_or(|t| t.status != "open")
            };
            if gone && self.set_ready_state(&id, "done", now) {
                n += 1;
            }
        }
        n
    }

    pub fn set_ready_state(&self, id: &str, state: &str, now: i64) -> bool {
        let conn = self.conn.lock().unwrap();
        conn.execute("UPDATE ready_items SET state = ?1, updated_at = ?2 WHERE id = ?3", params![state, now, id]).unwrap_or(0) > 0
    }

    /// "Later": back in an hour.
    pub fn set_ready_later(&self, id: &str, until: i64, now: i64) -> bool {
        let conn = self.conn.lock().unwrap();
        conn.execute("UPDATE ready_items SET later_until = ?1, updated_at = ?2 WHERE id = ?3 AND state = 'ready'", params![until, now, id]).unwrap_or(0) > 0
    }

    /// Put-off things whose hour is up, to show again: their "later" is
    /// cleared so each comes back once.
    pub fn ready_due_again(&self, now: i64) -> Vec<ReadyItem> {
        let conn = self.conn.lock().unwrap();
        let items: Vec<ReadyItem> = conn
            .prepare(&format!("SELECT {COLS} FROM ready_items WHERE state = 'ready' AND later_until IS NOT NULL AND later_until <= ?1"))
            .and_then(|mut st| st.query_map(params![now], row_to_item).map(|rows| rows.filter_map(Result::ok).collect()))
            .unwrap_or_default();
        for i in &items {
            let _ = conn.execute("UPDATE ready_items SET later_until = NULL WHERE id = ?1", params![i.id]);
        }
        items
    }

    /// A brief is done once its chat has been opened.
    pub fn ready_seen_chat(&self, chat_id: &str, now: i64) -> bool {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "UPDATE ready_items SET state = 'done', updated_at = ?1 WHERE chat_id = ?2 AND kind = 'brief' AND state = 'ready'",
            params![now, chat_id],
        )
        .unwrap_or(0)
            > 0
    }

    /// How often the reader said "Not needed" to this kind of thing for
    /// this person lately: twice, and Jelly stops getting it ready.
    pub fn ready_dismissals(&self, kind: &str, contact: &str, since: i64) -> i64 {
        let conn = self.conn.lock().unwrap();
        conn.query_row(
            "SELECT COUNT(*) FROM ready_items WHERE kind = ?1 AND lower(contact) = lower(?2) AND state = 'dismissed' AND updated_at >= ?3",
            params![kind, contact, since],
            |r| r.get(0),
        )
        .unwrap_or(0)
    }

    /// Promises from calls whose person is written in another alphabet
    /// than the call's own title ("सिंधु बिस्वाल" on "Google Meet with
    /// Sinead Bhatt", 2026-10-20): the title's spelling, put on the loop.
    /// Returns (old, new) for each name changed.
    pub fn repair_call_contact_scripts(&self, now: i64) -> Vec<(String, String)> {
        let latin = |s: &str| s.chars().filter(|c| c.is_alphabetic()).all(|c| c.is_ascii_alphabetic() || ('\u{00C0}'..='\u{024F}').contains(&c));
        let own = self.get_string_setting("user_name", "").split_whitespace().next().unwrap_or("").to_lowercase();
        let conn = self.conn.lock().unwrap();
        let rows: Vec<(String, String, Option<String>, i64)> = conn
            .prepare("SELECT id, contact, source_window_title, created_at FROM tasks WHERE origin = 'call' AND contact IS NOT NULL AND contact != ''")
            .and_then(|mut st| st.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))).map(|it| it.filter_map(Result::ok).collect()))
            .unwrap_or_default();
        let mut changed: Vec<(String, String)> = Vec::new();
        for (id, contact, title, created_at) in rows {
            if latin(&contact) {
                continue;
            }
            // The call's title ("Google Meet with Sinead Bhatt"), else the
            // one other person the call's window listed. The call is the one
            // whose promises were read when this loop was made.
            let from_title = title
                .as_deref()
                .filter(|t| t.contains(" with "))
                .and_then(|t| t.rsplit(" with ").next())
                .map(|n| n.split(" · ").next().unwrap_or(n).trim().to_string())
                .filter(|n| !n.is_empty() && latin(n) && !n.contains(','));
            let name = from_title.or_else(|| {
                let (people, started): (String, i64) = conn
                    .query_row(
                        "SELECT COALESCE(participants, ''), started_at FROM meeting_notes WHERE commitments_scanned_at IS NOT NULL
                         ORDER BY abs(commitments_scanned_at - ?1) LIMIT 1",
                        params![created_at],
                        |r| Ok((r.get(0)?, r.get(1)?)),
                    )
                    .unwrap_or_default();
                let not_me = |p: &str| {
                    let l = p.trim().to_lowercase();
                    !l.is_empty() && l != "you" && !l.ends_with("(you)") && (own.is_empty() || l.split_whitespace().next() != Some(own.as_str()))
                };
                let others: Vec<String> = people.lines().map(str::trim).filter(|p| not_me(p)).map(str::to_string).collect();
                // Only when the reader's own name is known: else the reader,
                // alone in the window, would be taken for the other person.
                if !own.is_empty() && others.len() == 1 && latin(&others[0]) {
                    return Some(others[0].clone());
                }
                if started == 0 {
                    return None;
                }
                // The booked meeting at the same time (a Calendly booking, a
                // mail invite: "Call with Sinead Bhatt"), within 45 minutes.
                let booked: Vec<String> = conn
                    .prepare("SELECT contact FROM tasks WHERE kind = 'meeting' AND contact IS NOT NULL AND deadline_ts BETWEEN ?1 AND ?2")
                    .and_then(|mut st| st.query_map(params![started - 45 * 60_000, started + 45 * 60_000], |r| r.get::<_, String>(0)).map(|it| it.filter_map(Result::ok).collect()))
                    .unwrap_or_default();
                let mut booked: Vec<String> = booked.into_iter().filter(|c| latin(c) && not_me(c) && !c.contains(',')).collect();
                booked.dedup();
                if booked.len() == 1 {
                    return booked.pop();
                }
                // Or the calendar event then, with one other attendee.
                let attendees: Vec<String> = conn
                    .prepare("SELECT attendees FROM google_calendar_events WHERE all_day = 0 AND start_ms BETWEEN ?1 AND ?2")
                    .and_then(|mut st| st.query_map(params![started - 45 * 60_000, started + 45 * 60_000], |r| r.get::<_, String>(0)).map(|it| it.filter_map(Result::ok).collect()))
                    .unwrap_or_default();
                let names: Vec<String> = attendees
                    .iter()
                    .flat_map(|a| a.lines())
                    .map(|l| l.split('<').next().unwrap_or("").trim().to_string())
                    .filter(|n| not_me(n) && latin(n) && !n.contains('@'))
                    .collect();
                (names.len() == 1).then(|| names[0].clone())
            });
            let Some(name) = name else {
                println!("[initiative] no other spelling known for {contact} (loop {id})");
                continue;
            };
            let _ = conn.execute("UPDATE tasks SET contact = ?1, updated_at = ?2 WHERE id = ?3", params![name, now, id]);
            if !changed.iter().any(|(o, _)| o == &contact) {
                changed.push((contact, name));
            }
        }
        changed
    }

    /// Nudges made before Jelly looked at where the two people talk
    /// (2026-10-20), still waiting: taken off the list so they are decided
    /// again. Their chats, for deleting. Not counted as the reader's
    /// "Not needed". Once.
    pub fn redo_nudges_before_channels_once(&self, now: i64) -> Vec<(String, Option<String>)> {
        const KEY: &str = "nudges_redone_with_channels";
        if self.get_int_setting(KEY, 0) != 0 {
            return Vec::new();
        }
        self.set_int_setting(KEY, 1);
        let conn = self.conn.lock().unwrap();
        let rows: Vec<(String, Option<String>, Option<String>)> = conn
            .prepare("SELECT chat_id, json_extract(action, '$.id'), id FROM ready_items WHERE kind = 'nudge' AND state = 'ready'")
            .and_then(|mut st| st.query_map([], |r| Ok((r.get::<_, Option<String>>(0)?.unwrap_or_default(), r.get(1)?, r.get(2)?))).map(|it| it.filter_map(Result::ok).collect()))
            .unwrap_or_default();
        let _ = conn.execute(
            "UPDATE ready_items SET state = 'replaced', ref_key = ref_key || ':before-channels', updated_at = ?1 WHERE kind = 'nudge' AND state = 'ready'",
            params![now],
        );
        rows.into_iter().map(|(chat, action, _)| (chat, action)).collect()
    }

    /// A person's name changed on their loops: on what Jelly got ready for
    /// them too, and on those chats' titles.
    pub fn ready_rename_contact(&self, old: &str, new: &str, now: i64) -> Vec<String> {
        let first = |n: &str| n.split_whitespace().next().unwrap_or(n).to_string();
        let conn = self.conn.lock().unwrap();
        let chats: Vec<String> = conn
            .prepare("SELECT chat_id FROM ready_items WHERE contact = ?1 AND chat_id IS NOT NULL")
            .and_then(|mut st| st.query_map(params![old], |r| r.get::<_, String>(0)).map(|it| it.filter_map(Result::ok).collect()))
            .unwrap_or_default();
        let _ = conn.execute(
            "UPDATE ready_items SET title = replace(title, ?1, ?2), why = replace(replace(why, ?1, ?2), ?3, ?4), contact = ?2, updated_at = ?5 WHERE contact = ?1",
            params![old, new, first(old), first(new), now],
        );
        for chat in &chats {
            let _ = conn.execute("UPDATE sessions SET title = replace(replace(title, ?1, ?2), ?3, ?4) WHERE id = ?5", params![old, new, first(old), first(new), chat]);
            let _ = conn.execute(
                "UPDATE session_turns SET text = replace(replace(text, ?1, ?2), ?3, ?4) WHERE session_id = ?5 AND speaker = 'jelly'",
                params![old, new, first(old), first(new), chat],
            );
        }
        chats
    }

    /// Ready drafts still waiting with no address, for one person: (row id, card).
    pub fn ready_without_address(&self, contact: &str) -> Vec<(String, serde_json::Value)> {
        let conn = self.conn.lock().unwrap();
        conn.prepare(
            "SELECT id, action FROM ready_items WHERE contact = ?1 AND state = 'ready' AND json_extract(action, '$.kind') = 'email'
               AND json_array_length(json_extract(action, '$.payload.to')) = 0",
        )
        .and_then(|mut st| {
            st.query_map(params![contact], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
                .map(|it| it.filter_map(Result::ok).filter_map(|(id, a)| serde_json::from_str(&a).ok().map(|v| (id, v))).collect())
        })
        .unwrap_or_default()
    }

    /// Where a loop came from: the capture's id, words, page and app.
    pub fn task_source_event(&self, task_id: &str) -> Option<(i64, String, Option<String>, String)> {
        let conn = self.conn.lock().unwrap();
        conn.query_row(
            "SELECT e.id, e.content, e.page_url, e.app_name FROM tasks t JOIN events e ON e.id = t.source_event_id WHERE t.id = ?1",
            params![task_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .optional()
        .ok()
        .flatten()
    }

    /// The Gmail message and thread a synced mail came from.
    pub fn gmail_ids_for_event(&self, event_id: i64) -> Option<(String, String)> {
        let conn = self.conn.lock().unwrap();
        conn.query_row(
            "SELECT message_id, thread_id FROM google_gmail_seen WHERE event_id = ?1 ORDER BY ts DESC LIMIT 1",
            params![event_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()
        .ok()
        .flatten()
    }

    /// Where a loop came from: "call" for a promise made on a call.
    pub fn task_origin(&self, task_id: &str) -> Option<String> {
        let conn = self.conn.lock().unwrap();
        conn.query_row("SELECT origin FROM tasks WHERE id = ?1", params![task_id], |r| r.get(0)).optional().ok().flatten().flatten()
    }

    /// Meetings that went on the list recently (an invite read from mail,
    /// a Calendly booking), still ahead: the ones to check for a clash.
    pub fn new_upcoming_meetings(&self, created_since: i64, now: i64) -> Vec<(String, String, Option<String>, i64, i64, String)> {
        let conn = self.conn.lock().unwrap();
        conn.prepare(
            "SELECT id, description, contact, deadline_ts, created_at, source_app_name FROM tasks
             WHERE kind = 'meeting' AND status = 'open' AND deadline_ts > ?2 AND created_at >= ?1",
        )
        .and_then(|mut st| {
            st.query_map(params![created_since, now], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?)))
                .map(|rows| rows.filter_map(Result::ok).collect())
        })
        .unwrap_or_default()
    }

    /// Other meetings on the list overlapping [start, end): (id, description, contact, start).
    pub fn meetings_overlapping(&self, start: i64, end: i64, except: &str) -> Vec<(String, String, Option<String>, i64)> {
        let conn = self.conn.lock().unwrap();
        conn.prepare(
            "SELECT id, description, contact, deadline_ts FROM tasks
             WHERE kind = 'meeting' AND status = 'open' AND id != ?3 AND deadline_ts < ?2 AND deadline_ts + 30 * 60000 > ?1",
        )
        .and_then(|mut st| {
            st.query_map(params![start, end, except], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
                .map(|rows| rows.filter_map(Result::ok).collect())
        })
        .unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {

    #[test]
    fn a_meeting_read_off_the_calendar_page_closes_when_google_no_longer_has_it() {
        let storage = Storage::in_memory_for_tests();
        let now = crate::jobs::now_ms() as i64;
        let at = now + 86_400_000;
        let task = |who: &str| {
            let t = storage.insert_task(&format!("Call with {who}"), None, None, "Google Chrome", Some("Google Calendar"), "11:00 AM", Some(at), Some("11:00 AM"), "high", None);
            storage.set_task_site(&t.id, "Google Calendar");
            storage.set_task_contact_and_kind(&t.id, who, "meeting");
            t.id
        };
        let (gone, kept) = (task("Iptisha"), task("Pranav"));
        storage.upsert_gcal_event(&crate::storage::GcalEvent {
            id: "p1".into(),
            calendar_id: "primary".into(),
            title: "Meeting with Pranav Chang".into(),
            description: String::new(),
            location: String::new(),
            start_ms: at,
            end_ms: at + 1_800_000,
            all_day: false,
            attendees: String::new(),
            organizer: String::new(),
            meet_link: None,
            html_link: None,
            my_response: None,
        });
        // The calendar read that covers them started two minutes later.
        let found = storage.meetings_to_check_against_calendar(now + 120_000, now + 120 * 86_400_000);
        assert_eq!(found.iter().map(|(t, _)| t.id.clone()).collect::<Vec<_>>(), vec![gone.clone()], "Pranav's matches by name: never in doubt");
        assert!(!found[0].1.is_empty(), "an event near the time goes to the model, not straight to closing");
        assert_eq!(storage.close_cancelled_meetings(&[gone.clone()]), vec![gone.clone()]);
        assert_eq!(storage.get_task(&gone).unwrap().status, "dismissed");
        assert_eq!(storage.get_task(&kept).unwrap().status, "open");
        // A meeting seen after the read began is left for the next read.
        let fresh = task("Yash");
        assert!(storage.meetings_to_check_against_calendar(now + 1_000, now + 120 * 86_400_000).is_empty(), "{fresh} was seen too recently");
    }

    #[test]
    fn a_brief_leaves_when_its_meeting_is_deleted_from_the_calendar() {
        let storage = Storage::in_memory_for_tests();
        let event = crate::storage::GcalEvent {
            id: "ev1".into(),
            calendar_id: "primary".into(),
            title: "Call with Iptisha".into(),
            description: String::new(),
            location: String::new(),
            start_ms: 2_000_000,
            end_ms: 3_000_000,
            all_day: false,
            attendees: "Iptisha <[email]> (needsAction)".into(),
            organizer: String::new(),
            meet_link: None,
            html_link: None,
            my_response: None,
        };
        storage.upsert_gcal_event(&event);
        storage.insert_ready(&item("brief", "brief:gcal:ev1", None, None, None), 1).unwrap();
        assert_eq!(storage.retire_briefs_for_gone_meetings(2), 0, "still on the calendar");
        assert_eq!(storage.ready_waiting(2).len(), 1);
        storage.prune_gcal_window("primary", 0, 10_000_000, &[]);
        assert_eq!(storage.retire_briefs_for_gone_meetings(3), 1, "deleted in Google Calendar");
        assert!(storage.ready_waiting(3).is_empty());
    }

    use super::*;

    fn item<'a>(kind: &'a str, key: &'a str, contact: Option<&'a str>, chat: Option<&'a str>, action: Option<&'a serde_json::Value>) -> NewReady<'a> {
        NewReady { kind, ref_key: key, title: "Follow-up to Sidney", why: "You said you'd send it", source: "gmail", contact, chat_id: chat, action, quotes: &[] }
    }

    #[test]
    fn a_ready_thing_is_kept_once_and_follows_its_card() {
        let s = Storage::in_memory_for_tests();
        let card = serde_json::json!({ "id": "a1", "kind": "email", "state": "proposed", "payload": { "to": ["s@x.com"] } });
        let id = s.insert_ready(&item("followup", "followup:m1", Some("Sidney"), Some("chat1"), Some(&card)), 1_000).unwrap();
        assert!(s.insert_ready(&item("followup", "followup:m1", None, None, None), 2_000).is_none(), "one per call");
        assert!(s.ready_exists("followup:m1"));
        assert_eq!(s.ready_waiting(3_000).len(), 1);
        assert_eq!(s.ready_actions_for_chat("chat1")[0]["id"], "a1");
        // Put off for an hour: gone from the list, back when the hour is up.
        assert!(s.set_ready_later(&id, 10_000, 3_000));
        assert!(s.ready_waiting(5_000).is_empty());
        assert_eq!(s.ready_due_again(10_001).len(), 1);
        assert_eq!(s.ready_waiting(10_002).len(), 1);
        // Sent from the panel: the row is done.
        let sent = serde_json::json!({ "id": "a1", "kind": "email", "state": "done" });
        assert!(s.ready_mirror_action("a1", &sent, Some("done"), 11_000));
        assert!(s.ready_waiting(12_000).is_empty());
        assert_eq!(s.ready_actions_for_chat("chat1")[0]["state"], "done");
    }

    #[test]
    fn two_not_neededs_for_a_person_stop_that_kind() {
        let s = Storage::in_memory_for_tests();
        for k in ["nudge:t1", "nudge:t2"] {
            let id = s.insert_ready(&item("nudge", k, Some("Harsh"), None, None), 1_000).unwrap();
            s.set_ready_state(&id, "dismissed", 2_000);
        }
        assert_eq!(s.ready_dismissals("nudge", "harsh", 0), 2);
        assert_eq!(s.ready_dismissals("followup", "Harsh", 0), 0);
        s.mark_ready_skipped("followup", "followup:m9", 3_000);
        assert!(s.ready_exists("followup:m9"));
        assert!(s.ready_waiting(4_000).len() == 0, "a skipped key is never shown");
    }

    #[test]
    fn a_name_in_devanagari_takes_the_calls_spelling() {
        let s = Storage::in_memory_for_tests();
        let t = s.insert_task_at("Sinead to try the app", None, None, "Google Meet", Some("Google Meet with Sinead Bhatt"), "x", None, None, "high", None, None, None);
        s.set_task_origin(&t.id, "call");
        s.set_task_contact_and_kind(&t.id, "सिंधु बिस्वाल", "followup");
        let card = serde_json::json!({ "id": "a7", "kind": "email", "state": "proposed", "payload": { "to": [], "subject": "App feedback" } });
        s.insert_ready(&NewReady { kind: "nudge", ref_key: "nudge:t", title: "A nudge to सिंधु बिस्वाल", why: "सिंधु said it", source: "gmail", contact: Some("सिंधु बिस्वाल"), chat_id: Some("c1"), action: Some(&card), quotes: &[] }, 1);
        assert_eq!(s.repair_call_contact_scripts(2), vec![("सिंधु बिस्वाल".to_string(), "Sinead Bhatt".to_string())]);
        assert_eq!(s.get_task(&t.id).unwrap().contact.as_deref(), Some("Sinead Bhatt"));
        s.ready_rename_contact("सिंधु बिस्वाल", "Sinead Bhatt", 3);
        let item = s.ready_waiting(4).pop().unwrap();
        assert_eq!(item.title, "A nudge to Sinead Bhatt");
        assert_eq!(item.why, "Sinead said it");
        assert_eq!(s.ready_without_address("Sinead Bhatt").len(), 1, "still no address to send to");
        assert!(s.repair_call_contact_scripts(5).is_empty(), "nothing left to change");
    }

    #[test]
    fn with_no_title_the_booked_meeting_names_them() {
        let s = Storage::in_memory_for_tests();
        s.set_string_setting("user_name", "Nishant Chinchole");
        let start = 1_000_000_000i64;
        {
            let conn = s.conn_for_tests();
            conn.execute(
                "INSERT INTO meeting_notes (id, service, title, started_at, ended_at, transcript, participants, commitments_scanned_at) VALUES ('m1', 'Google Meet', 'Google Meet', ?1, ?2, '', 'Nishant', ?3)",
                params![start, start + 1_800_000, start + 2_000_000],
            )
            .unwrap();
        }
        let booked = s.insert_task_at("Call with Sinead Bhatt", None, None, "Calendly", None, "x", Some(start + 60_000), None, "high", None, None, None);
        s.set_task_contact_and_kind(&booked.id, "Sinead Bhatt", "meeting");
        let t = s.insert_task_at("Sinead to try the app", None, None, "Google Meet", Some("Google Meet"), "x", None, None, "high", None, None, None);
        s.set_task_origin(&t.id, "call");
        s.set_task_contact_and_kind(&t.id, "सिंधु बिस्वाल", "followup");
        s.conn_for_tests().execute("UPDATE tasks SET created_at = ?1 WHERE id = ?2", params![start + 2_000_000, t.id]).unwrap();
        assert_eq!(s.repair_call_contact_scripts(start + 3_000_000), vec![("सिंधु बिस्वाल".to_string(), "Sinead Bhatt".to_string())]);
    }

    #[test]
    fn a_brief_is_done_once_its_chat_is_opened() {
        let s = Storage::in_memory_for_tests();
        s.insert_ready(&NewReady { kind: "brief", ref_key: "brief:t1", title: "Brief", why: "w", source: "meet", contact: None, chat_id: Some("c9"), action: None, quotes: &[] }, 1_000);
        assert!(s.ready_seen_chat("c9", 2_000));
        assert!(s.ready_waiting(3_000).is_empty());
    }
}
