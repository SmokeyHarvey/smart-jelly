//! One account, every device: notes, chats, agent work and tasks are the
//! same on the Mac, Windows, or anywhere the person is signed in.
//!
//! What this computer changes in its notes, tasks and chats (typed and
//! voice, with their turns) goes to the account timeline on the server
//! (jellysync-proxy `account_sync.ts`) sealed with the account's data key,
//! and what other devices changed comes back and is applied here.
//!
//! - Capture: triggers on the four tables write "this changed" into an
//!   outbox, so no code that writes a note or a task has to remember to sync.
//!   While a change from another device is being applied the triggers are
//!   off (`sync_state.applying`), so nothing is sent back.
//! - Conflicts: an entry names the fields it changed; per field this
//!   computer keeps the sequence number it last took and takes a newer one
//!   only. Deletes win.
//! - Only a computer holding the account's key takes part: the server
//!   refuses entries sealed with any other key, and an entry this computer
//!   can't open stops the pull, said plainly, rather than being skipped.
//!   Agents' chats live on the server already and every computer reads them
//!   there (agents.rs); they are not copied here.
//!
//! Never holds the database lock across a network call.

use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicBool, Ordering};

use base64::engine::general_purpose::STANDARD as B64;
use base64::Engine;
use hkdf::Hkdf;
use rand::RngCore;
use rusqlite::types::ValueRef;
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Map, Value};
use sha2::Sha256;
use tauri::{AppHandle, Emitter, Manager};

use crate::storage::Storage;

/// A synced kind: the table it lives in, how a row is named on the
/// timeline, and the columns that only mean something on this computer.
struct Kind {
    kind: &'static str,
    table: &'static str,
    /// Columns never sent and never taken (local ids, local counters).
    local: &'static [&'static str],
}

const KINDS: [Kind; 4] = [
    Kind { kind: "note", table: "jelly_notes", local: &[] },
    Kind { kind: "task", table: "tasks", local: &["source_event_id", "last_reminded_at", "reminder_count"] },
    Kind { kind: "chat", table: "sessions", local: &["indexed_hash"] },
    Kind { kind: "turn", table: "session_turns", local: &["id", "person_id"] },
];

fn kind_of(k: &str) -> Option<&'static Kind> {
    KINDS.iter().find(|x| x.kind == k)
}

const CURSOR_KEY: &str = "sync_cursor";
const HEAD_KEY: &str = "sync_head";
const SEEDED_KEY: &str = "sync_seeded";
/// "ok", or why this computer isn't syncing, in plain words.
const STATE_KEY: &str = "sync_state_note";
const PUSH_BATCH: usize = 100;
/// What was already there when syncing starts goes up too, so another
/// device starts with it: every note, open tasks and anything touched in
/// the last 90 days, chats of the last 90 days.
const SEED_DAYS_MS: i64 = 90 * 86_400_000;

/// Tables, triggers and the "applying" switch. Safe to run every launch.
pub fn install(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS sync_outbox (
             n    INTEGER PRIMARY KEY AUTOINCREMENT,
             kind TEXT NOT NULL,
             ref  TEXT NOT NULL,
             op   TEXT NOT NULL,
             at   INTEGER NOT NULL
         );
         CREATE TABLE IF NOT EXISTS sync_shadow (
             kind    TEXT NOT NULL,
             ref     TEXT NOT NULL,
             vals    TEXT NOT NULL DEFAULT '{}',
             seqs    TEXT NOT NULL DEFAULT '{}',
             deleted INTEGER NOT NULL DEFAULT 0,
             PRIMARY KEY (kind, ref)
         );
         CREATE TABLE IF NOT EXISTS sync_state (k TEXT PRIMARY KEY, v INTEGER NOT NULL);
         INSERT OR IGNORE INTO sync_state (k, v) VALUES ('applying', 0);",
    )?;
    let now = "CAST(strftime('%s','now') AS INTEGER) * 1000";
    let off = "(SELECT v FROM sync_state WHERE k = 'applying') = 0";
    let chatty = |who: &str| format!("{who}.kind IN ('chat', 'voice')");
    let turn_chatty = |who: &str| format!("(SELECT kind FROM sessions WHERE id = {who}.session_id) IN ('chat', 'voice')");
    let mut sql = String::new();
    for (name, table, refx_new, refx_old, when_new, when_old) in [
        ("note", "jelly_notes", "NEW.id".to_string(), "OLD.id".to_string(), String::new(), String::new()),
        ("task", "tasks", "NEW.id".to_string(), "OLD.id".to_string(), String::new(), String::new()),
        ("chat", "sessions", "NEW.id".to_string(), "OLD.id".to_string(), format!(" AND {}", chatty("NEW")), format!(" AND {}", chatty("OLD"))),
        (
            "turn",
            "session_turns",
            "NEW.session_id || ':' || NEW.turn_index".to_string(),
            "OLD.session_id || ':' || OLD.turn_index".to_string(),
            format!(" AND {}", turn_chatty("NEW")),
            format!(" AND {}", turn_chatty("OLD")),
        ),
    ] {
        sql.push_str(&format!(
            "CREATE TRIGGER IF NOT EXISTS sync_{name}_ins AFTER INSERT ON {table} WHEN {off}{when_new} BEGIN INSERT INTO sync_outbox (kind, ref, op, at) VALUES ('{name}', {refx_new}, 'put', {now}); END;
             CREATE TRIGGER IF NOT EXISTS sync_{name}_upd AFTER UPDATE ON {table} WHEN {off}{when_new} BEGIN INSERT INTO sync_outbox (kind, ref, op, at) VALUES ('{name}', {refx_new}, 'put', {now}); END;
             CREATE TRIGGER IF NOT EXISTS sync_{name}_del AFTER DELETE ON {table} WHEN {off}{when_old} BEGIN INSERT INTO sync_outbox (kind, ref, op, at) VALUES ('{name}', {refx_old}, 'del', {now}); END;\n"
        ));
    }
    conn.execute_batch(&sql)
}

/// What was here before syncing began goes into the outbox once.
pub fn seed(conn: &Connection, now_ms: i64) -> rusqlite::Result<usize> {
    let since = now_ms - SEED_DAYS_MS;
    let mut n = 0;
    n += conn.execute("INSERT INTO sync_outbox (kind, ref, op, at) SELECT 'note', id, 'put', ?1 FROM jelly_notes", params![now_ms])?;
    n += conn.execute("INSERT INTO sync_outbox (kind, ref, op, at) SELECT 'task', id, 'put', ?1 FROM tasks WHERE status IN ('open', 'snoozed') OR updated_at >= ?2", params![now_ms, since])?;
    n += conn.execute("INSERT INTO sync_outbox (kind, ref, op, at) SELECT 'chat', id, 'put', ?1 FROM sessions WHERE kind IN ('chat', 'voice') AND started_at >= ?2", params![now_ms, since])?;
    n += conn.execute(
        "INSERT INTO sync_outbox (kind, ref, op, at)
         SELECT 'turn', t.session_id || ':' || t.turn_index, 'put', ?1 FROM session_turns t JOIN sessions s ON s.id = t.session_id
         WHERE s.kind IN ('chat', 'voice') AND s.started_at >= ?2 ORDER BY t.session_id, t.turn_index",
        params![now_ms, since],
    )?;
    Ok(n)
}

