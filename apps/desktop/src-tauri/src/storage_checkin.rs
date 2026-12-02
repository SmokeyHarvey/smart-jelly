//! What the check-in (`checkin.rs`) keeps: for each loop whose time has
//! passed, whether it is something that happens away from the Mac (a
//! coffee, a visit, a call), the words to nudge with, and where asking
//! about it has got to.

use super::Storage;
use rusqlite::{params, Connection, OptionalExtension};

pub(super) fn create_tables(conn: &Connection) {
    let _ = conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS checkins (
             task_id     TEXT PRIMARY KEY,
             is_event    INTEGER NOT NULL,
             nudge       TEXT NOT NULL DEFAULT '',
             back_nudge  TEXT NOT NULL DEFAULT '',
             question    TEXT NOT NULL DEFAULT '',
             -- The deadline it was judged for: a loop moved to a new time
             -- is asked about again after that one.
             deadline_ts INTEGER,
             -- waiting | checking | ready | asked | answered | settled
             state       TEXT NOT NULL DEFAULT 'waiting',
             evidence_at INTEGER,
             asked_at    INTEGER,
             ask_count   INTEGER NOT NULL DEFAULT 0,
             judged_at   INTEGER NOT NULL
         );
         CREATE INDEX IF NOT EXISTS idx_checkins_state ON checkins(state);",
    );
    // A loop with no date that belonged to one moment ("call Arnav when
    // you are downstairs"), judged by `checkin::MOMENT_SYSTEM`; its
    // `deadline_ts` is the moment, not the task's.
    super::add_column_if_missing(conn, "checkins", "moment INTEGER NOT NULL DEFAULT 0");
    // What an answer changed, so it can be undone (`CheckInUndo`, JSON).
    super::add_column_if_missing(conn, "checkins", "undo_json TEXT");
}

/// The columns a `CheckIn` is read from, in `checkin_from_row`'s order.
/// A moment loop has no date of its own: its time is the moment's.
const CHECKIN_COLS: &str = "c.task_id, t.description, c.question, c.nudge, COALESCE(t.deadline_ts, c.deadline_ts), t.source_app_name, t.contact, c.state, c.moment, COALESCE(t.source_line, t.source_snippet)";

fn checkin_from_row(r: &rusqlite::Row) -> rusqlite::Result<CheckIn> {
    Ok(CheckIn {
        task_id: r.get(0)?,
        description: r.get(1)?,
        question: r.get(2)?,
        nudge: r.get(3)?,
        when: r.get(4)?,
        app: r.get(5)?,
        contact: r.get(6)?,
        state: r.get(7)?,
        moment: r.get::<_, i64>(8)? == 1,
        quote: r.get::<_, Option<String>>(9)?.filter(|q| !q.trim().is_empty()),
    })
}

/// A loop as it was before an answer touched it.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct TaskBefore {
    pub id: String,
    pub status: String,
    pub deadline_label: Option<String>,
    pub deadline_ts: Option<i64>,
    pub completed_by: Option<String>,
    pub completion_evidence: Option<String>,
    pub completion_understanding: Option<String>,
    pub completed_at: Option<i64>,
}

/// What one answer changed: the loop and the others it closed as they
/// were, the loops it made and the note it wrote. An answer saves at
/// once, so it has to be undoable.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct CheckInUndo {
    pub at: i64,
    pub state: String,
    pub task: TaskBefore,
    pub done: Vec<TaskBefore>,
    pub created: Vec<String>,
    pub note: Option<String>,
}

/// A loop the inbox asks about.
#[derive(Debug, Clone, serde::Serialize)]
pub struct CheckIn {
    pub task_id: String,
    pub description: String,
    pub question: String,
    pub nudge: String,
    pub when: Option<i64>,
    pub app: String,
    pub contact: Option<String>,
    pub state: String,
    /// A loop with no date that belonged to one moment: whether it
    /// happened is asked, not how it went.
    pub moment: bool,
    /// The words the loop stands on.
    pub quote: Option<String>,
}

/// One row of `checkins`, as `checkin.rs` steps through it.
#[derive(Debug, Clone)]
pub struct CheckInRow {
    pub task_id: String,
    pub nudge: String,
    pub back_nudge: String,
    pub deadline_ts: i64,
    pub state: String,
    pub evidence_at: Option<i64>,
    pub asked_at: Option<i64>,
    pub ask_count: i64,
    pub task_open: bool,
    pub moment: bool,
}

