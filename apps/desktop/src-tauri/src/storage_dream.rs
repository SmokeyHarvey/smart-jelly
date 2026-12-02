//! What Dream picked up, kept for good. The pass's own report keeps only the latest view and the
//! last 30 passes; the Dream page shows, for each loop a pass took on or
//! left, who had it, what it read, its steps, where it stands and what it
//! made. One row per loop per pass (`dream_pickups`), plus one row per pass
//! (`dream_runs`). `dream_work.rs` writes and reads them.

use super::Storage;
use rusqlite::{params, Connection, OptionalExtension};

pub(super) fn create_tables(conn: &Connection) {
    let _ = conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS dream_pickups (
             id           TEXT PRIMARY KEY,
             run_id       TEXT,
             task_id      TEXT NOT NULL,
             title        TEXT NOT NULL,
             seen_at      INTEGER NOT NULL,
             picked_at    INTEGER,
             agent_id     TEXT,
             agent_name   TEXT,
             agent_kind   TEXT,
             kind         TEXT,
             job_id       TEXT,
             status       TEXT NOT NULL,
             reason       TEXT,
             question     TEXT,
             result_text  TEXT,
             result_at    INTEGER,
             done_at      INTEGER,
             context      TEXT NOT NULL DEFAULT '[]',
             skill        TEXT,
             steps        TEXT NOT NULL DEFAULT '[]',
             step_n       INTEGER,
             step_total   INTEGER,
             chat_id      TEXT,
             updated_at   INTEGER NOT NULL
         );
         CREATE INDEX IF NOT EXISTS dream_pickups_task ON dream_pickups(task_id, seen_at DESC);
         CREATE INDEX IF NOT EXISTS dream_pickups_seen ON dream_pickups(seen_at DESC);
         CREATE INDEX IF NOT EXISTS dream_pickups_status ON dream_pickups(status);
         CREATE TABLE IF NOT EXISTS dream_runs (
             run_id          TEXT PRIMARY KEY,
             at              INTEGER NOT NULL,
             checked         INTEGER,
             picked          INTEGER,
             stopped_reason  TEXT
         );
         CREATE INDEX IF NOT EXISTS dream_runs_at ON dream_runs(at DESC);",
    );
}

/// One loop in one pass, as kept. `context`, `skill` and `steps` are JSON.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct PickupRow {
    pub id: String,
    pub run_id: Option<String>,
    pub task_id: String,
    pub title: String,
    /// When Dream looked at it: the order the page lists it in.
    pub seen_at: i64,
    pub picked_at: Option<i64>,
    pub agent_id: Option<String>,
    pub agent_name: Option<String>,
    /// "agent" | "app" | "jelly".
    pub agent_kind: Option<String>,
    /// Dream's kind of work: "code", "docs", "reply", ...
    pub kind: Option<String>,
    pub job_id: Option<String>,
    pub status: String,
    pub reason: Option<String>,
    pub question: Option<String>,
    pub result_text: Option<String>,
    pub result_at: Option<i64>,
    pub done_at: Option<i64>,
    pub context: String,
    pub skill: Option<String>,
    pub steps: String,
    pub step_n: Option<i64>,
    pub step_total: Option<i64>,
    pub chat_id: Option<String>,
    pub updated_at: i64,
}

/// One pass.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct DreamRunRow {
    pub run_id: String,
    pub at: i64,
    pub checked: Option<i64>,
    pub picked: Option<i64>,
    pub stopped_reason: Option<String>,
}

const COLS: &str = "id, run_id, task_id, title, seen_at, picked_at, agent_id, agent_name, agent_kind, kind, job_id, status, reason, question, result_text, result_at, done_at, context, skill, steps, step_n, step_total, chat_id, updated_at";