/// Data that came from the open build (carry_on.rs) syncs as if it were
/// new here: whatever it queued with no account is dropped, and every note
/// and every to-do with its state goes up, chats as `seed` sends them.
/// Owner, 2026-12-02: "same to-do with their state (most important)".
pub fn start_over(storage: &Storage, now_ms: i64) -> rusqlite::Result<usize> {
    let n = storage.with_conn(|c| -> rusqlite::Result<usize> {
        install(c)?;
        c.execute_batch("DELETE FROM sync_outbox; DELETE FROM sync_shadow; UPDATE sync_state SET v = 0 WHERE k = 'applying';")?;
        let mut n = seed(c, now_ms)?;
        n += c.execute(
            "INSERT INTO sync_outbox (kind, ref, op, at) SELECT 'task', id, 'put', ?1 FROM tasks
             WHERE id NOT IN (SELECT ref FROM sync_outbox WHERE kind = 'task')",
            params![now_ms],
        )?;
        Ok(n)
    })?;
    storage.set_string_setting(CURSOR_KEY, "0");
    storage.set_string_setting(HEAD_KEY, "0");
    storage.set_string_setting(STATE_KEY, "");
    storage.set_string_setting(SEEDED_KEY, "1");
    Ok(n)
}

// ---- rows as JSON ---------------------------------------------------------------------

fn columns(conn: &Connection, table: &str) -> Vec<String> {
    let Ok(mut st) = conn.prepare(&format!("PRAGMA table_info({table})")) else { return Vec::new() };
    st.query_map([], |r| r.get::<_, String>(1)).map(|it| it.filter_map(Result::ok).collect()).unwrap_or_default()
}

fn where_of(kind: &str, r: &str) -> Option<(String, Vec<Value>)> {
    if kind == "turn" {
        let (sid, idx) = r.rsplit_once(':')?;
        let idx: i64 = idx.parse().ok()?;
        Some(("session_id = ?1 AND turn_index = ?2".into(), vec![json!(sid), json!(idx)]))
    } else {
        Some(("id = ?1".into(), vec![json!(r)]))
    }
}

fn to_sql(v: &Value) -> rusqlite::types::Value {
    match v {
        Value::Null => rusqlite::types::Value::Null,
        Value::Bool(b) => rusqlite::types::Value::Integer(*b as i64),
        Value::Number(n) => n.as_i64().map(rusqlite::types::Value::Integer).unwrap_or_else(|| rusqlite::types::Value::Real(n.as_f64().unwrap_or(0.0))),
        Value::String(s) => rusqlite::types::Value::Text(s.clone()),
        other => rusqlite::types::Value::Text(other.to_string()),
    }
}

/// The row as it is now, without the columns that stay on this computer;
/// None when it is gone.
pub fn row_json(conn: &Connection, kind: &str, r: &str) -> Option<Map<String, Value>> {
    let k = kind_of(kind)?;
    let (cond, args) = where_of(kind, r)?;
    let mut st = conn.prepare(&format!("SELECT * FROM {} WHERE {cond} LIMIT 1", k.table)).ok()?;
    let names: Vec<String> = st.column_names().iter().map(|s| s.to_string()).collect();
    let args: Vec<rusqlite::types::Value> = args.iter().map(to_sql).collect();
    st.query_row(rusqlite::params_from_iter(args.iter()), |row| {
        let mut m = Map::new();
        for (i, name) in names.iter().enumerate() {
            if k.local.contains(&name.as_str()) {
                continue;
            }
            let v = match row.get_ref(i)? {
                ValueRef::Null => Value::Null,
                ValueRef::Integer(n) => json!(n),
                ValueRef::Real(f) => json!(f),
                ValueRef::Text(t) => json!(String::from_utf8_lossy(t)),
                ValueRef::Blob(_) => continue,
            };
            m.insert(name.clone(), v);
        }
        Ok(m)
    })
    .optional()
    .ok()
    .flatten()
}

#[derive(Default, Debug, Clone)]
pub struct Shadow {
    pub vals: Map<String, Value>,
    pub seqs: BTreeMap<String, i64>,
    pub deleted: bool,
    pub exists: bool,
}

pub fn shadow(conn: &Connection, kind: &str, r: &str) -> Shadow {
    conn.query_row("SELECT vals, seqs, deleted FROM sync_shadow WHERE kind = ?1 AND ref = ?2", params![kind, r], |row| {
        Ok(Shadow {
            vals: serde_json::from_str(&row.get::<_, String>(0)?).unwrap_or_default(),
            seqs: serde_json::from_str(&row.get::<_, String>(1)?).unwrap_or_default(),
            deleted: row.get::<_, i64>(2)? != 0,
            exists: true,
        })
    })
    .unwrap_or_default()
}

fn save_shadow(conn: &Connection, kind: &str, r: &str, s: &Shadow) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT INTO sync_shadow (kind, ref, vals, seqs, deleted) VALUES (?1, ?2, ?3, ?4, ?5)
         ON CONFLICT(kind, ref) DO UPDATE SET vals = excluded.vals, seqs = excluded.seqs, deleted = excluded.deleted",
        params![kind, r, Value::Object(s.vals.clone()).to_string(), serde_json::to_string(&s.seqs).unwrap_or_else(|_| "{}".into()), s.deleted as i64],
    )?;
    Ok(())
}

// ---- going up --------------------------------------------------------------------------

/// One change ready to send: the entry, and what to remember once it is kept.
#[derive(Debug, Clone)]
pub struct Outgoing {
    pub id: String,
    pub kind: String,
    pub r: String,
    pub op: &'static str,
    pub row: Option<Map<String, Value>>,
    pub changed: Vec<String>,
}