impl Storage {
    /// Open loops whose time passed in the last three days and that have
    /// not been judged for that time yet: (id, description, contact, app,
    /// quote, deadline label, deadline).
    pub fn checkin_candidates(&self, now: i64) -> Vec<(String, String, Option<String>, String, String, Option<String>, i64)> {
        let conn = self.conn.lock().unwrap();
        conn.prepare(
            "SELECT t.id, t.description, t.contact, t.source_app_name, COALESCE(t.source_line, t.source_snippet), t.deadline_label, t.deadline_ts
             FROM tasks t LEFT JOIN checkins c ON c.task_id = t.id
             WHERE t.status = 'open' AND t.deadline_ts IS NOT NULL
               AND t.deadline_ts BETWEEN ?1 AND ?2
               AND (c.task_id IS NULL OR c.deadline_ts IS NOT t.deadline_ts)
             ORDER BY t.deadline_ts DESC LIMIT 20",
        )
        .and_then(|mut st| {
            st.query_map(params![now - 3 * 86_400_000, now - 10 * 60_000], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get::<_, String>(4)?, r.get(5)?, r.get(6)?))
            })
            .map(|it| it.filter_map(Result::ok).collect())
        })
        .unwrap_or_default()
    }

    /// The model's judgement for a loop at its current time. A new time
    /// starts the asking over.
    pub fn save_checkin_judgement(&self, task_id: &str, is_event: bool, nudge: &str, back: &str, question: &str, deadline_ts: i64, now: i64) {
        let conn = self.conn.lock().unwrap();
        let _ = conn.execute(
            "INSERT INTO checkins (task_id, is_event, nudge, back_nudge, question, deadline_ts, state, evidence_at, asked_at, ask_count, judged_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'waiting', NULL, NULL, 0, ?7)
             ON CONFLICT(task_id) DO UPDATE SET is_event = ?2, nudge = ?3, back_nudge = ?4, question = ?5, deadline_ts = ?6,
                 state = 'waiting', evidence_at = NULL, asked_at = NULL, ask_count = 0, judged_at = ?7, moment = 0, undo_json = NULL",
            params![task_id, is_event as i64, nudge, back, question, deadline_ts, now],
        );
    }

    /// Open loops with no date, said between four days and six hours ago,
    /// never judged: (id, description, contact, app, quote, said at). Any
    /// of them may have belonged to one moment that has passed ("call
    /// Arnav when you are downstairs"); the model says.
    /// Kinds as Open Loops lists them, minus replies; coding work is never
    /// a moment.
    pub fn checkin_moment_candidates(&self, now: i64) -> Vec<(String, String, Option<String>, String, String, i64)> {
        let conn = self.conn.lock().unwrap();
        conn.prepare(
            "SELECT t.id, t.description, t.contact, t.source_app_name, COALESCE(t.source_line, t.source_snippet), t.created_at
             FROM tasks t LEFT JOIN checkins c ON c.task_id = t.id
             WHERE t.status = 'open' AND t.deadline_ts IS NULL AND c.task_id IS NULL
               AND t.kind IN ('task', 'followup', 'meeting') AND COALESCE(t.is_dev, 0) = 0
               AND t.created_at BETWEEN ?1 AND ?2
             ORDER BY t.created_at DESC LIMIT 20",
        )
        .and_then(|mut st| {
            st.query_map(params![now - 4 * 86_400_000, now - 6 * 3_600_000], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get::<_, Option<String>>(4)?.unwrap_or_default(), r.get(5)?))
            })
            .map(|it| it.filter_map(Result::ok).collect())
        })
        .unwrap_or_default()
    }

    /// The model's reading of an undated loop: tied to a moment (then
    /// asked about like an event, at `moment_ts`) or not (recorded so it
    /// is judged once).
    pub fn save_moment_judgement(&self, task_id: &str, is_moment: bool, nudge: &str, back: &str, question: &str, moment_ts: Option<i64>, now: i64) {
        let conn = self.conn.lock().unwrap();
        let _ = conn.execute(
            "INSERT INTO checkins (task_id, is_event, nudge, back_nudge, question, deadline_ts, state, evidence_at, asked_at, ask_count, judged_at, moment, undo_json)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'waiting', NULL, NULL, 0, ?7, 1, NULL)
             ON CONFLICT(task_id) DO UPDATE SET is_event = ?2, nudge = ?3, back_nudge = ?4, question = ?5, deadline_ts = ?6,
                 state = 'waiting', evidence_at = NULL, asked_at = NULL, ask_count = 0, judged_at = ?7, moment = 1, undo_json = NULL",
            params![task_id, is_moment as i64, nudge, back, question, moment_ts, now],
        );
    }

    /// A moment loop's words, when it is one: (nudge, back, question). A
    /// moment loop moved to a real time is asked about again at that time
    /// in the same words, not judged afresh as an event.
    pub fn checkin_moment_words(&self, task_id: &str) -> Option<(String, String, String)> {
        let conn = self.conn.lock().unwrap();
        conn.query_row(
            "SELECT nudge, back_nudge, question FROM checkins WHERE task_id = ?1 AND moment = 1 AND is_event = 1",
            [task_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()
        .ok()
        .flatten()
    }

    /// Events still being worked through (not answered or settled).
    pub fn checkins_in_progress(&self) -> Vec<CheckInRow> {
        let conn = self.conn.lock().unwrap();
        conn.prepare(
            "SELECT c.task_id, c.nudge, c.back_nudge, c.deadline_ts, c.state, c.evidence_at, c.asked_at, c.ask_count, t.status = 'open', c.moment
             FROM checkins c JOIN tasks t ON t.id = c.task_id
             WHERE c.is_event = 1 AND c.state IN ('waiting', 'checking', 'ready', 'asked')
             ORDER BY c.deadline_ts",
        )
        .and_then(|mut st| {
            st.query_map([], |r| {
                Ok(CheckInRow {
                    task_id: r.get(0)?,
                    nudge: r.get(1)?,
                    back_nudge: r.get(2)?,
                    deadline_ts: r.get::<_, Option<i64>>(3)?.unwrap_or(0),
                    state: r.get(4)?,
                    evidence_at: r.get(5)?,
                    asked_at: r.get(6)?,
                    ask_count: r.get(7)?,
                    task_open: r.get(8)?,
                    moment: r.get::<_, i64>(9)? == 1,
                })
            })
            .map(|it| it.filter_map(Result::ok).collect())
        })
        .unwrap_or_default()
    }

    pub fn set_checkin_state(&self, task_id: &str, state: &str) {
        let conn = self.conn.lock().unwrap();
        let _ = conn.execute("UPDATE checkins SET state = ?2 WHERE task_id = ?1", params![task_id, state]);
    }

    pub fn mark_checkin_checking(&self, task_id: &str, now: i64) {
        let conn = self.conn.lock().unwrap();
        let _ = conn.execute("UPDATE checkins SET state = 'checking', evidence_at = ?2 WHERE task_id = ?1", params![task_id, now]);
    }

    pub fn mark_checkin_asked(&self, task_id: &str, now: i64) {
        let conn = self.conn.lock().unwrap();
        let _ = conn.execute(
            "UPDATE checkins SET state = 'asked', asked_at = ?2, ask_count = ask_count + 1 WHERE task_id = ?1",
            params![task_id, now],
        );
    }

    /// Put off from the card: the clock for asking again restarts, the
    /// count of asks does not move.
    pub fn checkin_put_off(&self, task_id: &str, now: i64) {
        let conn = self.conn.lock().unwrap();
        let _ = conn.execute(
            "UPDATE checkins SET state = 'asked', asked_at = ?2, ask_count = MAX(ask_count, 1) WHERE task_id = ?1",
            params![task_id, now],
        );
    }

    /// Whether a loop is a judged event whose time has passed: the plain
    /// overdue reminder stays quiet for it, the check-in asks instead.
    pub fn is_checkin_event(&self, task_id: &str) -> bool {
        let conn = self.conn.lock().unwrap();
        conn.query_row("SELECT is_event FROM checkins WHERE task_id = ?1", [task_id], |r| r.get::<_, i64>(0))
            .optional()
            .ok()
            .flatten()
            .is_some_and(|e| e == 1)
    }

    /// What the inbox shows at the top: events ready or asked about,
    /// still open.
    pub fn list_checkins(&self) -> Vec<CheckIn> {
        let conn = self.conn.lock().unwrap();
        conn.prepare(&format!(
            "SELECT {CHECKIN_COLS}
             FROM checkins c JOIN tasks t ON t.id = c.task_id
             WHERE c.is_event = 1 AND c.state IN ('ready', 'asked') AND t.status = 'open'
             ORDER BY COALESCE(t.deadline_ts, c.deadline_ts) DESC LIMIT 3"
        ))
        .and_then(|mut st| st.query_map([], checkin_from_row).map(|it| it.filter_map(Result::ok).collect()))
        .unwrap_or_default()
    }

    /// Open Loops' "Did these happen?": every check-in
    /// waiting on the reader, newest moment first. Ready or asked, and
    /// also those still waiting on proof whose time passed over an hour
    /// ago: on that page the reader came to answer, so nothing is held
    /// back for the right moment.
    pub fn list_checkins_open(&self, now: i64) -> Vec<CheckIn> {
        let conn = self.conn.lock().unwrap();
        conn.prepare(&format!(
            "SELECT {CHECKIN_COLS}
             FROM checkins c JOIN tasks t ON t.id = c.task_id
             WHERE c.is_event = 1 AND t.status = 'open'
               AND (c.state IN ('ready', 'asked')
                 OR (c.state IN ('waiting', 'checking') AND c.deadline_ts IS NOT NULL AND c.deadline_ts < ?1))
             ORDER BY COALESCE(t.deadline_ts, c.deadline_ts) DESC LIMIT 8"
        ))
        .and_then(|mut st| st.query_map([now - 3_600_000], checkin_from_row).map(|it| it.filter_map(Result::ok).collect()))
        .unwrap_or_default()
    }

    /// The evening sweep: events since `since` that are still open and
    /// unanswered, oldest first.
    pub fn sweep_checkins(&self, since: i64) -> Vec<CheckIn> {
        let conn = self.conn.lock().unwrap();
        conn.prepare(&format!(
            "SELECT {CHECKIN_COLS}
             FROM checkins c JOIN tasks t ON t.id = c.task_id
             WHERE c.is_event = 1 AND c.state IN ('ready', 'asked') AND t.status = 'open' AND COALESCE(t.deadline_ts, c.deadline_ts) >= ?1
             ORDER BY COALESCE(t.deadline_ts, c.deadline_ts) LIMIT 8"
        ))
        .and_then(|mut st| st.query_map([since], checkin_from_row).map(|it| it.filter_map(Result::ok).collect()))
        .unwrap_or_default()
    }

    /// The person a loop is with, when known.
    pub fn task_person_id(&self, task_id: &str) -> Option<String> {
        let conn = self.conn.lock().unwrap();
        conn.query_row("SELECT person_id FROM tasks WHERE id = ?1", [task_id], |r| r.get::<_, Option<String>>(0))
            .optional()
            .ok()
            .flatten()
            .flatten()
    }

    /// Other open loops with the same person: (id, description).
    pub fn open_loops_with_person_of(&self, task_id: &str) -> Vec<(String, String)> {
        let conn = self.conn.lock().unwrap();
        conn.prepare(
            "SELECT o.id, o.description FROM tasks o JOIN tasks t ON t.id = ?1
             WHERE o.id != t.id AND o.status = 'open'
               AND ((t.person_id IS NOT NULL AND o.person_id = t.person_id)
                 OR (t.contact IS NOT NULL AND lower(o.contact) = lower(t.contact)))
             ORDER BY o.created_at DESC LIMIT 8",
        )
        .and_then(|mut st| st.query_map([task_id], |r| Ok((r.get(0)?, r.get(1)?))).map(|it| it.filter_map(Result::ok).collect()))
        .unwrap_or_default()
    }

    /// Closes a loop on the reader's own word from a check-in. Not
    /// `mark_task_auto_completed`: its guard against one piece of evidence
    /// closing two loops refused the second "It happened" within half an
    /// hour, and the evening sweep taps several in a row (2026-11-02).
    pub fn complete_task_from_checkin(&self, id: &str, evidence: &str, understanding: Option<&str>) -> bool {
        let conn = self.conn.lock().unwrap();
        let now = crate::jobs::now_ms();
        let changed = conn
            .execute(
                "UPDATE tasks SET status = 'done', completed_by = 'auto', completion_evidence = ?2, completion_understanding = ?3, updated_at = ?4, completed_at = ?4
                 WHERE id = ?1 AND status IN ('open', 'snoozed')",
                params![id, evidence, understanding, now],
            )
            .unwrap_or(0);
        if changed > 0 {
            let (person, desc) = Self::task_event_fields_conn(&conn, id);
            Self::append_world_event_conn(&conn, "commitment_completed", id, person.as_deref(), desc.as_deref());
        }
        changed > 0
    }

    /// A loop's fields an answer can change, as they are now.
    pub fn task_before(&self, id: &str) -> Option<TaskBefore> {
        let conn = self.conn.lock().unwrap();
        conn.query_row(
            "SELECT id, status, deadline_label, deadline_ts, completed_by, completion_evidence, completion_understanding, completed_at FROM tasks WHERE id = ?1",
            [id],
            |r| {
                Ok(TaskBefore {
                    id: r.get(0)?,
                    status: r.get(1)?,
                    deadline_label: r.get(2)?,
                    deadline_ts: r.get(3)?,
                    completed_by: r.get(4)?,
                    completion_evidence: r.get(5)?,
                    completion_understanding: r.get(6)?,
                    completed_at: r.get(7)?,
                })
            },
        )
        .optional()
        .ok()
        .flatten()
    }

    /// The check-in's state now, when there is a row.
    pub fn checkin_state(&self, task_id: &str) -> Option<String> {
        let conn = self.conn.lock().unwrap();
        conn.query_row("SELECT state FROM checkins WHERE task_id = ?1", [task_id], |r| r.get(0)).optional().ok().flatten()
    }

    pub fn save_checkin_undo(&self, task_id: &str, undo: &CheckInUndo) {
        let conn = self.conn.lock().unwrap();
        let json = serde_json::to_string(undo).unwrap_or_default();
        let _ = conn.execute("UPDATE checkins SET undo_json = ?2 WHERE task_id = ?1", params![task_id, json]);
    }

    pub fn checkin_undo_of(&self, task_id: &str) -> Option<CheckInUndo> {
        let conn = self.conn.lock().unwrap();
        conn.query_row("SELECT undo_json FROM checkins WHERE task_id = ?1", [task_id], |r| r.get::<_, Option<String>>(0))
            .optional()
            .ok()
            .flatten()
            .flatten()
            .and_then(|j| serde_json::from_str(&j).ok())
    }

    /// Puts loops back as they were. One that goes back to open gets the
    /// same world event a reopen does, so the log reads true.
    pub fn restore_tasks(&self, before: &[TaskBefore]) {
        let conn = self.conn.lock().unwrap();
        let now = crate::jobs::now_ms();
        for b in before {
            let was: Option<String> = conn.query_row("SELECT status FROM tasks WHERE id = ?1", [&b.id], |r| r.get(0)).optional().ok().flatten();
            let Some(was) = was else { continue };
            let _ = conn.execute(
                "UPDATE tasks SET status = ?2, deadline_label = ?3, deadline_ts = ?4, completed_by = ?5, completion_evidence = ?6,
                        completion_understanding = ?7, completed_at = ?8, updated_at = ?9 WHERE id = ?1",
                params![b.id, b.status, b.deadline_label, b.deadline_ts, b.completed_by, b.completion_evidence, b.completion_understanding, b.completed_at, now],
            );
            if was != b.status && b.status == "open" {
                let (person, desc) = Self::task_event_fields_conn(&conn, &b.id);
                Self::append_world_event_conn(&conn, "commitment_reopened", &b.id, person.as_deref(), desc.as_deref());
            }
        }
    }

    /// Takes away a loop an answer made: as if it was never said. Deleted,
    /// not dismissed, so a dismissal is never learned from it; dismissed
    /// only if something already points at it and the row cannot go.
    pub fn remove_checkin_loop(&self, id: &str) {
        let conn = self.conn.lock().unwrap();
        let _ = conn.execute("DELETE FROM checkins WHERE task_id = ?1", [id]);
        if conn.execute("DELETE FROM tasks WHERE id = ?1", [id]).is_err() {
            let _ = conn.execute("UPDATE tasks SET status = 'dismissed', updated_at = ?2 WHERE id = ?1", params![id, crate::jobs::now_ms()]);
        }
    }

    /// Back to asked, so it can be answered again; the clock for asking
    /// again restarts, as when it is put off.
    pub fn reopen_checkin(&self, task_id: &str, now: i64) {
        let conn = self.conn.lock().unwrap();
        let _ = conn.execute(
            "UPDATE checkins SET state = 'asked', asked_at = ?2, ask_count = MAX(ask_count, 1), undo_json = NULL WHERE task_id = ?1",
            params![task_id, now],
        );
    }

    /// When a note was written, to tell one an answer wrote from an
    /// earlier one `insert_jelly_note` handed back as the same.
    pub fn jelly_note_created_at(&self, id: &str) -> Option<i64> {
        let conn = self.conn.lock().unwrap();
        conn.query_row("SELECT created_at FROM jelly_notes WHERE id = ?1", [id], |r| r.get(0)).optional().ok().flatten()
    }
}