fn row_of(r: &rusqlite::Row) -> rusqlite::Result<PickupRow> {
    Ok(PickupRow {
        id: r.get(0)?,
        run_id: r.get(1)?,
        task_id: r.get(2)?,
        title: r.get(3)?,
        seen_at: r.get(4)?,
        picked_at: r.get(5)?,
        agent_id: r.get(6)?,
        agent_name: r.get(7)?,
        agent_kind: r.get(8)?,
        kind: r.get(9)?,
        job_id: r.get(10)?,
        status: r.get(11)?,
        reason: r.get(12)?,
        question: r.get(13)?,
        result_text: r.get(14)?,
        result_at: r.get(15)?,
        done_at: r.get(16)?,
        context: r.get(17)?,
        skill: r.get(18)?,
        steps: r.get(19)?,
        step_n: r.get(20)?,
        step_total: r.get(21)?,
        chat_id: r.get(22)?,
        updated_at: r.get(23)?,
    })
}

fn run_of(r: &rusqlite::Row) -> rusqlite::Result<DreamRunRow> {
    Ok(DreamRunRow { run_id: r.get(0)?, at: r.get(1)?, checked: r.get(2)?, picked: r.get(3)?, stopped_reason: r.get(4)? })
}

impl Storage {
    pub fn pickup_get(&self, id: &str) -> Option<PickupRow> {
        let conn = self.conn.lock().unwrap();
        conn.query_row(&format!("SELECT {COLS} FROM dream_pickups WHERE id = ?1"), [id], row_of).optional().ok().flatten()
    }

    /// Writes the whole row, new or not.
    pub fn pickup_put(&self, p: &PickupRow) {
        let conn = self.conn.lock().unwrap();
        let _ = conn.execute(
            &format!("INSERT OR REPLACE INTO dream_pickups ({COLS}) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21, ?22, ?23, ?24)"),
            params![
                p.id, p.run_id, p.task_id, p.title, p.seen_at, p.picked_at, p.agent_id, p.agent_name, p.agent_kind, p.kind, p.job_id, p.status, p.reason, p.question, p.result_text, p.result_at, p.done_at, p.context, p.skill, p.steps, p.step_n, p.step_total,
                p.chat_id, p.updated_at
            ],
        );
    }

    /// A row taken away: a look a newer one replaced, never a hand-over.
    pub fn pickup_delete(&self, id: &str) {
        let conn = self.conn.lock().unwrap();
        let _ = conn.execute("DELETE FROM dream_pickups WHERE id = ?1", [id]);
    }

    /// Every row for one loop, newest first.
    pub fn pickups_for_task(&self, task_id: &str) -> Vec<PickupRow> {
        let conn = self.conn.lock().unwrap();
        let Ok(mut st) = conn.prepare(&format!("SELECT {COLS} FROM dream_pickups WHERE task_id = ?1 ORDER BY seen_at DESC, id DESC")) else { return Vec::new() };
        st.query_map([task_id], row_of).map(|rows| rows.flatten().collect()).unwrap_or_default()
    }

    /// Rows with one of these statuses, newest first.
    pub fn pickups_with_status(&self, statuses: &[&str]) -> Vec<PickupRow> {
        let conn = self.conn.lock().unwrap();
        let marks = vec!["?"; statuses.len()].join(", ");
        let Ok(mut st) = conn.prepare(&format!("SELECT {COLS} FROM dream_pickups WHERE status IN ({marks}) ORDER BY seen_at DESC, id DESC")) else { return Vec::new() };
        st.query_map(rusqlite::params_from_iter(statuses.iter()), row_of).map(|rows| rows.flatten().collect()).unwrap_or_default()
    }

    /// One pass's rows, newest first.
    pub fn pickups_in_run(&self, run_id: &str) -> Vec<PickupRow> {
        let conn = self.conn.lock().unwrap();
        let Ok(mut st) = conn.prepare(&format!("SELECT {COLS} FROM dream_pickups WHERE run_id = ?1 ORDER BY seen_at DESC, id DESC")) else { return Vec::new() };
        st.query_map([run_id], row_of).map(|rows| rows.flatten().collect()).unwrap_or_default()
    }