/// The next changes to send, newest state of each thing, and the outbox
/// position they cover. A thing that changed back to what was last sent
/// sends nothing.
pub fn collect(conn: &Connection, max: usize) -> (i64, Vec<Outgoing>) {
    let Ok(mut st) = conn.prepare("SELECT n, kind, ref, op FROM sync_outbox ORDER BY n LIMIT ?1") else { return (0, Vec::new()) };
    let rows: Vec<(i64, String, String, String)> = st
        .query_map(params![max as i64 * 4], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
        .map(|it| it.filter_map(Result::ok).collect())
        .unwrap_or_default();
    // In first-seen order, each thing once, at most `max` things; the
    // outbox is done only up to the last row of a thing taken, so a change
    // to a thing not taken this time is never cleared unsent.
    let mut order: Vec<(String, String)> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let mut upto = 0;
    for (n, kind, r, _) in &rows {
        let thing = (kind.clone(), r.clone());
        if !seen.contains(&thing) {
            if order.len() == max {
                break;
            }
            seen.insert(thing.clone());
            order.push(thing);
        }
        upto = *n;
    }
    let mut out = Vec::new();
    for (kind, r) in order {
        let sh = shadow(conn, &kind, &r);
        if sh.deleted {
            continue;
        }
        let id = format!("e{}", uuid::Uuid::new_v4().simple());
        match row_json(conn, &kind, &r) {
            None => {
                if sh.exists {
                    out.push(Outgoing { id, kind, r, op: "del", row: None, changed: Vec::new() });
                }
            }
            Some(row) => {
                let changed: Vec<String> = row.iter().filter(|(c, v)| sh.vals.get(*c) != Some(*v)).map(|(c, _)| c.clone()).collect();
                if changed.is_empty() && sh.exists {
                    continue;
                }
                out.push(Outgoing { id, kind, r, op: "put", row: Some(row), changed });
            }
        }
    }
    (upto, out)
}

/// The entries as the server takes them, sealed with the account key.
pub fn sealed(key: &[u8; 32], items: &[Outgoing]) -> Vec<Value> {
    items
        .iter()
        .map(|o| match &o.row {
            Some(row) => json!({ "id": o.id, "kind": o.kind, "ref": o.r, "op": o.op, "blob": crate::line::seal(key, &json!({ "row": row, "changed": o.changed })) }),
            None => json!({ "id": o.id, "kind": o.kind, "ref": o.r, "op": o.op }),
        })
        .collect()
}

/// After the server kept them: what was sent is what the other devices
/// have, at these sequence numbers; the outbox up to `upto` is done. One
/// the server said was deleted elsewhere is deleted here (deletes win).
pub fn record_sent(conn: &Connection, upto: i64, items: &[Outgoing], seqs: &HashMap<String, i64>, deleted_elsewhere: &[String]) -> rusqlite::Result<()> {
    for o in items {
        let Some(seq) = seqs.get(&o.id).copied() else { continue };
        let mut sh = shadow(conn, &o.kind, &o.r);
        if deleted_elsewhere.contains(&o.id) || o.op == "del" {
            if o.op == "put" {
                applying(conn, true)?;
                let r = delete_row(conn, &o.kind, &o.r);
                applying(conn, false)?;
                r?;
            }
            sh.deleted = true;
            sh.vals.clear();
            save_shadow(conn, &o.kind, &o.r, &sh)?;
            continue;
        }
        if let Some(row) = &o.row {
            for c in &o.changed {
                sh.seqs.insert(c.clone(), seq);
            }
            sh.vals = row.clone();
            save_shadow(conn, &o.kind, &o.r, &sh)?;
        }
    }
    conn.execute("DELETE FROM sync_outbox WHERE n <= ?1", params![upto])?;
    Ok(())
}

// ---- coming down -----------------------------------------------------------------------

fn applying(conn: &Connection, on: bool) -> rusqlite::Result<()> {
    conn.execute("UPDATE sync_state SET v = ?1 WHERE k = 'applying'", params![on as i64]).map(|_| ())
}

fn delete_row(conn: &Connection, kind: &str, r: &str) -> rusqlite::Result<()> {
    let Some(k) = kind_of(kind) else { return Ok(()) };
    let Some((cond, args)) = where_of(kind, r) else { return Ok(()) };
    if kind == "chat" {
        conn.execute("DELETE FROM session_turns WHERE session_id = ?1", params![r])?;
    }
    let args: Vec<rusqlite::types::Value> = args.iter().map(to_sql).collect();
    conn.execute(&format!("DELETE FROM {} WHERE {cond}", k.table), rusqlite::params_from_iter(args.iter()))?;
    Ok(())
}

/// A value from another computer that points at something only that
/// computer has is dropped rather than pointing at the wrong thing here.
fn fit_value(conn: &Connection, kind: &str, col: &str, v: &Value) -> Value {
    if kind == "task" && col == "source_session_id" {
        if let Some(id) = v.as_str() {
            let here: bool = conn.query_row("SELECT 1 FROM sessions WHERE id = ?1", params![id], |_| Ok(true)).optional().ok().flatten().unwrap_or(false);
            if !here {
                return Value::Null;
            }
        }
    }
    v.clone()
}

/// Takes one entry another device wrote. Returns whether anything changed
/// here.
pub fn apply(conn: &Connection, kind: &str, r: &str, op: &str, seq: i64, row: Option<&Map<String, Value>>, changed: &[String]) -> rusqlite::Result<bool> {
    let Some(k) = kind_of(kind) else { return Ok(false) };
    let mut sh = shadow(conn, kind, r);
    if sh.deleted {
        return Ok(false);
    }
    applying(conn, true)?;
    let done = (|| -> rusqlite::Result<bool> {
        if op == "del" {
            delete_row(conn, kind, r)?;
            sh.deleted = true;
            sh.vals.clear();
            save_shadow(conn, kind, r, &sh)?;
            return Ok(true);
        }
        let Some(row) = row else { return Ok(false) };
        let have: Vec<String> = columns(conn, k.table);
        let usable = |c: &str| have.iter().any(|h| h == c) && !k.local.contains(&c);
        let exists = row_json(conn, kind, r).is_some();
        if !exists {
            let cols: Vec<&String> = row.keys().filter(|c| usable(c)).collect();
            if cols.is_empty() {
                return Ok(false);
            }
            let names = cols.iter().map(|c| c.as_str()).collect::<Vec<_>>().join(", ");
            let marks = (1..=cols.len()).map(|i| format!("?{i}")).collect::<Vec<_>>().join(", ");
            let vals: Vec<rusqlite::types::Value> = cols.iter().map(|c| to_sql(&fit_value(conn, kind, c, &row[c.as_str()]))).collect();
            conn.execute(&format!("INSERT INTO {} ({names}) VALUES ({marks})", k.table), rusqlite::params_from_iter(vals.iter()))?;
            for c in row.keys() {
                sh.seqs.insert(c.clone(), seq);
            }
            sh.vals = row_json(conn, kind, r).unwrap_or_default();
            save_shadow(conn, kind, r, &sh)?;
            return Ok(true);
        }
        // Field by field: a newer number wins.
        let take: Vec<&String> = changed.iter().filter(|c| usable(c) && row.contains_key(c.as_str()) && sh.seqs.get(c.as_str()).copied().unwrap_or(0) < seq).collect();
        if take.is_empty() {
            return Ok(false);
        }
        let Some((cond, args)) = where_of(kind, r) else { return Ok(false) };
        let sets = take.iter().enumerate().map(|(i, c)| format!("{c} = ?{}", i + 1 + args.len())).collect::<Vec<_>>().join(", ");
        let mut vals: Vec<rusqlite::types::Value> = args.iter().map(to_sql).collect();
        vals.extend(take.iter().map(|c| to_sql(&fit_value(conn, kind, c, &row[c.as_str()]))));
        conn.execute(&format!("UPDATE {} SET {sets} WHERE {cond}", k.table), rusqlite::params_from_iter(vals.iter()))?;
        for c in &take {
            sh.seqs.insert((*c).clone(), seq);
        }
        sh.vals = row_json(conn, kind, r).unwrap_or_default();
        save_shadow(conn, kind, r, &sh)?;
        Ok(true)
    })();
    applying(conn, false)?;
    done
}

// ---- the loop --------------------------------------------------------------------------

static RUNNING: AtomicBool = AtomicBool::new(false);
static PULL_SOON: AtomicBool = AtomicBool::new(false);

fn client() -> reqwest::Client {
    reqwest::Client::builder().timeout(std::time::Duration::from_secs(30)).build().unwrap_or_default()
}

fn base() -> String {
    crate::backend::proxy_base_public()
}

/// The server said a device's change is waiting: pull at the next turn.
pub fn pull_soon() {
    PULL_SOON.store(true, Ordering::SeqCst);
}

/// Why this computer isn't syncing, in plain words, or "" when it is.
pub fn state_note(storage: &Storage) -> String {
    storage.get_string_setting(STATE_KEY, "")
}

/// Starts the loop once: sends what changed here every few seconds, and
/// takes what changed elsewhere when told and once a minute.
pub fn start(app: AppHandle) {
    if RUNNING.swap(true, Ordering::SeqCst) {
        return;
    }
    {
        let storage = app.state::<Storage>();
        let now = crate::jobs::now_ms() as i64;
        let seeded = !storage.get_string_setting(SEEDED_KEY, "").is_empty();
        let res = storage.with_conn(|c| -> rusqlite::Result<usize> {
            install(c)?;
            if seeded {
                return Ok(0);
            }
            seed(c, now)
        });
        match res {
            Ok(n) => {
                if storage.get_string_setting(SEEDED_KEY, "").is_empty() {
                    storage.set_string_setting(SEEDED_KEY, "1");
                    println!("[sync] {n} thing(s) here before syncing began, queued to go up");
                }
            }
            Err(e) => {
                println!("[sync] could not set up: {e}");
                RUNNING.store(false, Ordering::SeqCst);
                return;
            }
        }
    }
    tauri::async_runtime::spawn(async move {
        let mut last_pull = 0i64;
        loop {
            tokio::time::sleep(std::time::Duration::from_secs(4)).await;
            if crate::backend::session_token().is_none() {
                continue;
            }
            let now = crate::jobs::now_ms() as i64;
            let pull = PULL_SOON.swap(false, Ordering::SeqCst) || now - last_pull > 60_000;
            push(&app).await;
            if pull {
                last_pull = now;
                pull_all(&app).await;
            }
        }
    });
}

fn note_state(app: &AppHandle, note: &str) {
    let storage = app.state::<Storage>();
    if storage.get_string_setting(STATE_KEY, "") != note {
        storage.set_string_setting(STATE_KEY, note);
        if !note.is_empty() {
            println!("[sync] {note}");
        }
        // The window shows "Add this computer to your account".
        let _ = app.emit("sync-state", note == KEY_ELSEWHERE_NOTE);
    }
}

pub(crate) const KEY_ELSEWHERE_NOTE: &str = "This computer can't sync yet: another computer of yours holds the key to your data. Add this computer from that one.";

async fn push(app: &AppHandle) {
    let Some(token) = crate::backend::session_token() else { return };
    let Ok(key) = tauri::async_runtime::spawn_blocking(crate::line::data_key).await.unwrap_or_else(|_| Err(String::new())) else { return };
    for _ in 0..20 {
        let a = app.clone();
        let picked = tauri::async_runtime::spawn_blocking(move || {
            let storage = a.state::<Storage>();
            let dev = crate::line::device_id(&storage);
            let (upto, items) = storage.with_conn(|c| collect(c, PUSH_BATCH));
            (dev, upto, items)
        })
        .await;
        let Ok((dev, upto, items)) = picked else { return };
        if upto == 0 {
            return;
        }
        if items.is_empty() {
            let a = app.clone();
            let _ = tauri::async_runtime::spawn_blocking(move || a.state::<Storage>().with_conn(|c| record_sent(c, upto, &[], &HashMap::new(), &[]))).await;
            continue;
        }
        let entries = sealed(&key, &items);
        let res = client().post(format!("{}/v1/sync/push", base())).bearer_auth(&token).json(&json!({ "dev": dev, "entries": entries })).send().await;
        let Ok(res) = res else { return };
        if res.status().as_u16() == 409 {
            let body: Value = res.json().await.unwrap_or(Value::Null);
            if body.get("code").and_then(|c| c.as_str()) == Some("data_key_held_elsewhere") {
                note_state(app, KEY_ELSEWHERE_NOTE);
            }
            return;
        }
        if !res.status().is_success() {
            return;
        }
        let body: Value = res.json().await.unwrap_or(Value::Null);
        let seqs: HashMap<String, i64> = body.get("seqs").and_then(|s| serde_json::from_value(s.clone()).ok()).unwrap_or_default();
        let deleted: Vec<String> = body.get("deleted").and_then(|s| serde_json::from_value(s.clone()).ok()).unwrap_or_default();
        let a = app.clone();
        let n = items.len();
        let ok = tauri::async_runtime::spawn_blocking(move || a.state::<Storage>().with_conn(|c| record_sent(c, upto, &items, &seqs, &deleted))).await;
        if !matches!(ok, Ok(Ok(()))) {
            return;
        }
        note_state(app, "");
        println!("[sync] sent {n} change(s)");
    }
}

/// Takes everything other devices wrote since the cursor, page by page.
async fn pull_all(app: &AppHandle) {
    let Some(token) = crate::backend::session_token() else { return };
    let Ok(key) = tauri::async_runtime::spawn_blocking(crate::line::data_key).await.unwrap_or_else(|_| Err(String::new())) else { return };
    let mut touched: std::collections::HashSet<String> = std::collections::HashSet::new();
    for _ in 0..40 {
        let storage = app.state::<Storage>();
        let after: i64 = storage.get_string_setting(CURSOR_KEY, "0").parse().unwrap_or(0);
        let dev = crate::line::device_id(&storage);
        let res = client().get(format!("{}/v1/sync/pull?after={after}&limit=300", base())).bearer_auth(&token).send().await;
        let Ok(res) = res else { break };
        if !res.status().is_success() {
            break;
        }
        let body: Value = res.json().await.unwrap_or(Value::Null);
        let entries = body.get("entries").and_then(|e| e.as_array()).cloned().unwrap_or_default();
        let more = body.get("more").and_then(|m| m.as_bool()).unwrap_or(false);
        // How far the account's history goes, for "1,240 of 3,300" while a
        // newly added computer catches up.
        if let Some(head) = body.get("head").and_then(|h| h.as_i64()) {
            storage.set_string_setting(HEAD_KEY, &head.to_string());
        }
        if entries.is_empty() {
            break;
        }
        let a = app.clone();
        let result = tauri::async_runtime::spawn_blocking(move || apply_page(&a, &key, &dev, after, &entries)).await;
        let Ok((cursor, kinds, unreadable)) = result else { break };
        app.state::<Storage>().set_string_setting(CURSOR_KEY, &cursor.to_string());
        touched.extend(kinds);
        if unreadable {
            note_state(app, KEY_ELSEWHERE_NOTE);
            break;
        }
        if !more {
            break;
        }
    }
    for k in touched {
        let _ = app.emit(
            match k.as_str() {
                "note" => "jelly-notes-changed",
                "task" => "tasks-changed",
                _ => "chats-changed",
            },
            (),
        );
    }
}

/// Applies one page. Returns the new cursor (just before the first entry
/// this computer couldn't open, if any), the kinds that changed here, and
/// whether one couldn't be opened.
fn apply_page(app: &AppHandle, key: &[u8; 32], dev: &str, after: i64, entries: &[Value]) -> (i64, Vec<String>, bool) {
    let storage = app.state::<Storage>();
    let mut cursor = after;
    let mut kinds = Vec::new();
    for e in entries {
        let seq = e.get("seq").and_then(|s| s.as_i64()).unwrap_or(0);
        let kind = e.get("kind").and_then(|s| s.as_str()).unwrap_or("");
        let r = e.get("ref").and_then(|s| s.as_str()).unwrap_or("");
        let op = e.get("op").and_then(|s| s.as_str()).unwrap_or("");
        if e.get("dev").and_then(|d| d.as_str()) == Some(dev) {
            cursor = seq;
            continue;
        }
        let (row, changed) = if op == "put" {
            let Some(v) = e.get("blob").and_then(|b| b.as_str()).and_then(|b| crate::line::unseal(key, b)) else {
                return (cursor, kinds, true);
            };
            let row = v.get("row").and_then(|r| r.as_object()).cloned();
            let changed: Vec<String> = v.get("changed").and_then(|c| serde_json::from_value(c.clone()).ok()).unwrap_or_default();
            (row, changed)
        } else {
            (None, Vec::new())
        };
        match storage.with_conn(|c| apply(c, kind, r, op, seq, row.as_ref(), &changed)) {
            Ok(true) => {
                // A note written on the phone while every computer was off
                // ("cloud") is read for to-dos here once, as the menu bar
                // inbox reads one.
                if kind == "note" && op == "put" && e.get("dev").and_then(|d| d.as_str()) == Some("cloud") {
                    crate::phone_notes::arrived(app, &storage, r);
                }
                kinds.push(kind.to_string())
            }
            Ok(false) => {}
            Err(err) => println!("[sync] could not take a {kind} change: {err}"),
        }
        cursor = seq;
    }
    (cursor, kinds, false)
}

// ---- adding a computer (the screen waits for the account holder's OK) ------------------
//
// The new computer makes a key pair and a six-digit code, and sends the
// server its public key and a commitment to the code (never the code). The
// signed-in computer, once the person types the code there, checks it
// against the commitment and seals the account's data key to the new
// computer's public key. Five wrong codes or ten minutes close it.

const PAIR_INFO: &[u8] = b"jelly-pair-commit-v1";
const PAIR_SECRET_KEY: &str = "sync_pair_secret";

/// The commitment to a code for a public key: HKDF-SHA256 keyed by the code.
pub fn commit_for(code: &str, public: &[u8; 32]) -> [u8; 32] {
    let mut okm = [0u8; 32];
    Hkdf::<Sha256>::new(Some(public), code.as_bytes()).expand(PAIR_INFO, &mut okm).expect("32 bytes is a valid HKDF length");
    okm
}

/// A new six-digit code and key pair for this computer: what the screen
/// shows, and what goes to the server.
pub fn new_request() -> (String, x25519_dalek::StaticSecret, [u8; 32], [u8; 32]) {
    let mut n = [0u8; 4];
    rand::rngs::OsRng.fill_bytes(&mut n);
    let code = format!("{:06}", u32::from_le_bytes(n) % 1_000_000);
    let secret = x25519_dalek::StaticSecret::random_from_rng(rand::rngs::OsRng);
    let public = *x25519_dalek::PublicKey::from(&secret).as_bytes();
    let commit = commit_for(&code, &public);
    (code, secret, public, commit)
}

/// On the signed-in computer: whether the typed code is the one the new
/// computer showed, for the public key the server passed along.
pub fn code_matches(typed: &str, public_b64: &str, commit_b64: &str) -> bool {
    let typed: String = typed.chars().filter(|c| c.is_ascii_digit()).collect();
    let (Ok(public), Ok(commit)) = (B64.decode(public_b64), B64.decode(commit_b64)) else { return false };
    let Ok(public) = <[u8; 32]>::try_from(public.as_slice()) else { return false };
    typed.len() == 6 && commit_for(&typed, &public).as_slice() == commit.as_slice()
}

/// Opens what `line::wrap` sealed, with the new computer's secret.
pub fn open_sealed_key(sealed_b64: &str, secret: &x25519_dalek::StaticSecret) -> Option<[u8; 32]> {
    use aes_gcm::aead::{Aead, KeyInit};
    use aes_gcm::{Aes256Gcm, Key, Nonce};
    let raw = B64.decode(sealed_b64.trim()).ok()?;
    if raw.len() < 1 + 32 + 12 + 16 || raw[0] != 1 {
        return None;
    }
    let eph = <[u8; 32]>::try_from(&raw[1..33]).ok()?;
    let public = x25519_dalek::PublicKey::from(secret);
    let shared = secret.diffie_hellman(&x25519_dalek::PublicKey::from(eph));
    let mut salt = [0u8; 64];
    salt[..32].copy_from_slice(&eph);
    salt[32..].copy_from_slice(public.as_bytes());
    let mut okm = [0u8; 32];
    Hkdf::<Sha256>::new(Some(&salt), shared.as_bytes()).expand(b"jelly-line-wrap-v1", &mut okm).ok()?;
    let plain = Aes256Gcm::new(Key::<Aes256Gcm>::from_slice(&okm)).decrypt(Nonce::from_slice(&raw[33..45]), &raw[45..]).ok()?;
    <[u8; 32]>::try_from(plain.as_slice()).ok()
}

/// New computer: asks to join, keeps its secret until the answer comes, and
/// returns the request id and the code to show.
pub async fn pair_start(app: AppHandle, name: String) -> Result<(String, String), String> {
    let token = crate::backend::session_token().ok_or(crate::own_ai::or_account("Sign in first."))?;
    let (code, secret, public, commit) = new_request();
    let storage = app.state::<Storage>();
    let dev = crate::line::device_id(&storage);
    storage.set_string_setting(PAIR_SECRET_KEY, &B64.encode(secret.to_bytes()));
    let res = client()
        .post(format!("{}/v1/sync/pair/start", base()))
        .bearer_auth(token)
        .json(&json!({ "dev": dev, "name": name, "pub": B64.encode(public), "commit": B64.encode(commit) }))
        .send()
        .await
        .map_err(|_| "Couldn't reach Smart Jelly. Check your connection and try again.")?;
    let body: Value = res.json().await.map_err(|_| "Couldn't start. Try again.")?;
    let id = body.get("id").and_then(|i| i.as_str()).ok_or("Couldn't start. Try again.")?.to_string();
    Ok((id, code))
}

/// New computer: whether it has been added. On "approved" the account's key
/// replaces this computer's own, and syncing starts from the beginning.
pub async fn pair_poll(app: AppHandle, id: String) -> Result<String, String> {
    let token = crate::backend::session_token().ok_or(crate::own_ai::or_account("Sign in first."))?;
    let storage = app.state::<Storage>();
    let dev = crate::line::device_id(&storage);
    let res = client()
        .get(format!("{}/v1/sync/pair/poll?id={}&dev={}", base(), crate::line::urlencode_public(&id), crate::line::urlencode_public(&dev)))
        .bearer_auth(token)
        .send()
        .await
        .map_err(|_| "Couldn't reach Smart Jelly.")?;
    let body: Value = res.json().await.unwrap_or(Value::Null);
    let state = body.get("state").and_then(|s| s.as_str()).unwrap_or("expired").to_string();
    if state == "approved" {
        let sealed = body.get("sealed").and_then(|s| s.as_str()).ok_or("The key didn't arrive. Ask for a new code.")?;
        let raw = B64.decode(storage.get_string_setting(PAIR_SECRET_KEY, "")).map_err(|_| "Ask for a new code.")?;
        let secret = x25519_dalek::StaticSecret::from(<[u8; 32]>::try_from(raw.as_slice()).map_err(|_| "Ask for a new code.")?);
        let key = open_sealed_key(sealed, &secret).ok_or("The key didn't open. Ask for a new code.")?;
        crate::keychain::set_item(crate::line::DATA_KEY_ACCOUNT, &B64.encode(key))?;
        storage.set_string_setting(PAIR_SECRET_KEY, "");
        storage.set_string_setting(CURSOR_KEY, "0");
        note_state(&app, "");
        pull_soon();
    }
    Ok(state)
}

/// Signed-in computer: the requests waiting for a code.
pub async fn pair_pending() -> Result<Vec<Value>, String> {
    let token = crate::backend::session_token().ok_or(crate::own_ai::or_account("Sign in first."))?;
    let res = client().get(format!("{}/v1/sync/pair/pending", base())).bearer_auth(token).send().await.map_err(|_| "Couldn't reach Smart Jelly.")?;
    let body: Value = res.json().await.unwrap_or(Value::Null);
    Ok(body.get("requests").and_then(|r| r.as_array()).cloned().unwrap_or_default())
}

/// Signed-in computer: the person typed a code. A match hands the key over
/// sealed to the new computer; a wrong code is counted ("That code didn't
/// match"). Answers the request's state and, while it waits, the tries left.
pub async fn pair_answer(request: Value, typed: String) -> Result<Value, String> {
    let token = crate::backend::session_token().ok_or(crate::own_ai::or_account("Sign in first."))?;
    let id = request.get("id").and_then(|i| i.as_str()).unwrap_or("").to_string();
    let public = request.get("pub").and_then(|i| i.as_str()).unwrap_or("");
    let commit = request.get("commit").and_then(|i| i.as_str()).unwrap_or("");
    let body = if code_matches(&typed, public, commit) {
        let key = tauri::async_runtime::spawn_blocking(crate::line::data_key).await.map_err(|_| "Try again.")??;
        let public = <[u8; 32]>::try_from(B64.decode(public).unwrap_or_default().as_slice()).map_err(|_| "Try again.")?;
        json!({ "id": id, "answer": "approve", "sealed": crate::line::wrap(&key, &public) })
    } else {
        json!({ "id": id, "answer": "wrong" })
    };
    let res = client().post(format!("{}/v1/sync/pair/answer", base())).bearer_auth(token).json(&body).send().await.map_err(|_| "Couldn't reach Smart Jelly.")?;
    let out: Value = res.json().await.unwrap_or(Value::Null);
    if let Some(e) = out.get("error").and_then(|e| e.as_str()) {
        return Err(e.to_string());
    }
    Ok(json!({ "state": out.get("state").and_then(|s| s.as_str()).unwrap_or("waiting"), "left": out.get("left").cloned().unwrap_or(Value::Null) }))
}

// ---- Settings › Your devices, and the new computer's screen -----------------
//
// The new computer shows a
// six-digit code and waits; the signed-in one types it in Settings › Your
// devices. Both screens read what is below.

pub const PLATFORM: &str = if cfg!(target_os = "windows") { "windows" } else { "mac" };
/// The person chose "Start without your old data" on the new computer.
const PAIR_SKIPPED_KEY: &str = "sync_pair_skipped";
const PAIR_MS: i64 = 10 * 60_000;

/// What this computer calls itself, read once ("Nishant's MacBook Pro").
pub fn computer_name() -> String {
    static NAME: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    NAME.get_or_init(|| {
        #[cfg(target_os = "macos")]
        let raw = std::process::Command::new("/usr/sbin/scutil")
            .args(["--get", "ComputerName"])
            .output()
            .map(|o| String::from_utf8_lossy(&o.stdout).to_string())
            .unwrap_or_default();
        #[cfg(not(target_os = "macos"))]
        let raw = std::env::var("COMPUTERNAME").unwrap_or_default();
        clean_name(&raw)
    })
    .clone()
}

fn clean_name(raw: &str) -> String {
    raw.chars().filter(|c| !c.is_control()).collect::<String>().trim().chars().take(80).collect()
}

/// A new computer asked to join: the person sees it now, wherever they are
/// ("A card asks for a code. If you don't see it, open Settings, Your
/// devices.").
pub fn pair_requested(app: &AppHandle) {
    crate::notify::show(app, "A new computer wants to join your account", "Open Settings, Your devices, and type the code it shows.");
    let _ = app.emit("pair-requested", ());
}

/// Whether this computer still needs adding: it holds a key that isn't the
/// account's, so it can't read or add to what the others sync.
pub fn needs_adding(storage: &Storage) -> bool {
    state_note(storage) == KEY_ELSEWHERE_NOTE
}

#[tauri::command]
pub async fn devices_list(app: AppHandle) -> Result<Value, String> {
    let (dev, needs, skipped) = {
        let storage = app.state::<Storage>();
        (crate::line::device_id(&storage), needs_adding(&storage), !storage.get_string_setting(PAIR_SKIPPED_KEY, "").is_empty())
    };
    // Offline, the list is this computer alone; the page says so.
    let mut computers: Vec<Value> = Vec::new();
    let mut reached = false;
    if let Some(token) = crate::backend::session_token() {
        if let Ok(res) = client().get(format!("{}/v1/sync/devices", base())).bearer_auth(token).send().await {
            if res.status().is_success() {
                let body: Value = res.json().await.unwrap_or(Value::Null);
                computers = body.get("computers").and_then(|c| c.as_array()).cloned().unwrap_or_default();
                reached = true;
            }
        }
    }
    Ok(json!({ "this_dev": dev, "this_name": computer_name(), "platform": PLATFORM, "computers": computers, "reached": reached, "needs_adding": needs, "skipped": skipped }))
}

/// New computer: a fresh code to show, for ten minutes.
#[tauri::command]
pub async fn pair_begin(app: AppHandle) -> Result<Value, String> {
    let (id, code) = pair_start(app.clone(), computer_name()).await?;
    app.state::<Storage>().set_string_setting(PAIR_SKIPPED_KEY, "");
    Ok(json!({ "id": id, "code": code, "until": crate::jobs::now_ms() as i64 + PAIR_MS }))
}

/// New computer: "waiting", "approved", "denied", "closed" or "expired".
#[tauri::command]
pub async fn pair_check(app: AppHandle, id: String) -> Result<String, String> {
    pair_poll(app, id).await
}

/// New computer: "Start without your old data". The screen goes away; Your
/// devices still offers to add it.
#[tauri::command(async)]
pub fn pair_skip(storage: tauri::State<Storage>) {
    storage.set_string_setting(PAIR_SKIPPED_KEY, "1");
}

/// Signed-in computer: the computers asking to join now.
#[tauri::command]
pub async fn pair_requests() -> Result<Vec<Value>, String> {
    pair_pending().await
}

/// Signed-in computer: the person typed a code and pressed Add.
#[tauri::command]
pub async fn pair_give(request: Value, typed: String) -> Result<Value, String> {
    pair_answer(request, typed).await
}

/// Signed-in computer: "Not mine". The request closes.
#[tauri::command]
pub async fn pair_refuse(id: String) -> Result<(), String> {
    let token = crate::backend::session_token().ok_or(crate::own_ai::or_account("Sign in first."))?;
    let res = client().post(format!("{}/v1/sync/pair/answer", base())).bearer_auth(token).json(&json!({ "id": id, "answer": "deny" })).send().await.map_err(|_| "Couldn't reach Smart Jelly.")?;
    let out: Value = res.json().await.unwrap_or(Value::Null);
    match out.get("error").and_then(|e| e.as_str()) {
        Some(e) => Err(e.to_string()),
        None => Ok(()),
    }
}

/// How much of the account's history this computer has taken: for the new
/// computer's "1,240 of 3,300 items".
#[tauri::command(async)]
pub fn sync_progress(storage: tauri::State<Storage>) -> Value {
    progress_of(&storage.get_string_setting(CURSOR_KEY, "0"), &storage.get_string_setting(HEAD_KEY, "0"))
}

fn progress_of(cursor: &str, head: &str) -> Value {
    let cursor: i64 = cursor.parse().unwrap_or(0);
    let head: i64 = head.parse().unwrap_or(0);
    json!({ "done": cursor.min(head).max(0), "total": head.max(0) })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn db() -> Storage {
        let s = Storage::in_memory_for_tests();
        s.with_conn(|c| install(c)).unwrap();
        s
    }

    fn sent(s: &Storage, base_seq: i64) -> Vec<Outgoing> {
        let (upto, items) = s.with_conn(|c| collect(c, 100));
        let seqs: HashMap<String, i64> = items.iter().enumerate().map(|(i, o)| (o.id.clone(), base_seq + i as i64)).collect();
        s.with_conn(|c| record_sent(c, upto, &items, &seqs, &[])).unwrap();
        items
    }

    fn outbox_len(s: &Storage) -> i64 {
        s.with_conn(|c| c.query_row("SELECT count(*) FROM sync_outbox", [], |r| r.get(0)).unwrap())
    }

    /// A computer's name as it says it, the new computer's "N
    /// of M items", and whether this computer still needs adding.
    #[test]
    fn your_devices_reads_names_progress_and_whether_to_add_this_computer() {
        assert_eq!(clean_name("  Nishant\u{7}'s MacBook Pro\n"), "Nishant's MacBook Pro");
        assert_eq!(clean_name(&"x".repeat(200)).chars().count(), 80);
        assert_eq!(progress_of("1240", "3300"), json!({ "done": 1240, "total": 3300 }));
        // The cursor can run past a head read a moment earlier.
        assert_eq!(progress_of("90", "40"), json!({ "done": 40, "total": 40 }));
        assert_eq!(progress_of("", "nope"), json!({ "done": 0, "total": 0 }));
        let s = Storage::in_memory_for_tests();
        assert!(!needs_adding(&s));
        s.set_string_setting(STATE_KEY, KEY_ELSEWHERE_NOTE);
        assert!(needs_adding(&s));
        s.set_string_setting(STATE_KEY, "");
        assert!(!needs_adding(&s));
    }

    #[test]
    fn a_note_written_here_goes_up_once_with_its_fields() {
        let s = db();
        s.with_conn(|c| c.execute("INSERT INTO jelly_notes (id, title, body, origin, created_at) VALUES ('n1', '', 'Call Sinead', 'typed', 5)", [])).unwrap();
        let items = sent(&s, 1);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].kind, "note");
        assert_eq!(items[0].row.as_ref().unwrap()["body"], json!("Call Sinead"));
        assert!(items[0].changed.contains(&"body".to_string()));
        assert_eq!(outbox_len(&s), 0);
        // Nothing changed since: nothing more goes up.
        s.with_conn(|c| c.execute("UPDATE jelly_notes SET body = 'Call Sinead' WHERE id = 'n1'", [])).unwrap();
        assert!(sent(&s, 10).is_empty());
        // One field changed: only it is named.
        s.with_conn(|c| c.execute("UPDATE jelly_notes SET body = 'Call Sinead at 4' WHERE id = 'n1'", [])).unwrap();
        let items = sent(&s, 11);
        assert_eq!(items[0].changed, vec!["body".to_string()]);
    }

    #[test]
    fn a_change_from_another_device_is_taken_once_and_not_sent_back() {
        let s = db();
        let row = json!({ "id": "n-phone-1", "title": "", "body": "Ask Yannick for the test results", "origin": "phone", "session_id": null, "created_at": 7 });
        let row = row.as_object().unwrap().clone();
        let changed: Vec<String> = row.keys().cloned().collect();
        assert!(s.with_conn(|c| apply(c, "note", "n-phone-1", "put", 4, Some(&row), &changed)).unwrap());
        // Taken again (a page read twice): nothing changes.
        assert!(!s.with_conn(|c| apply(c, "note", "n-phone-1", "put", 4, Some(&row), &changed)).unwrap());
        let body: String = s.with_conn(|c| c.query_row("SELECT body FROM jelly_notes WHERE id = 'n-phone-1'", [], |r| r.get(0)).unwrap());
        assert_eq!(body, "Ask Yannick for the test results");
        assert_eq!(outbox_len(&s), 0, "a change taken from another device is not sent back");
    }

    #[test]
    fn per_field_the_newer_change_wins() {
        let s = db();
        s.with_conn(|c| c.execute("INSERT INTO jelly_notes (id, title, body, origin, created_at) VALUES ('n2', 'Plan', 'v1', 'typed', 5)", [])).unwrap();
        sent(&s, 10);
        // This computer changed the title (seq 12); another changed the body
        // earlier (seq 11) and the title before that (seq 9).
        s.with_conn(|c| c.execute("UPDATE jelly_notes SET title = 'Launch plan' WHERE id = 'n2'", [])).unwrap();
        sent(&s, 12);
        let mut other = s.with_conn(|c| row_json(c, "note", "n2")).unwrap();
        other.insert("body".into(), json!("v2 from the phone"));
        other.insert("title".into(), json!("Old title"));
        s.with_conn(|c| apply(c, "note", "n2", "put", 11, Some(&other), &["body".to_string(), "title".to_string()])).unwrap();
        let (title, body): (String, String) = s.with_conn(|c| c.query_row("SELECT title, body FROM jelly_notes WHERE id = 'n2'", [], |r| Ok((r.get(0)?, r.get(1)?))).unwrap());
        assert_eq!(title, "Launch plan", "the newer title stays");
        assert_eq!(body, "v2 from the phone", "the body nobody here changed later is taken");
    }

    #[test]
    fn a_delete_wins_over_a_later_change() {
        let s = db();
        s.with_conn(|c| c.execute("INSERT INTO jelly_notes (id, title, body, origin, created_at) VALUES ('n3', '', 'x', 'typed', 5)", [])).unwrap();
        sent(&s, 1);
        assert!(s.with_conn(|c| apply(c, "note", "n3", "del", 2, None, &[])).unwrap());
        let row = json!({ "id": "n3", "title": "", "body": "edited after", "origin": "typed", "created_at": 5 }).as_object().unwrap().clone();
        assert!(!s.with_conn(|c| apply(c, "note", "n3", "put", 3, Some(&row), &["body".to_string()])).unwrap());
        let n: i64 = s.with_conn(|c| c.query_row("SELECT count(*) FROM jelly_notes WHERE id = 'n3'", [], |r| r.get(0)).unwrap());
        assert_eq!(n, 0);
        assert_eq!(outbox_len(&s), 0, "a delete taken from elsewhere is not sent back");
    }

    #[test]
    fn a_task_state_changed_here_goes_up_and_a_delete_here_goes_up_as_a_delete() {
        let s = db();
        s.with_conn(|c| c.execute("INSERT INTO tasks (id, description, source_app_name, source_snippet, status, confidence, created_at, updated_at) VALUES ('t1', 'Send Sinead the pricing sheet', 'Mail', 'snip', 'open', 'high', 1, 1)", [])).unwrap();
        sent(&s, 1);
        s.with_conn(|c| c.execute("UPDATE tasks SET status = 'done', updated_at = 2 WHERE id = 't1'", [])).unwrap();
        let items = sent(&s, 2);
        assert_eq!(items[0].row.as_ref().unwrap()["status"], json!("done"));
        assert!(!items[0].row.as_ref().unwrap().contains_key("reminder_count"), "a column that only means something here stays here");
        s.with_conn(|c| c.execute("DELETE FROM tasks WHERE id = 't1'", [])).unwrap();
        let items = sent(&s, 3);
        assert_eq!(items[0].op, "del");
    }

    #[test]
    fn chats_and_their_turns_go_up_but_other_sessions_do_not() {
        let s = db();
        s.with_conn(|c| {
            c.execute("INSERT INTO sessions (id, title, kind, source_app, started_at, status) VALUES ('c1', 'Pricing', 'chat', 'Smart Jelly', 1, 'closed')", []).unwrap();
            c.execute("INSERT INTO sessions (id, title, kind, source_app, started_at, status) VALUES ('w1', 'Chrome', 'browser', 'Chrome', 1, 'closed')", []).unwrap();
            c.execute("INSERT INTO session_turns (session_id, turn_index, speaker, text, created_at) VALUES ('c1', 0, 'user', 'What is due today?', 2)", []).unwrap();
        });
        let items = sent(&s, 1);
        let refs: Vec<(String, String)> = items.iter().map(|o| (o.kind.clone(), o.r.clone())).collect();
        assert_eq!(refs, vec![("chat".to_string(), "c1".to_string()), ("turn".to_string(), "c1:0".to_string())]);
        assert!(!items[1].row.as_ref().unwrap().contains_key("id"), "a turn's local number stays here");
        // On another computer: the chat, then its turn.
        let t = db();
        for o in &items {
            t.with_conn(|c| apply(c, &o.kind, &o.r, o.op, 5, o.row.as_ref(), &o.changed)).unwrap();
        }
        let text: String = t.with_conn(|c| c.query_row("SELECT text FROM session_turns WHERE session_id = 'c1' AND turn_index = 0", [], |r| r.get(0)).unwrap());
        assert_eq!(text, "What is due today?");
    }

    #[test]
    fn what_was_here_before_syncing_goes_up_once() {
        let s = Storage::in_memory_for_tests();
        s.with_conn(|c| c.execute("INSERT INTO jelly_notes (id, title, body, origin, created_at) VALUES ('old', '', 'Kept before', 'typed', 5)", [])).unwrap();
        s.with_conn(|c| install(c)).unwrap();
        assert_eq!(outbox_len(&s), 0);
        let n = s.with_conn(|c| seed(c, 1_000_000)).unwrap();
        assert_eq!(n, 1);
        assert_eq!(sent(&s, 1).len(), 1);
    }

    #[test]
    fn the_code_check_and_the_key_hand_over() {
        let (code, secret, public, commit) = new_request();
        assert_eq!(code.len(), 6);
        let (pb, cb) = (B64.encode(public), B64.encode(commit));
        assert!(code_matches(&code, &pb, &cb));
        assert!(code_matches(&format!("{} {}", &code[..3], &code[3..]), &pb, &cb), "spaces typed between the numbers are fine");
        let wrong = format!("{:06}", (code.parse::<u32>().unwrap() + 1) % 1_000_000);
        assert!(!code_matches(&wrong, &pb, &cb));
        // A public key swapped on the way doesn't match the commitment.
        let (_, _, other_public, _) = new_request();
        assert!(!code_matches(&code, &B64.encode(other_public), &cb));
        let key = [9u8; 32];
        let sealed = crate::line::wrap(&key, &public);
        assert_eq!(open_sealed_key(&sealed, &secret), Some(key));
        let (_, other_secret, _, _) = new_request();
        assert_eq!(open_sealed_key(&sealed, &other_secret), None);
    }
}