    /// One connected app's rows by the name it shows as, newest first, at
    /// most `limit`: its recent work on the Manage dialog.
    pub fn pickups_for_app(&self, name: &str, limit: usize) -> Vec<PickupRow> {
        let conn = self.conn.lock().unwrap();
        let Ok(mut st) = conn.prepare(&format!("SELECT {COLS} FROM dream_pickups WHERE agent_kind = 'app' AND agent_name = ?1 ORDER BY updated_at DESC, id DESC LIMIT ?2")) else { return Vec::new() };
        st.query_map(params![name, limit as i64], row_of).map(|rows| rows.flatten().collect()).unwrap_or_default()
    }

    /// Rows with one of these statuses seen before `before` (ms), newest
    /// first, at most `limit`.
    pub fn pickups_before(&self, statuses: &[&str], before: i64, limit: usize) -> Vec<PickupRow> {
        let conn = self.conn.lock().unwrap();
        let marks = vec!["?"; statuses.len()].join(", ");
        let Ok(mut st) = conn.prepare(&format!("SELECT {COLS} FROM dream_pickups WHERE status IN ({marks}) AND seen_at < ? ORDER BY seen_at DESC, id DESC LIMIT ?")) else { return Vec::new() };
        let mut args: Vec<rusqlite::types::Value> = statuses.iter().map(|s| rusqlite::types::Value::Text(s.to_string())).collect();
        args.push(rusqlite::types::Value::Integer(before));
        args.push(rusqlite::types::Value::Integer(limit as i64));
        st.query_map(rusqlite::params_from_iter(args), row_of).map(|rows| rows.flatten().collect()).unwrap_or_default()
    }

    pub fn dream_run_put(&self, r: &DreamRunRow) {
        let conn = self.conn.lock().unwrap();
        let _ = conn.execute(
            "INSERT INTO dream_runs (run_id, at, checked, picked, stopped_reason) VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(run_id) DO UPDATE SET at = ?2, checked = ?3, picked = ?4, stopped_reason = ?5",
            params![r.run_id, r.at, r.checked, r.picked, r.stopped_reason],
        );
    }

    pub fn dream_run_latest(&self) -> Option<DreamRunRow> {
        let conn = self.conn.lock().unwrap();
        conn.query_row("SELECT run_id, at, checked, picked, stopped_reason FROM dream_runs ORDER BY at DESC LIMIT 1", [], run_of).optional().ok().flatten()
    }

    pub fn dream_run_get(&self, run_id: &str) -> Option<DreamRunRow> {
        let conn = self.conn.lock().unwrap();
        conn.query_row("SELECT run_id, at, checked, picked, stopped_reason FROM dream_runs WHERE run_id = ?1", [run_id], run_of).optional().ok().flatten()
    }

    /// Where a loop came from, beyond what `Task` carries: the capture it
    /// was found in and the `origin` mark ("call", "date", ...).
    pub fn task_source_ids(&self, task_id: &str) -> (Option<i64>, Option<String>) {
        let conn = self.conn.lock().unwrap();
        conn.query_row("SELECT source_event_id, origin FROM tasks WHERE id = ?1", [task_id], |r| Ok((r.get(0)?, r.get(1)?))).optional().ok().flatten().unwrap_or((None, None))
    }

    /// The call a loop from a call came from: meeting loops are dated at
    /// the moment the call ended (`meeting_loops.rs`). (id, title, start).
    pub fn meeting_ended_near(&self, at: i64) -> Option<(String, String, i64)> {
        let conn = self.conn.lock().unwrap();
        conn.query_row(
            "SELECT id, COALESCE(NULLIF(trim(title), ''), service), started_at FROM meeting_notes
             WHERE dropped = 0 AND ended_at BETWEEN ?1 - 120000 AND ?1 + 120000 ORDER BY abs(ended_at - ?1) LIMIT 1",
            [at],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()
        .ok()
        .flatten()
    }
}
