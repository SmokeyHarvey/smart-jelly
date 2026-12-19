//! "Bring over from Smart Jelly" (owner, 2026-12-11): the hosted app's
//! memory, to-dos, skills, agents and what its agents learned, copied into
//! the open build, any time, from Settings › Import memory. A copy, not the
//! move of carry_from_pro.rs: Smart Jelly keeps everything and keeps
//! working, and nothing is written into its folder or its Keychain items.
//! What the open app holds of its own stays.
//!
//! 1. Staging (`bring_over_start`), while this app runs. Smart Jelly must
//!    not hold its database. Its database file and write-ahead log are
//!    copied as files into `bring-over/` here and written again under this
//!    app's key (`sqlcipher_export`); its vector index the same way, and an
//!    old unencrypted index folder as it is, for this app's own import to
//!    encrypt. Its agents and what the server keeps for them (skills, chats,
//!    routines, shared knowledge, library files) are read once with its
//!    session, which is never copied, and kept in the staged database. Then
//!    the app restarts.
//! 2. At the next start (`at_start`), before the database opens. This app's
//!    own data is carried from its database into the staged one: its agents
//!    and their chats, skills and notes, site notes, its AI choice, its
//!    to-dos, notes, chats, meetings, Dream rows, saved logins and captures
//!    (with new ids, their vectors carried). Then the staged files take the
//!    place of this app's, the old ones kept beside them with the date. A
//!    journal lists each rename first (carry_from_pro.rs), so a failure or a
//!    crash puts this app back as it was.
//!
//! Running it again merges again, by id, so nothing is there twice.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tauri::AppHandle;

use crate::agents::{AccountAgents, Agent, AgentSkill, AgentTurn};
use crate::carry_from_pro::{make_dir, pro_data, pro_data_key, pro_key_item, pro_setting, rename, undo, write_journal, Journal, Prepared};
use crate::carry_on::{held_elsewhere, opens_with, Failure, RealVault, Sides, Vault, DB_FILE, DIDNT_WORK};
use crate::vector_store::{FILE_NAME as VECTORS_FILE, LEGACY_DIR as VECTORS_LANCE};
use crate::storage::Storage;

/// In this app's data folder: everything staged for the next start.
const DIR: &str = "bring-over";
/// In `DIR`: the staged copy is complete and waits for the next start.
const READY: &str = "ready";
/// In `DIR`: starts that tried the merge, so one that crashes is not
/// tried for ever.
const ATTEMPTS: &str = "attempts";
const TRIES: u32 = 2;
/// In `DIR`: the old unencrypted index folder, as copied.
const LANCE: &str = "lance";
/// In `DIR` and in the data folder: agents' library files, by agent.
const FILES: &str = "agent-library";
/// Agents' coding jobs (coding.rs `jobs_dir`).
const CODING: &str = "coding";
/// In the data folder: how the last copy went, counts only.
const RESULT: &str = "bring-over-result.json";
/// In the staged database until the merge: what the server keeps.
const FROM_SERVER: &str = "bring_over_from_server";
/// Routines read from the server, until local_routines.rs keeps its own.
const ROUTINES_KEY: &str = "carried_routines";

// Where this app keeps its agents' things in settings (local_agents.rs,
// agents.rs, local_skills.rs, agent_tools.rs, local_browser.rs). A test
// checks each against its module.
const AGENTS_KEY: &str = "local_agents";
const DEFAULT_KEY: &str = "local_agents_default";
const TURNS: &str = "agent_turns_";
const SKILLS: &str = "agent_skills_";
const NOTES: &str = "agent_notes_";
const SITE_NOTES_KEY: &str = "browser_site_notes";
const SITE_NOTES_MAX: usize = 12;
const TURNS_KEEP: usize = 400;

/// Which copy of a setting both apps have is kept (owner, 2026-12-11).
/// This app is the newer one (used since 2 Dec, Smart Jelly last about
/// 3 Dec), so its value wins for every choice the person made and for its
/// own state. Smart Jelly's wins only for its bookmarks into its own rows:
/// where a pass over its data got to, what it already did once to its
/// rows, and caches built from them. The data is Smart Jelly's copy, so
/// those must stay true to it. Classified from the code; a test keeps any
/// new key that looks like a bookmark from slipping by.
const BOOKMARKS: &[&str] = &[
    // Where a pass over its rows, or the server, got to.
    "agent_events_since", "briefing_last_day", "checkin_sweep_day", "coding_memory_cursors", "coding_memory_pass_at", "dream_last_pass",
    "git_daily_recheck_at", "git_look_back_owed", "git_second_look_v2_at", "google_calendar_last_line", "google_gmail_history_id", "google_last_sync",
    "google_status", "last_purge_ts", "last_task_extraction_run_ts", "last_task_extraction_watermark_ts", "library_refreshed_at", "line_pages_since",
    "line_synced_at", "memory_background_calls", "phone_notes_checked", "phone_push_seen", "portrait_reasoned_at", "procedures_learned_at",
    "profile_generated_at", "situation_pass", "sync_cursor", "sync_head", "sync_seeded", "sync_state_note", "tastes_generalised_at", "vocab_daily_day",
    "watches_fetched_day", "watches_picked_day", "watches_sync_hour", "work_briefs_pass_at", "your_voice_last_tick", "dream_clips_seen", "dream_clips_used", "recordings_seen", "recordings_brought", "recordings_looked", "dream_clips_used_folders",
    "dream_clips_used_v2", "dream_video_loop_seen_v2",
    // Done once to its rows.
    "call_loops_named_v1", "clean_slate_version", "dismissed_page_titled_reply_loops", "dream_pickups_backfill_v1", "dream_video_rule_v2",
    "embedding_text_version", "episodes_run_floor_repair", "fact_observations_backfill", "forgot_banner_copies_of_group_lines",
    "forgot_label_and_assistant_chats_v1", "forgot_own_app_reads_v2", "fts_backfilled_v1", "git_advances_backfilled_v5", "google_calendar_backfilled",
    "hype_backfill_done", "leisure_recounted_v2", "mail_reclassified_for_rules", "meeting_rosters_merged_v1", "nudges_redone_with_channels",
    "reopened_untitled_retired_meetings", "reread_x_chats_with_their_senders", "situation_caught_up_v1", "situation_reread_with_replies_v2",
    "status_since_backfill_v2", "watches_v1", "watches_mac_only_v1", "world_backfill_done", "world_backfill_version",
    // Caches built from its rows or its server.
    "admin_features", "chat_title_verdicts", "dream_verdicts", "line_cloud_counts", "line_state_seen", "line_task", "line_thread", "phone_chat",
    "portrait_snapshot", "profile_text", "work_brief_groups", "work_now_keys",
];
/// Bookmarks named per thing.
const BOOKMARK_PREFIXES: &[&str] = &["credit_usage_last_", "git_watch::"];
/// Maps by to-do or by app: both apps' entries are kept, this app's on a
/// clash.
const UNION_OBJECTS: &[&str] = &[
    "loop_owners", "loop_given", "loop_settled", "loop_chats", "task_assignees", "coding_job_places", "dream_handled", "dream_not_needed",
    "dream_set_aside", "excluded_apps_since",
];
/// Connected apps (connectors.rs), by id, this app's first.
const CONNECTORS_KEY: &str = "connectors";
/// What the reader is called in each app, one per line: both apps' kept.
const SELF_IDS_KEY: &str = "self_identities";

/// A setting Smart Jelly's copy keeps. Everything else is this app's.
fn is_bookmark(key: &str) -> bool {
    BOOKMARKS.contains(&key) || BOOKMARK_PREFIXES.iter().any(|p| key.starts_with(p))
}

/// Library files above this are left on the server.
const FILE_MAX: usize = 100 << 20;
const FILES_TOTAL_MAX: usize = 1 << 30;

// ---- words people read ------------------------------------------------------------------

pub const QUIT_FIRST: &str = "Quit Smart Jelly first, then try again.";
const LAST_FAILED: &str = "The last copy didn't work. Nothing was changed.";
/// macOS was asked for Smart Jelly's database key and it was not given.
pub const KEY_REFUSED: &str = "macOS didn't share Smart Jelly's key, so nothing was copied. Press Start again and choose Always Allow.";
/// Said after the last copy when its agents could not be opened.
const AGENTS_STAYED: &str = "Your agents stayed in Smart Jelly because macOS didn't share its key. Press Start again and choose Always Allow to bring them too.";
/// The step under the progress bar.
pub const STEP_MEMORY: &str = "Copying your memory";
pub const STEP_AGENTS: &str = "Copying your agents";
pub const STEP_RESTART: &str = "Getting ready to restart";
/// In a failure's log text: the database key read was refused.
const REFUSED_MARK: &str = "database key refused: ";

/// How far staging is, for the dialog's progress bar (owner, 2026-12-12:
/// "a progress bar here instead").
#[derive(Serialize, Clone, Debug, PartialEq)]
pub(crate) struct Progress {
    /// From 0 to 1.
    pub done: f64,
    pub step: &'static str,
}

/// Where progress goes: the dialog in the app, a list in the tests.
pub(crate) type Report<'a> = &'a (dyn Fn(Progress) + Send + Sync);

// The bar's share of each part: copying files by bytes, writing them again
// under this app's key, the server, then the restart.
const COPY_TO: f64 = 0.55;
const REKEY_TO: f64 = 0.72;
const AGENTS_TO: f64 = 0.95;

static BUSY: AtomicBool = AtomicBool::new(false);

fn hex(key: &[u8]) -> String {
    key.iter().map(|b| format!("{b:02x}")).collect()
}

fn keyed(path: &Path, key: &[u8]) -> rusqlite::Result<Connection> {
    let conn = Connection::open(path)?;
    conn.pragma_update(None, "key", format!("x'{}'", hex(key)))?;
    conn.query_row("SELECT count(*) FROM sqlite_master", [], |r| r.get::<_, i64>(0))?;
    Ok(conn)
}

fn failed(what: &str) -> impl Fn(rusqlite::Error) -> Failure + '_ {
    move |e| match e.sqlite_error_code() {
        Some(rusqlite::ErrorCode::DatabaseBusy | rusqlite::ErrorCode::DatabaseLocked) => Failure::Running,
        _ => Failure::Failed(format!("{what}: {e}")),
    }
}

fn with_ext(path: &Path, ext: &str) -> PathBuf {
    PathBuf::from(format!("{}{ext}", path.display()))
}

// ---- staging, while this app runs ---------------------------------------------------------

/// A database and its write-ahead log, copied as files. Smart Jelly keeps
/// its log unmerged (storage.rs), so the file alone is not all of it.
fn copy_db(from: &Path, to: &Path) -> Result<(), Failure> {
    std::fs::copy(from, to).map_err(|e| Failure::Failed(format!("copy {}: {e}", from.display())))?;
    let wal = with_ext(from, "-wal");
    if wal.is_file() {
        std::fs::copy(&wal, with_ext(to, "-wal")).map_err(|e| Failure::Failed(format!("copy {}: {e}", wal.display())))?;
    }
    Ok(())
}

/// Files copied in pieces, the bar moving by bytes.
struct Copier<'a> {
    done: u64,
    total: u64,
    report: Report<'a>,
}

impl Copier<'_> {
    fn file(&mut self, from: &Path, to: &Path) -> std::io::Result<()> {
        use std::io::{Read, Write};
        let mut src = std::fs::File::open(from)?;
        let mut dst = std::fs::File::create(to)?;
        let mut buf = vec![0u8; 4 << 20];
        loop {
            let n = src.read(&mut buf)?;
            if n == 0 {
                break;
            }
            dst.write_all(&buf[..n])?;
            self.done += n as u64;
            (self.report)(Progress { done: COPY_TO * (self.done.min(self.total) as f64 / self.total.max(1) as f64), step: STEP_MEMORY });
        }
        dst.flush()
    }

    fn dir(&mut self, from: &Path, to: &Path) -> std::io::Result<()> {
        std::fs::create_dir_all(to)?;
        for e in std::fs::read_dir(from)?.flatten() {
            let (src, dst) = (e.path(), to.join(e.file_name()));
            if e.file_type()?.is_dir() {
                self.dir(&src, &dst)?;
            } else {
                self.file(&src, &dst)?;
            }
        }
        Ok(())
    }

    /// A database and its write-ahead log (`copy_db`).
    fn db(&mut self, from: &Path, to: &Path) -> Result<(), Failure> {
        self.file(from, to).map_err(|e| Failure::Failed(format!("copy {}: {e}", from.display())))?;
        let wal = with_ext(from, "-wal");
        if wal.is_file() {
            self.file(&wal, &with_ext(to, "-wal")).map_err(|e| Failure::Failed(format!("copy {}: {e}", wal.display())))?;
        }
        Ok(())
    }
}

/// Bytes under a path: a file, or a folder and all inside it.
fn size_of(path: &Path) -> u64 {
    match std::fs::metadata(path) {
        Ok(m) if m.is_dir() => std::fs::read_dir(path).into_iter().flatten().flatten().map(|e| size_of(&e.path())).sum(),
        Ok(m) => m.len(),
        Err(_) => 0,
    }
}

fn remove_db(path: &Path) {
    for ext in ["", "-wal", "-shm", "-journal"] {
        let _ = std::fs::remove_file(with_ext(path, ext));
    }
}

/// The copy written again under this app's key, whole (tables, indexes,
/// full-text index, triggers).
fn export(raw: &Path, raw_key: &[u8], out: &Path, out_key: &[u8]) -> Result<(), Failure> {
    remove_db(out);
    let conn = keyed(raw, raw_key).map_err(failed("the copy does not open"))?;
    conn.execute("ATTACH DATABASE ?1 AS copy KEY ?2", params![out.to_string_lossy().to_string(), format!("x'{}'", hex(out_key))]).map_err(failed("attach"))?;
    conn.query_row("SELECT sqlcipher_export('copy')", [], |_| Ok(())).map_err(failed("export"))?;
    conn.execute("DETACH DATABASE copy", []).map_err(failed("detach"))?;
    Ok(())
}

/// Copies Smart Jelly's database and index into `bring-over/` under this
/// app's key, and reads what the server fetch needs. Reads its folder and
/// its keys only. The caller removes `bring-over/` on Err.
pub(crate) fn snapshot(s: &Sides, v: &dyn Vault, held: &dyn Fn(&Path) -> bool, data_dir: &Path, open_key: &[u8], report: Report) -> Result<Prepared, Failure> {
    let Some((slug, from)) = pro_data(&s.pro_base) else { return Err(Failure::Failed("no hosted app data here".into())) };
    if held(&from.join(DB_FILE)) {
        return Err(Failure::Running);
    }
    let key = match v.get(&s.pro_service, &pro_key_item(&slug)) {
        Ok(Some(k)) if k.len() == 32 => k,
        Ok(_) => return Err(Failure::Failed("no database key for the hosted app".into())),
        // Deny, or the prompt went away: nothing is copied without it.
        Err(e) => return Err(Failure::Failed(format!("{REFUSED_MARK}{e}"))),
    };
    let staging = data_dir.join(DIR);
    let _ = std::fs::remove_dir_all(&staging);
    std::fs::create_dir_all(&staging).map_err(|e| Failure::Failed(format!("{}: {e}", staging.display())))?;

    let raw = staging.join("raw.db");
    let raw_vectors = staging.join("raw-vectors.db");
    let has_vectors = from.join(VECTORS_FILE).is_file();
    let db_parts = |name: &str| size_of(&from.join(name)) + size_of(&with_ext(&from.join(name), "-wal"));
    let total = db_parts(DB_FILE) + if has_vectors { db_parts(VECTORS_FILE) } else { 0 } + size_of(&from.join(VECTORS_LANCE)) + size_of(&from.join(CODING));
    report(Progress { done: 0.0, step: STEP_MEMORY });
    let mut copier = Copier { done: 0, total, report };
    copier.db(&from.join(DB_FILE), &raw)?;
    if has_vectors {
        copier.db(&from.join(VECTORS_FILE), &raw_vectors)?;
    }
    if from.join(VECTORS_LANCE).is_dir() {
        copier.dir(&from.join(VECTORS_LANCE), &staging.join(LANCE).join(VECTORS_LANCE)).map_err(|e| Failure::Failed(format!("copy the old index: {e}")))?;
    }
    // Its agents' coding jobs, for their cards in their chats.
    if from.join(CODING).is_dir() {
        copier.dir(&from.join(CODING), &staging.join(CODING)).map_err(|e| Failure::Failed(format!("copy the coding jobs: {e}")))?;
    }
    report(Progress { done: COPY_TO, step: STEP_MEMORY });
    // Opened meanwhile: what was copied may be half written.
    if held(&from.join(DB_FILE)) {
        return Err(Failure::Running);
    }
    let logins = opens_with(&raw, &key)?;
    let token = pro_setting(&raw, &key, crate::signin::SESSION_TOKEN_SETTING).unwrap_or_default();
    export(&raw, &key, &staging.join(DB_FILE), open_key)?;
    remove_db(&raw);
    report(Progress { done: if has_vectors { COPY_TO + (REKEY_TO - COPY_TO) * 0.75 } else { REKEY_TO }, step: STEP_MEMORY });
    if has_vectors {
        export(&raw_vectors, &key, &staging.join(VECTORS_FILE), open_key)?;
        remove_db(&raw_vectors);
        report(Progress { done: REKEY_TO, step: STEP_MEMORY });
    }
    // The second and last Keychain read, only with an account to read
    // agents from (owner, 2026-12-12: the prompt came "again & again").
    // Refused or failed, the memory still comes; only what it opens (the
    // account's agents, their skills, chats, routines and files) stays.
    let data_key = if token.is_empty() {
        None
    } else {
        pro_data_key(s, v).unwrap_or_else(|f| {
            println!("[bring-over] the data key was not read ({f:?}); the agents stay in Smart Jelly");
            None
        })
    };
    Ok(Prepared { slug, from, logins, token, data_key })
}

/// What one of the account's agents learned on a site, shared by all.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub(crate) struct Learned {
    pub site: String,
    pub text: String,
    #[serde(default)]
    pub at: String,
}

/// A library file, opened with the account's key.
#[derive(Clone, Debug, Default)]
pub(crate) struct LibraryFile {
    pub agent_id: String,
    pub name: String,
    pub bytes: Vec<u8>,
}

/// What the account's server keeps, read once with its session.
#[derive(Serialize, Deserialize, Default, Clone, Debug)]
pub(crate) struct FromServer {
    #[serde(default)]
    pub agents: AccountAgents,
    /// Each agent's whole chat, by agent id.
    #[serde(default)]
    pub turns: BTreeMap<String, Vec<AgentTurn>>,
    /// Each routine with its `agent_id`.
    #[serde(default)]
    pub routines: Vec<Value>,
    #[serde(default)]
    pub knowledge: Vec<Learned>,
    #[serde(skip)]
    pub files: Vec<LibraryFile>,
    /// The account has agents, but its data key was not given: they stay.
    #[serde(default)]
    pub skipped: bool,
}

fn agents_base() -> String {
    format!("{}/v1/agents", crate::backend::proxy_base_public())
}

async fn get_json(c: &reqwest::Client, url: String, token: &str) -> Result<Value, String> {
    let res = c.get(url).bearer_auth(token).send().await.map_err(|e| e.to_string())?;
    if !res.status().is_success() {
        return Err(format!("the server answered {}", res.status()));
    }
    res.json::<Value>().await.map_err(|e| e.to_string())
}

fn turn_from(key: &[u8; 32], r: &Value) -> Option<AgentTurn> {
    let v = crate::line::unseal(key, r.get("blob")?.as_str()?)?;
    Some(AgentTurn {
        id: r.get("id")?.as_str()?.to_string(),
        role: r.get("role")?.as_str()?.to_string(),
        text: v.get("text").and_then(|t| t.as_str()).unwrap_or("").to_string(),
        chips: v.get("chips").and_then(|c| serde_json::from_value(c.clone()).ok()),
        card: v.get("card").cloned().filter(|c| !c.is_null()),
        image: v.get("image").cloned().filter(|c| !c.is_null()),
        step: v.get("step").and_then(|c| c.as_bool()),
        mark: v.get("mark").and_then(|c| c.as_str()).filter(|m| matches!(*m, "ok" | "warn" | "now")).map(str::to_string),
        ack: v.get("ack").and_then(|c| c.as_bool()),
        at: r.get("at")?.as_str()?.to_string(),
    })
}

fn open_file(key: &[u8; 32], sealed: &[u8]) -> Option<Vec<u8>> {
    use aes_gcm::aead::{Aead, KeyInit};
    use aes_gcm::{Aes256Gcm, Key, Nonce};
    if sealed.len() < 12 + 16 {
        return None;
    }
    Aes256Gcm::new(Key::<Aes256Gcm>::from_slice(key)).decrypt(Nonce::from_slice(&sealed[..12]), &sealed[12..]).ok()
}

/// The account's agents and their skills (carry_from_pro.rs
/// `fetch_agents`), then what else its server keeps for them. A session
/// that is gone leaves them all there. Past the agents, each read is best
/// effort: one that fails is left on the server, and said in the log.
async fn fetch_server(p: &Prepared, report: Report<'_>) -> Result<FromServer, String> {
    report(Progress { done: REKEY_TO, step: STEP_AGENTS });
    if p.token.is_empty() {
        return Ok(FromServer::default());
    }
    // Without the data key their briefs, chats and files cannot be opened.
    let Some(key) = p.data_key else { return Ok(FromServer { skipped: true, ..Default::default() }) };
    let mut out = FromServer { agents: crate::carry_from_pro::fetch_agents(p).await?, ..Default::default() };
    let n = out.agents.agents.len().max(1) as f64;
    if out.agents.agents.is_empty() {
        return Ok(out);
    }
    let c = reqwest::Client::builder().timeout(std::time::Duration::from_secs(60)).build().unwrap_or_default();
    let base = agents_base();
    let mut file_bytes = 0usize;
    for (i, a) in out.agents.agents.clone().into_iter().enumerate() {
        report(Progress { done: REKEY_TO + (AGENTS_TO - REKEY_TO) * (i as f64 / n), step: STEP_AGENTS });
        match get_json(&c, format!("{base}/{}/turns", a.id), &p.token).await {
            Ok(v) => {
                let turns: Vec<AgentTurn> = v.get("turns").and_then(|t| t.as_array()).map(|rows| rows.iter().filter_map(|r| turn_from(&key, r)).collect()).unwrap_or_default();
                out.turns.insert(a.id.clone(), turns);
            }
            Err(e) => println!("[bring-over] {}'s chat stays on the server: {e}", a.id),
        }
        match get_json(&c, format!("{base}/{}/routines", a.id), &p.token).await {
            Ok(v) => {
                for r in v.get("routines").and_then(|t| t.as_array()).cloned().unwrap_or_default() {
                    let sealed = r.get("blob").and_then(|b| b.as_str()).and_then(|b| crate::line::unseal(&key, b));
                    let text = |f: &str| sealed.as_ref().and_then(|v| v.get(f).cloned()).unwrap_or(Value::Null);
                    out.routines.push(serde_json::json!({
                        "agent_id": a.id, "id": r.get("id"), "label": r.get("label"), "goal": text("goal"), "may": text("may"), "mac_only": text("mac_only"),
                        "every_minutes": r.get("every_minutes"), "daily_at": r.get("daily_at"), "enabled": r.get("enabled"),
                        "next_run_at": r.get("next_run_at"), "last_run_at": r.get("last_run_at"),
                    }));
                }
            }
            Err(e) => println!("[bring-over] {}'s routines stay on the server: {e}", a.id),
        }
        let items = match get_json(&c, format!("{base}/{}/library", a.id), &p.token).await {
            Ok(v) => v.get("items").and_then(|t| t.as_array()).cloned().unwrap_or_default(),
            Err(e) => {
                println!("[bring-over] {}'s library stays on the server: {e}", a.id);
                Vec::new()
            }
        };
        for item in items.iter().filter(|i| i.get("kind").and_then(|k| k.as_str()) == Some("file")) {
            let (Some(id), Some(name)) = (item.get("id").and_then(|x| x.as_str()), item.get("name").and_then(|x| x.as_str())) else { continue };
            let size = item.get("bytes").and_then(|b| b.as_i64()).unwrap_or(0).max(0) as usize;
            if !id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') || size > FILE_MAX || file_bytes + size > FILES_TOTAL_MAX {
                println!("[bring-over] a library file stays on the server ({size} bytes)");
                continue;
            }
            let got = async {
                let res = c.get(format!("{base}/{}/library/{id}", a.id)).bearer_auth(&p.token).send().await.ok()?;
                if !res.status().is_success() {
                    return None;
                }
                open_file(&key, &res.bytes().await.ok()?)
            }
            .await;
            match got {
                Some(bytes) => {
                    file_bytes += bytes.len();
                    out.files.push(LibraryFile { agent_id: a.id.clone(), name: name.to_string(), bytes });
                }
                None => println!("[bring-over] a library file of {} could not be read", a.id),
            }
        }
    }
    match get_json(&c, format!("{base}/knowledge"), &p.token).await {
        Ok(v) => {
            for r in v.get("knowledge").and_then(|t| t.as_array()).cloned().unwrap_or_default() {
                let Some(opened) = r.get("blob").and_then(|b| b.as_str()).and_then(|b| crate::line::unseal(&key, b)) else { continue };
                let text = opened.get("text").and_then(|t| t.as_str()).unwrap_or("").trim().to_string();
                let site = r.get("site").and_then(|s| s.as_str()).unwrap_or("").to_string();
                if !text.is_empty() && !site.trim().is_empty() {
                    out.knowledge.push(Learned { site, text, at: r.get("at").and_then(|a| a.as_str()).unwrap_or("").to_string() });
                }
            }
        }
        Err(e) => println!("[bring-over] what the agents learned stays on the server: {e}"),
    }
    Ok(out)
}

/// A file name that stays inside its folder.
fn safe_name(name: &str) -> String {
    let n: String = name.chars().map(|c| if c == '/' || c == '\\' || c == ':' || c.is_control() { '_' } else { c }).collect();
    let n = n.trim().trim_start_matches('.').to_string();
    if n.is_empty() { "file".into() } else { n.chars().take(120).collect() }
}

/// After the snapshot and the server: what the server keeps goes into the
/// staged database (encrypted, never a loose file), library files beside
/// it. Then the copy is ready for the next start. No Keychain item is read
/// here (owner, 2026-12-12): saved passwords and connected apps' sign-ins
/// stay with Smart Jelly, and are signed in again in this app.
pub(crate) fn finish(data_dir: &Path, server: &FromServer, open_key: &[u8], report: Report) -> Result<(), Failure> {
    report(Progress { done: AGENTS_TO, step: STEP_RESTART });
    let staging = data_dir.join(DIR);
    let conn = keyed(&staging.join(DB_FILE), open_key).map_err(failed("the staged copy"))?;
    conn.execute(
        "INSERT INTO settings (key, value) VALUES (?1, ?2) ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        params![FROM_SERVER, serde_json::to_string(server).unwrap_or_default()],
    )
    .map_err(failed("keep the agents"))?;
    drop(conn);
    for f in &server.files {
        let dir = staging.join(FILES).join(safe_name(&f.agent_id));
        std::fs::create_dir_all(&dir).map_err(|e| Failure::Failed(format!("{}: {e}", dir.display())))?;
        std::fs::write(dir.join(safe_name(&f.name)), &f.bytes).map_err(|e| Failure::Failed(format!("library file: {e}")))?;
    }
    std::fs::write(staging.join(READY), crate::jobs::now_ms().to_string()).map_err(|e| Failure::Failed(format!("ready: {e}")))?;
    report(Progress { done: 1.0, step: STEP_RESTART });
    Ok(())
}

/// The move's journal (carry_from_pro.rs), kept in this app's data folder
/// for a copy: the one beside the folders tells Smart Jelly its data is
/// moving, which a copy never is.
fn journal_sides(s: &Sides, data_dir: &Path) -> Sides {
    Sides {
        open_base: data_dir.to_path_buf(),
        pro_base: s.pro_base.clone(),
        open_service: s.open_service.clone(),
        pro_service: s.pro_service.clone(),
        logins_service: s.logins_service.clone(),
        pro_env: s.pro_env.clone(),
    }
}

// ---- merging, at the next start ------------------------------------------------------------

/// `hosted` and this app's `open` value of one setting, as one value.
fn merge_value(key: &str, hosted: &str, open: &str) -> String {
    fn json<T: serde::de::DeserializeOwned>(s: &str) -> Option<T> {
        serde_json::from_str(s).ok()
    }
    let merged = if key == AGENTS_KEY {
        json::<Vec<Agent>>(hosted).zip(json::<Vec<Agent>>(open)).map(|(h, o)| serde_json::to_string(&union_agents(o, h)).unwrap_or_default())
    } else if key == DEFAULT_KEY {
        Some(if open.trim().is_empty() { hosted } else { open }.to_string())
    } else if key.starts_with(TURNS) {
        json::<Vec<AgentTurn>>(hosted).zip(json::<Vec<AgentTurn>>(open)).map(|(h, o)| serde_json::to_string(&union_turns(h, o)).unwrap_or_default())
    } else if key.starts_with(SKILLS) {
        json::<Vec<AgentSkill>>(hosted).zip(json::<Vec<AgentSkill>>(open)).map(|(h, o)| serde_json::to_string(&union_skills(h, o)).unwrap_or_default())
    } else if key.starts_with(NOTES) {
        json::<Vec<String>>(hosted).zip(json::<Vec<String>>(open)).map(|(mut h, o)| {
            for n in o {
                if !h.iter().any(|x| x.eq_ignore_ascii_case(&n)) {
                    h.push(n);
                }
            }
            serde_json::to_string(&h).unwrap_or_default()
        })
    } else if key == SITE_NOTES_KEY {
        json::<HashMap<String, Vec<String>>>(hosted).zip(json::<HashMap<String, Vec<String>>>(open)).map(|(mut h, o)| {
            for (site, lines) in o {
                add_site_lines(&mut h, &site, lines);
            }
            serde_json::to_string(&h).unwrap_or_default()
        })
    } else if key == ROUTINES_KEY {
        json::<Vec<Value>>(hosted).zip(json::<Vec<Value>>(open)).map(|(h, o)| serde_json::to_string(&union_routines(h, o)).unwrap_or_default())
    } else if UNION_OBJECTS.contains(&key) {
        json::<serde_json::Map<String, Value>>(hosted).zip(json::<serde_json::Map<String, Value>>(open)).map(|(mut h, o)| {
            h.extend(o);
            Value::Object(h).to_string()
        })
    } else if key == CONNECTORS_KEY {
        json::<Vec<Value>>(hosted).zip(json::<Vec<Value>>(open)).map(|(h, mut o)| {
            for c in h {
                if !o.iter().any(|x| x.get("id") == c.get("id")) {
                    o.push(c);
                }
            }
            Value::Array(o).to_string()
        })
    } else if key == SELF_IDS_KEY {
        let mut lines: Vec<&str> = open.lines().filter(|l| !l.trim().is_empty()).collect();
        for l in hosted.lines().filter(|l| !l.trim().is_empty()) {
            if !lines.iter().any(|x| x.trim().eq_ignore_ascii_case(l.trim())) {
                lines.push(l);
            }
        }
        Some(lines.join("\n"))
    } else if is_bookmark(key) {
        Some(hosted.to_string())
    } else {
        Some(open.to_string())
    };
    // Unreadable on one side: this app's, as the person last left it.
    merged.unwrap_or_else(|| open.to_string())
}

/// This app's agents first, as it has them; then each other one once.
fn union_agents(mut first: Vec<Agent>, more: Vec<Agent>) -> Vec<Agent> {
    for a in more {
        if !first.iter().any(|b| b.id == a.id) {
            first.push(a);
        }
    }
    first
}

/// One chat: every turn once by id, the later side's copy kept, oldest
/// first, the newest kept as agents.rs keeps them.
fn union_turns(base: Vec<AgentTurn>, later: Vec<AgentTurn>) -> Vec<AgentTurn> {
    let mut all = base;
    for t in later {
        match all.iter_mut().find(|h| h.id == t.id) {
            Some(h) => *h = t,
            None => all.push(t),
        }
    }
    all.sort_by(|a, b| a.at.cmp(&b.at));
    let start = all.len().saturating_sub(TURNS_KEEP);
    all.split_off(start)
}

/// Every skill once, by id or by title, the newer copy kept, newest first.
fn union_skills(base: Vec<AgentSkill>, later: Vec<AgentSkill>) -> Vec<AgentSkill> {
    let mut all = base;
    for s in later {
        match all.iter_mut().find(|h| h.id == s.id || h.title.trim().eq_ignore_ascii_case(s.title.trim())) {
            Some(h) if s.updated_at >= h.updated_at => *h = s,
            Some(_) => {}
            None => all.push(s),
        }
    }
    all.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
    all
}

fn union_routines(base: Vec<Value>, later: Vec<Value>) -> Vec<Value> {
    let id = |v: &Value| (v.get("agent_id").cloned(), v.get("id").cloned());
    let mut all = base;
    for r in later {
        match all.iter_mut().find(|h| id(h) == id(&r)) {
            Some(h) => *h = r,
            None => all.push(r),
        }
    }
    all
}

/// A site as local_browser.rs keeps its notes: the host, without "www.".
fn site_key(s: &str) -> String {
    let s = s.trim().to_lowercase();
    let s = s.split("://").last().unwrap_or("").to_string();
    let host = s.split(['/', '?', '#']).next().unwrap_or("");
    host.trim_start_matches("www.").to_string()
}

fn add_site_lines(all: &mut HashMap<String, Vec<String>>, site: &str, lines: Vec<String>) {
    let site = site_key(site);
    if site.is_empty() {
        return;
    }
    let have = all.entry(site).or_default();
    for l in lines {
        if !have.iter().any(|h| h == &l) {
            have.push(l);
        }
    }
    let over = have.len().saturating_sub(SITE_NOTES_MAX);
    have.drain(..over);
}

fn setting(conn: &Connection, schema: &str, key: &str) -> Option<String> {
    conn.query_row(&format!("SELECT value FROM {schema}.settings WHERE key = ?1"), [key], |r| r.get(0)).optional().ok().flatten()
}

fn put_setting(conn: &Connection, key: &str, value: &str) -> rusqlite::Result<()> {
    conn.execute("INSERT INTO main.settings (key, value) VALUES (?1, ?2) ON CONFLICT(key) DO UPDATE SET value = excluded.value", params![key, value]).map(|_| ())
}

fn has_table(conn: &Connection, schema: &str, table: &str) -> bool {
    conn.query_row(&format!("SELECT 1 FROM {schema}.sqlite_master WHERE type = 'table' AND name = ?1"), [table], |_| Ok(())).is_ok()
}

fn columns(conn: &Connection, schema: &str, table: &str) -> Vec<String> {
    conn.prepare(&format!("PRAGMA {schema}.table_info(\"{table}\")"))
        .and_then(|mut st| st.query_map([], |r| r.get::<_, String>(1)).map(|it| it.filter_map(Result::ok).collect()))
        .unwrap_or_default()
}

/// The columns both copies of a table have, in this one's order.
fn shared(conn: &Connection, table: &str) -> Vec<String> {
    let theirs: HashSet<String> = columns(conn, "mine", table).into_iter().collect();
    columns(conn, "main", table).into_iter().filter(|c| theirs.contains(c)).collect()
}

// ---- this app's own rows ---------------------------------------------------------------------

/// How a column that names another row is carried.
#[derive(Clone, Copy, Debug)]
enum Ref {
    /// A row of that table by its number id, which got a new one here.
    Int(&'static str),
    /// A row of that table by its text id, which may now be Smart Jelly's
    /// own row (a chat thread both apps read).
    Text(&'static str),
    /// An id whose table the named column says ("summary", "message").
    Kind(&'static str),
    /// Another row of the same table, set once all its rows are in.
    Same,
}

/// What makes a row this row.
#[derive(Clone, Copy, Debug)]
enum Key {
    /// `id`, a number: the row gets a new one after Smart Jelly's.
    Int,
    /// A text id (a random one, or a natural one like a date).
    Text(&'static str),
    /// No id: the row is added unless the copy has it the same.
    None,
}

#[derive(Clone, Copy, Debug)]
struct Spec {
    table: &'static str,
    key: Key,
    refs: &'static [(&'static str, Ref)],
    /// The columns a UNIQUE rule keeps one of: the row an insert met.
    same: &'static [&'static str],
    /// Emptied, so the row is worked on again here (indexed for search).
    fresh: &'static [&'static str],
    /// A row both have takes this app's copy when this column is later.
    newer: Option<&'static str>,
    /// Only rows whose parent came in: (column, parent table).
    under: Option<(&'static str, &'static str)>,
}

const BASE: Spec = Spec { table: "", key: Key::None, refs: &[], same: &[], fresh: &[], newer: None, under: None };

/// Everything this app holds of its own and Smart Jelly's copy may lack,
/// in the order references need (owner, 2026-12-11: "why isn't the copy
/// fully completed"). Captures come first (`carry_events`). Telemetry,
/// sync queues and model caches stay with each app: ask_events,
/// blind_events, egress_log, model_answers, token_usage, training_examples,
/// usage_marks, redactions, sync_*, jobs, zdicts, merge_verdicts,
/// mail_noise_cache, mail_resolve_checks, edge_scanned,
/// social_post_snapshots, settled_statuses.
const SPECS: &[Spec] = &[
    // Their own words and work.
    Spec { table: "sessions", key: Key::Text("id"), fresh: &["indexed_hash"], ..BASE },
    Spec { table: "session_turns", key: Key::Int, refs: &[("person_id", Ref::Text("people"))], under: Some(("session_id", "sessions")), ..BASE },
    Spec { table: "episodes", key: Key::Text("id"), ..BASE },
    Spec { table: "meeting_notes", key: Key::Text("id"), fresh: &["indexed_hash"], ..BASE },
    Spec { table: "meeting_edges_scanned", key: Key::Text("note_id"), ..BASE },
    Spec { table: "helper_cards", key: Key::Text("id"), fresh: &["indexed_hash"], ..BASE },
    Spec { table: "jelly_notes", key: Key::Text("id"), fresh: &["indexed_hash"], ..BASE },
    Spec { table: "jelly_note_versions", key: Key::Text("id"), ..BASE },
    Spec { table: "jelly_note_turns", key: Key::Int, under: Some(("note_id", "jelly_notes")), ..BASE },
    Spec { table: "tasks", key: Key::Text("id"), refs: &[("source_event_id", Ref::Int("events")), ("person_id", Ref::Text("people"))], newer: Some("updated_at"), ..BASE },
    Spec { table: "task_progress", key: Key::Text("task_id"), newer: Some("updated_at"), ..BASE },
    Spec { table: "checkins", key: Key::Text("task_id"), newer: Some("judged_at"), ..BASE },
    Spec { table: "meeting_prep", key: Key::Text("task_id"), newer: Some("updated_at"), ..BASE },
    Spec { table: "meeting_briefs", key: Key::Text("task_id"), ..BASE },
    Spec { table: "review_signals", key: Key::Text("id"), ..BASE },
    Spec { table: "ready_items", key: Key::Text("id"), same: &["ref_key"], newer: Some("updated_at"), ..BASE },
    Spec { table: "offer_log", key: Key::Text("id"), same: &["moment", "key"], ..BASE },
    Spec { table: "dream_pickups", key: Key::Text("id"), newer: Some("updated_at"), ..BASE },
    Spec { table: "dream_runs", key: Key::Text("run_id"), ..BASE },
    Spec { table: "saved_logins", key: Key::Text("id"), ..BASE },
    Spec { table: "user_instructions", key: Key::Text("id"), ..BASE },
    Spec { table: "forgotten_entities", ..BASE },
    Spec { table: "mail_ignored_senders", key: Key::Text("id"), ..BASE },
    Spec { table: "mail_items", key: Key::Text("id"), refs: &[("source_event_id", Ref::Int("events"))], ..BASE },
    Spec { table: "mail_classifier_examples", key: Key::Int, ..BASE },
    Spec { table: "vocab", key: Key::Text("id"), ..BASE },
    Spec { table: "voice_lessons", key: Key::Text("id"), ..BASE },
    Spec { table: "voice_drafts", key: Key::Text("id"), ..BASE },
    Spec { table: "drafts", key: Key::Text("id"), ..BASE },
    Spec { table: "skills", key: Key::Text("id"), newer: Some("updated_at"), ..BASE },
    Spec { table: "collections", key: Key::Text("id"), ..BASE },
    Spec { table: "collection_posts", ..BASE },
    Spec { table: "social_posts", key: Key::Text("id"), newer: Some("last_seen_at"), ..BASE },
    Spec { table: "social_sightings", ..BASE },
    Spec { table: "import_parts", key: Key::Text("id"), ..BASE },
    Spec { table: "supermemory_docs", key: Key::Text("key"), ..BASE },
    Spec { table: "supermemory_doc_parts", key: Key::Text("id"), fresh: &["indexed_hash"], ..BASE },
    Spec { table: "supermemory_pushed", key: Key::Text("id"), ..BASE },
    Spec { table: "google_calendar_events", key: Key::Text("id"), fresh: &["indexed_hash"], newer: Some("updated_ms"), ..BASE },
    Spec { table: "google_contacts", key: Key::Text("resource"), ..BASE },
    Spec { table: "google_drive_files", key: Key::Text("id"), fresh: &["indexed_hash"], newer: Some("modified_ms"), ..BASE },
    Spec { table: "google_gmail_seen", key: Key::Text("message_id"), refs: &[("event_id", Ref::Int("events"))], ..BASE },
    Spec { table: "calendly_bookings", key: Key::Text("uri"), newer: Some("updated_at"), ..BASE },
    Spec { table: "workstreams", key: Key::Text("id"), fresh: &["indexed_hash"], newer: Some("last_seen_at"), ..BASE },
    Spec { table: "work_decisions", key: Key::Text("id"), fresh: &["indexed_hash"], ..BASE },
    Spec { table: "daily_stats", key: Key::Text("date"), ..BASE },
    Spec { table: "leisure_sightings", key: Key::Int, same: &["subject"], ..BASE },
    // People, and what this app worked out about them. Person ids are
    // random, so they keep theirs; who is the same person is settled
    // after the start (`settle_people`).
    Spec { table: "people", key: Key::Text("id"), refs: &[("id", Ref::Text("people"))], ..BASE },
    Spec { table: "person_aliases", refs: &[("person_id", Ref::Text("people"))], ..BASE },
    Spec { table: "person_identities", refs: &[("person_key", Ref::Text("people"))], ..BASE },
    Spec { table: "conversations", key: Key::Text("id"), same: &["thread_key"], ..BASE },
    Spec { table: "messages", key: Key::Int, refs: &[("conversation_id", Ref::Text("conversations")), ("source_event_id", Ref::Int("events")), ("person_id", Ref::Text("people"))], same: &["conversation_id", "text_hash"], ..BASE },
    Spec { table: "person_facts", key: Key::Int, refs: &[("person_id", Ref::Text("people")), ("superseded_by", Ref::Same)], same: &["person_id", "fact_type", "value"], ..BASE },
    Spec { table: "person_fact_observations", key: Key::Int, refs: &[("fact_id", Ref::Int("person_facts")), ("conversation_id", Ref::Text("conversations"))], same: &["fact_id", "conversation_id"], ..BASE },
    Spec { table: "person_fact_rejections", refs: &[("person_id", Ref::Text("people"))], ..BASE },
    Spec { table: "person_cards", key: Key::Text("person_id"), refs: &[("person_id", Ref::Text("people"))], newer: Some("built_at"), ..BASE },
    Spec { table: "person_research", key: Key::Text("key"), newer: Some("researched_at"), ..BASE },
    Spec { table: "situations", key: Key::Text("person_id"), refs: &[("person_id", Ref::Text("people"))], newer: Some("updated_at"), ..BASE },
    Spec { table: "situation_runs", key: Key::Int, refs: &[("person_id", Ref::Text("people"))], ..BASE },
    Spec { table: "situation_next", key: Key::Text("id"), ..BASE },
    Spec { table: "portrait_traits", key: Key::Text("id"), refs: &[("person_id", Ref::Text("people"))], newer: Some("updated_at"), ..BASE },
    Spec { table: "procedures", key: Key::Text("id"), refs: &[("person_id", Ref::Text("people"))], newer: Some("updated_at"), ..BASE },
    Spec { table: "procedure_uses", key: Key::Int, ..BASE },
    Spec { table: "summaries", key: Key::Int, refs: &[("ref_id", Ref::Kind("kind"))], same: &["kind", "ref_id"], fresh: &["embedded_at"], ..BASE },
    Spec { table: "procedure_evidence", key: Key::Int, refs: &[("source_id", Ref::Kind("source_kind")), ("person_id", Ref::Text("people"))], same: &["procedure_id", "source_kind", "source_id"], ..BASE },
    Spec { table: "world_entities", key: Key::Int, refs: &[("person_id", Ref::Text("people"))], same: &["name", "kind"], ..BASE },
    Spec { table: "world_entity_versions", key: Key::Int, ..BASE },
    Spec { table: "world_events", key: Key::Int, refs: &[("person_id", Ref::Text("people"))], ..BASE },
    Spec { table: "world_digested", refs: &[("source_id", Ref::Kind("source_kind"))], ..BASE },
    Spec { table: "entity_edges", key: Key::Int, refs: &[("source_id", Ref::Kind("source_kind")), ("superseded_by", Ref::Same)], same: &["subject", "object", "relation"], ..BASE },
    Spec { table: "memory_edges", key: Key::Int, refs: &[("src_id", Ref::Kind("src_kind")), ("dst_id", Ref::Kind("dst_kind"))], same: &["src_kind", "src_id", "dst_kind", "dst_id", "relation"], ..BASE },
    Spec { table: "briefing_items", key: Key::Int, refs: &[("person_id", Ref::Text("people"))], ..BASE },
];

/// The table a (kind, id) column's id is in, when its rows got new ids or
/// may have joined Smart Jelly's; with whether a missing one drops the row.
fn kind_table(kind: &str) -> Option<(&'static str, bool)> {
    match kind {
        "summary" => Some(("summaries", true)),
        "message" => Some(("messages", true)),
        "turn" => Some(("session_turns", true)),
        "event" => Some(("events", true)),
        "fact" => Some(("person_facts", true)),
        "conversation" => Some(("conversations", false)),
        "person" => Some(("people", false)),
        _ => None,
    }
}

/// Each carried row's id here, by table and old id; and the rows added.
#[derive(Default, Debug)]
pub(crate) struct Maps {
    ids: HashMap<&'static str, HashMap<String, String>>,
    came: HashMap<&'static str, Vec<String>>,
}

impl Maps {
    fn get(&self, t: &str, old: &str) -> Option<&String> {
        self.ids.get(t).and_then(|m| m.get(old))
    }
    fn put(&mut self, t: &'static str, old: String, new: String) {
        self.ids.entry(t).or_default().insert(old, new);
    }
    fn came(&mut self, t: &'static str, new: String) {
        self.came.entry(t).or_default().push(new);
    }
    fn added(&self, t: &str) -> &[String] {
        self.came.get(t).map(|v| v.as_slice()).unwrap_or(&[])
    }
}

type Val = rusqlite::types::Value;

fn text_of(v: &Val) -> Option<String> {
    match v {
        Val::Integer(i) => Some(i.to_string()),
        Val::Text(s) => Some(s.clone()),
        _ => None,
    }
}

fn later(a: &Val, b: &Val) -> bool {
    match (a, b) {
        (Val::Integer(x), Val::Integer(y)) => x > y,
        (Val::Real(x), Val::Real(y)) => x > y,
        (Val::Text(x), Val::Text(y)) => x > y,
        (Val::Integer(_) | Val::Real(_) | Val::Text(_), Val::Null) => true,
        _ => false,
    }
}

/// One table's rows of this app's into the copy, by its spec.
fn carry_table(conn: &Connection, spec: &Spec, maps: &mut Maps) -> rusqlite::Result<usize> {
    let t = spec.table;
    if !has_table(conn, "main", t) || !has_table(conn, "mine", t) {
        return Ok(0);
    }
    let cols = shared(conn, t);
    let key_col = match spec.key {
        Key::Int => Some("id"),
        Key::Text(k) => Some(k),
        Key::None => None,
    };
    if key_col.is_some_and(|k| !cols.iter().any(|c| c == k)) || cols.is_empty() {
        return Ok(0);
    }
    let q = |c: &str| format!("\"{c}\"");
    let pos = |c: &str| cols.iter().position(|x| x == c);
    let data: Vec<usize> = (0..cols.len()).filter(|&i| !matches!(spec.key, Key::Int) || cols[i] != "id").collect();
    let names = data.iter().map(|&i| q(&cols[i])).collect::<Vec<_>>().join(", ");
    let marks = (1..=data.len()).map(|i| format!("?{i}")).collect::<Vec<_>>().join(", ");
    let insert = format!("INSERT OR IGNORE INTO main.\"{t}\" ({names}) VALUES ({marks})");
    let replace = format!("INSERT OR REPLACE INTO main.\"{t}\" ({names}) VALUES ({marks})");
    let all_same = |first: usize| data.iter().enumerate().map(|(n, &i)| format!("{} IS ?{}", q(&cols[i]), n + first)).collect::<Vec<_>>().join(" AND ");
    let find = (!spec.same.is_empty()).then(|| {
        format!(
            "SELECT {} FROM main.\"{t}\" WHERE {} LIMIT 1",
            q(key_col.unwrap_or("rowid")),
            spec.same.iter().enumerate().map(|(n, c)| format!("{} IS ?{} COLLATE NOCASE", q(c), n + 1)).collect::<Vec<_>>().join(" AND ")
        )
    });
    let parents: Option<HashSet<String>> = spec.under.map(|(_, p)| maps.added(p).iter().cloned().collect());
    let rows: Vec<Vec<Val>> = conn
        .prepare(&format!("SELECT {} FROM mine.\"{t}\" ORDER BY rowid", cols.iter().map(|c| q(c)).collect::<Vec<_>>().join(", ")))?
        .query_map([], |r| (0..cols.len()).map(|i| r.get::<_, Val>(i)).collect::<rusqlite::Result<Vec<Val>>>())?
        .collect::<rusqlite::Result<_>>()?;
    let mut added = 0;
    'rows: for mut row in rows {
        if let (Some((pc, _)), Some(ok)) = (spec.under, &parents) {
            if !pos(pc).and_then(|i| text_of(&row[i])).is_some_and(|v| ok.contains(&v)) {
                continue;
            }
        }
        for (c, r) in spec.refs {
            let Some(i) = pos(c) else { continue };
            match r {
                Ref::Int(to) => {
                    row[i] = match text_of(&row[i]).and_then(|o| maps.get(to, &o)).and_then(|n| n.parse::<i64>().ok()) {
                        Some(n) => Val::Integer(n),
                        None => Val::Null,
                    }
                }
                Ref::Text(to) => {
                    if let Some(n) = text_of(&row[i]).and_then(|o| maps.get(to, &o)) {
                        row[i] = Val::Text(n.clone());
                    }
                }
                Ref::Kind(kc) => {
                    let kind = pos(kc).and_then(|k| text_of(&row[k])).unwrap_or_default();
                    if let Some((to, drop)) = kind_table(&kind) {
                        match text_of(&row[i]).and_then(|o| maps.get(to, &o)) {
                            Some(n) => row[i] = Val::Text(n.clone()),
                            // What it points at did not come: it would point at another row.
                            None if drop => continue 'rows,
                            None => {}
                        }
                    }
                }
                Ref::Same => {}
            }
        }
        for c in spec.fresh {
            if let Some(i) = pos(c) {
                row[i] = Val::Null;
            }
        }
        let vals: Vec<Val> = data.iter().map(|&i| row[i].clone()).collect();
        let same_vals = |row: &Vec<Val>| spec.same.iter().map(|c| pos(c).map(|i| row[i].clone()).unwrap_or(Val::Null)).collect::<Vec<_>>();
        let found = |row: &Vec<Val>| -> rusqlite::Result<Option<String>> {
            match &find {
                Some(sql) => Ok(conn.prepare_cached(sql)?.query_row(rusqlite::params_from_iter(same_vals(row)), |r| r.get::<_, Val>(0)).optional()?.and_then(|v| text_of(&v))),
                None => Ok(None),
            }
        };
        match spec.key {
            Key::Int => {
                let id = row[pos("id").unwrap_or(0)].clone();
                let old = text_of(&id).unwrap_or_default();
                // The row is already here as it is: an earlier copy, or a
                // row both apps had.
                let mut p = vec![id];
                p.extend(vals.iter().cloned());
                let here = if data.is_empty() { "SELECT 1 FROM main.\"{t}\" WHERE id IS ?1".replace("{t}", t) } else { format!("SELECT 1 FROM main.\"{t}\" WHERE id IS ?1 AND {}", all_same(2)) };
                if conn.prepare_cached(&here)?.exists(rusqlite::params_from_iter(p))? {
                    maps.put(t, old.clone(), old);
                    continue;
                }
                if conn.prepare_cached(&insert)?.execute(rusqlite::params_from_iter(vals))? == 1 {
                    let new = conn.last_insert_rowid().to_string();
                    maps.put(t, old, new.clone());
                    maps.came(t, new);
                    added += 1;
                } else if let Some(f) = found(&row)? {
                    maps.put(t, old, f);
                }
            }
            Key::Text(k) => {
                let ki = pos(k).unwrap_or(0);
                let kv = text_of(&row[ki]).unwrap_or_default();
                let theirs: Option<Val> = match spec.newer.and_then(|n| pos(n).map(|_| n)) {
                    Some(n) => conn.prepare_cached(&format!("SELECT {} FROM main.\"{t}\" WHERE {} = ?1", q(n), q(k)))?.query_row([&row[ki]], |r| r.get::<_, Val>(0)).optional()?,
                    None => conn.prepare_cached(&format!("SELECT 1 FROM main.\"{t}\" WHERE {} = ?1", q(k)))?.query_row([&row[ki]], |r| r.get::<_, Val>(0)).optional()?,
                };
                if let Some(theirs) = theirs {
                    maps.put(t, kv.clone(), kv);
                    if let Some(ni) = spec.newer.and_then(pos) {
                        if later(&row[ni], &theirs) {
                            conn.prepare_cached(&replace)?.execute(rusqlite::params_from_iter(vals))?;
                        }
                    }
                    continue;
                }
                if conn.prepare_cached(&insert)?.execute(rusqlite::params_from_iter(vals))? == 1 {
                    maps.put(t, kv.clone(), kv.clone());
                    maps.came(t, kv);
                    added += 1;
                } else if let Some(f) = found(&row)? {
                    maps.put(t, kv, f);
                }
            }
            Key::None => {
                let here = format!("SELECT 1 FROM main.\"{t}\" WHERE {}", all_same(1));
                if !conn.prepare_cached(&here)?.exists(rusqlite::params_from_iter(vals.iter().cloned()))? {
                    added += conn.prepare_cached(&insert)?.execute(rusqlite::params_from_iter(vals))?;
                }
            }
        }
    }
    // A row that names another of its own table, once every one has its id.
    if matches!(spec.key, Key::Int) {
        for (c, _) in spec.refs.iter().filter(|(_, r)| matches!(r, Ref::Same)) {
            if pos(c).is_none() {
                continue;
            }
            for new in maps.added(t).to_vec() {
                let old: Option<i64> = conn.query_row(&format!("SELECT {} FROM main.\"{t}\" WHERE id = ?1", q(c)), [&new], |r| r.get(0))?;
                let to: Option<i64> = old.and_then(|o| maps.get(t, &o.to_string())).and_then(|n| n.parse().ok());
                conn.execute(&format!("UPDATE main.\"{t}\" SET {} = ?1 WHERE id = ?2", q(c)), params![to, new])?;
            }
        }
    }
    Ok(added)
}

/// This app's own captures, with new ids after Smart Jelly's. One the copy
/// already has (the same text) is not added again. Their text goes in
/// whole: a compressed one is opened with this app's dictionary, since the
/// copy has its own. Gives (old id, new id) of each one added.
fn carry_events(conn: &Connection, maps: &mut Maps) -> rusqlite::Result<Vec<(i64, i64)>> {
    if !has_table(conn, "main", "events") || !has_table(conn, "mine", "events") {
        return Ok(Vec::new());
    }
    let dict: Option<Vec<u8>> = if has_table(conn, "mine", "zdicts") { conn.query_row("SELECT bytes FROM mine.zdicts ORDER BY id DESC LIMIT 1", [], |r| r.get(0)).optional()? } else { None };
    let mine_cols: HashSet<String> = columns(conn, "mine", "events").into_iter().collect();
    let cols: Vec<String> = shared(conn, "events").into_iter().filter(|c| !matches!(c.as_str(), "id" | "content" | "content_z")).collect();
    let z = mine_cols.contains("content_z");
    let select = format!(
        "SELECT m.id, m.content, {}, {} FROM mine.events m ORDER BY m.id",
        if z { "m.content_z" } else { "NULL" },
        cols.iter().map(|c| format!("m.\"{c}\"")).collect::<Vec<_>>().join(", ")
    );
    let insert = format!(
        "INSERT INTO main.events ({}, content) VALUES ({}, ?{})",
        cols.iter().map(|c| format!("\"{c}\"")).collect::<Vec<_>>().join(", "),
        (1..=cols.len()).map(|i| format!("?{i}")).collect::<Vec<_>>().join(", "),
        cols.len() + 1
    );
    let hash_at = cols.iter().position(|c| c == "content_hash");
    let mut read = conn.prepare(&select)?;
    let mut write = conn.prepare(&insert)?;
    let mut same = conn.prepare("SELECT id FROM main.events WHERE content_hash = ?1 LIMIT 1")?;
    let mut map = conn.prepare("INSERT OR REPLACE INTO temp.event_map (old, new) VALUES (?1, ?2)")?;
    let mut added = Vec::new();
    let mut rows = read.query([])?;
    while let Some(r) = rows.next()? {
        let old: i64 = r.get(0)?;
        let vals: Vec<rusqlite::types::Value> = (0..cols.len()).map(|i| r.get::<_, rusqlite::types::Value>(3 + i)).collect::<rusqlite::Result<_>>()?;
        if let Some(rusqlite::types::Value::Text(h)) = hash_at.map(|i| &vals[i]) {
            if let Some(id) = same.query_row([h], |x| x.get::<_, i64>(0)).optional()? {
                map.execute(params![old, id])?;
                maps.put("events", old.to_string(), id.to_string());
                continue;
            }
        }
        let text = crate::storage::event_text(r.get::<_, Option<String>>(1)?.unwrap_or_default(), r.get::<_, Option<Vec<u8>>>(2)?, dict.as_deref());
        let mut all: Vec<rusqlite::types::Value> = vals;
        all.push(rusqlite::types::Value::Text(text));
        write.execute(rusqlite::params_from_iter(all))?;
        let new = conn.last_insert_rowid();
        map.execute(params![old, new])?;
        maps.put("events", old.to_string(), new.to_string());
        maps.came("events", new.to_string());
        added.push((old, new));
    }
    Ok(added)
}

/// What needs signing in again here, as the app already shows it (owner,
/// 2026-12-12: Smart Jelly's Keychain is not read for them). A saved login
/// whose password this app does not hold is left out, since a login is
/// never kept without its password (logins.rs `add`); the person adds it
/// again in Settings, Logins. A connected app this app did not have comes
/// as not connected, its Connect button the way back (connectors.rs).
/// `passwords`: the saved logins this app holds a password for; None when
/// that could not be read, and then nothing is left out.
fn signed_in_again(conn: &Connection, has_mine: bool, passwords: Option<&HashSet<String>>) -> rusqlite::Result<()> {
    if let (Some(have), true) = (passwords, has_table(conn, "main", "saved_logins")) {
        let ids: Vec<String> = conn.prepare("SELECT id FROM main.saved_logins")?.query_map([], |r| r.get(0))?.filter_map(Result::ok).collect();
        for id in ids.iter().filter(|id| !have.contains(*id)) {
            conn.execute("DELETE FROM main.saved_logins WHERE id = ?1", [id])?;
        }
    }
    let mine: HashSet<String> = if has_mine {
        setting(conn, "mine", CONNECTORS_KEY)
            .and_then(|v| serde_json::from_str::<Vec<Value>>(&v).ok())
            .unwrap_or_default()
            .iter()
            .filter_map(|c| c.get("id").and_then(|i| i.as_str()).map(str::to_string))
            .collect()
    } else {
        HashSet::new()
    };
    if let Some(mut all) = setting(conn, "main", CONNECTORS_KEY).and_then(|v| serde_json::from_str::<Vec<Value>>(&v).ok()) {
        for c in all.iter_mut() {
            if !c.get("id").and_then(|i| i.as_str()).is_some_and(|i| mine.contains(i)) {
                c["connected"] = Value::Bool(false);
            }
        }
        put_setting(conn, CONNECTORS_KEY, &Value::Array(all).to_string())?;
    }
    Ok(())
}

/// A chat thread both apps read is Smart Jelly's row with this app's
/// messages added: its counts are made again, and what this app already
/// read it for is not read again.
fn settle_threads(conn: &Connection, maps: &Maps) -> rusqlite::Result<()> {
    let Some(threads) = maps.ids.get("conversations") else { return Ok(()) };
    for (old, new) in threads {
        conn.execute(
            "UPDATE main.conversations SET
                 message_count = (SELECT count(*) FROM main.messages WHERE conversation_id = ?1),
                 last_message_at = MAX(last_message_at, COALESCE((SELECT max(ts_utc) FROM main.messages WHERE conversation_id = ?1), 0))
             WHERE id = ?1",
            [new],
        )?;
        if old != new && columns(conn, "mine", "conversations").iter().any(|c| c == "last_extraction_ts") {
            conn.execute(
                "UPDATE main.conversations SET last_extraction_ts = MAX(last_extraction_ts, COALESCE((SELECT last_extraction_ts FROM mine.conversations WHERE id = ?2), 0)) WHERE id = ?1",
                params![new, old],
            )?;
        }
    }
    Ok(())
}

/// In the merged copy until the app has started: the people to settle
/// and the threads to read again (`settle_people`).
const PEOPLE_KEY: &str = "bring_over_people";

#[derive(Serialize, Deserialize, Default, Debug, Clone, PartialEq)]
pub(crate) struct People {
    /// (Smart Jelly's person, this app's person) made one by identity in
    /// the merge (`same_by_identity`): their derived views are made again.
    #[serde(default)]
    pub merge: Vec<(String, String)>,
    /// This app's people, each compared by the model with Smart Jelly's
    /// look-alikes (owner, 2026-12-11: understanding over matching).
    #[serde(default)]
    pub judge: Vec<String>,
    /// Threads that took this app's messages: their world view is read
    /// again.
    #[serde(default)]
    pub threads: Vec<String>,
}

impl People {
    fn is_empty(&self) -> bool {
        self.merge.is_empty() && self.judge.is_empty() && self.threads.is_empty()
    }
}

/// This app's people who are plainly one of Smart Jelly's by identity:
/// the same handle in the same app, or the same email or number. That is
/// identity, not meaning, so they are one person here at once (owner,
/// 2026-12-11): every row of theirs comes under Smart Jelly's id, as
/// storage.rs `merge_people` would repoint them. Only into exactly one:
/// two would be a guess. Gives (Smart Jelly's, this app's) pairs.
fn same_by_identity(conn: &Connection, maps: &mut Maps) -> rusqlite::Result<Vec<(String, String)>> {
    if !has_table(conn, "mine", "people") || !has_table(conn, "main", "people") {
        return Ok(Vec::new());
    }
    let mut pairs: Vec<(String, String)> = Vec::new();
    let new_only = "a.person_id NOT IN (SELECT id FROM main.people)";
    if has_table(conn, "mine", "person_aliases") && has_table(conn, "main", "person_aliases") {
        pairs.extend(
            conn.prepare(&format!(
                "SELECT b.person_id, a.person_id FROM mine.person_aliases a JOIN main.person_aliases b
                 ON a.app_name = b.app_name AND a.raw_name = b.raw_name COLLATE NOCASE WHERE {new_only}"
            ))?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .filter_map(Result::ok),
        );
    }
    if has_table(conn, "mine", "person_identities") && has_table(conn, "main", "person_identities") {
        pairs.extend(
            conn.prepare(&format!(
                "SELECT b.person_key, a.person_key FROM mine.person_identities a JOIN main.person_identities b
                 ON a.kind = b.kind AND a.value = b.value COLLATE NOCASE
                 WHERE a.person_key IN (SELECT id FROM mine.people) AND b.person_key IN (SELECT id FROM main.people) AND {}",
                new_only.replace("person_id", "person_key")
            ))?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .filter_map(Result::ok),
        );
    }
    let mut into: BTreeMap<String, HashSet<String>> = BTreeMap::new();
    for (keep, absorb) in pairs {
        into.entry(absorb).or_default().insert(keep);
    }
    let joined: Vec<(String, String)> = into.into_iter().filter(|(_, k)| k.len() == 1).map(|(a, k)| (k.into_iter().next().unwrap_or_default(), a)).collect();
    for (keep, absorb) in &joined {
        maps.put("people", absorb.clone(), keep.clone());
    }
    Ok(joined)
}

/// Who the model must look at, and the threads to read again.
fn people_pending(conn: &Connection, maps: &Maps, joined: Vec<(String, String)>) -> rusqlite::Result<People> {
    let judge = maps.added("people").to_vec();
    let threads: Vec<String> = if maps.added("messages").is_empty() {
        Vec::new()
    } else {
        let mut st = conn.prepare("SELECT conversation_id FROM main.messages WHERE id = ?1")?;
        let mut all: Vec<String> = Vec::new();
        for id in maps.added("messages") {
            if let Some(c) = st.query_row([id], |r| r.get::<_, String>(0)).optional()? {
                if !all.contains(&c) {
                    all.push(c);
                }
            }
        }
        all
    };
    Ok(People { merge: joined, judge, threads })
}

/// What the merge did, for the words in Settings.
#[derive(Serialize, Deserialize, Default, Debug, Clone, PartialEq)]
pub(crate) struct Done {
    pub ok: bool,
    pub at: i64,
    pub todos: usize,
    pub agents: usize,
    /// The account's agents stayed in Smart Jelly: its data key was not given.
    #[serde(default)]
    pub agents_stayed: bool,
}

/// An agent id's place in Smart Jelly's data taken by this app's: its
/// default agent is this app's Jelly (carry_on.rs `remap_agent`, the same
/// rule the other way).
fn remap(conn: &Connection, old: &str, new: &str) -> rusqlite::Result<()> {
    if old == new {
        return Ok(());
    }
    let keys: Vec<(String, String)> = conn
        .prepare("SELECT key, value FROM main.settings WHERE instr(key, ?1) > 0")?
        .query_map([old], |r| Ok((r.get(0)?, r.get(1)?)))?
        .filter_map(Result::ok)
        .collect();
    for (k, v) in keys {
        let nk = k.replace(old, new);
        let value = match setting(conn, "main", &nk) {
            // Both: one value, its own agent's kept as the newer side.
            Some(have) => merge_value(&nk, &v, &have),
            None => v,
        };
        conn.execute("DELETE FROM main.settings WHERE key = ?1", [&k])?;
        put_setting(conn, &nk, &value)?;
    }
    conn.execute("UPDATE main.settings SET value = replace(value, ?1, ?2) WHERE instr(value, ?1) > 0", params![old, new])?;
    if has_table(conn, "main", "dream_pickups") {
        conn.execute("UPDATE main.dream_pickups SET agent_id = ?2 WHERE agent_id = ?1", params![old, new])?;
    }
    Ok(())
}

/// Server agents as this app keeps agents: what only the server gives is
/// left off, their Google switch kept (local_agents.rs `take_over`).
fn here(a: &Agent) -> Agent {
    Agent { may_inbox: false, may_card: false, agent_email: None, state: "idle".into(), ..a.clone() }
}

/// The staged copy gets this app's own data and the server's, in one
/// transaction. Gives (Done, captures added as (old, new)).
fn merge_db(conn: &mut Connection, has_mine: bool, passwords: Option<&HashSet<String>>) -> rusqlite::Result<(Done, Vec<(i64, i64)>)> {
    let tx = conn.transaction()?;
    tx.execute_batch(
        "CREATE TEMP TABLE IF NOT EXISTS came (t TEXT NOT NULL, id TEXT NOT NULL);
         CREATE TEMP TABLE IF NOT EXISTS event_map (old INTEGER PRIMARY KEY, new INTEGER NOT NULL);",
    )?;
    let server: FromServer = setting(&tx, "main", FROM_SERVER).and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default();
    let parse_agents = |s: Option<String>| -> Vec<Agent> { s.and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default() };
    let open_list = if has_mine { parse_agents(setting(&tx, "mine", AGENTS_KEY)) } else { Vec::new() };
    let open_default = if has_mine { setting(&tx, "mine", DEFAULT_KEY).filter(|d| !d.trim().is_empty() && open_list.iter().any(|a| &a.id == d)) } else { None };
    let hosted_list = parse_agents(setting(&tx, "main", AGENTS_KEY));
    let hosted_default = setting(&tx, "main", DEFAULT_KEY).filter(|d| !d.trim().is_empty());
    let open_ids: HashSet<String> = open_list.iter().map(|a| a.id.clone()).collect();

    // One default agent: this app's, else Smart Jelly's.
    let default = open_default.clone().or(hosted_default.clone()).or(server.agents.default_id.clone());
    let mut mapped: HashSet<String> = HashSet::new();
    let mut server = server;
    if let Some(d) = &default {
        for other in [hosted_default.clone(), server.agents.default_id.clone()].into_iter().flatten() {
            if &other != d && !open_ids.contains(&other) {
                remap(&tx, &other, d)?;
                mapped.insert(other.clone());
                if let Some(t) = server.turns.remove(&other) {
                    let have = server.turns.remove(d).unwrap_or_default();
                    server.turns.insert(d.clone(), union_turns(t, have));
                }
                if let Some(sk) = server.agents.skills.remove(&other) {
                    let have = server.agents.skills.remove(d).unwrap_or_default();
                    server.agents.skills.insert(d.clone(), union_skills(sk, have));
                }
                for r in server.routines.iter_mut().filter(|r| r.get("agent_id").and_then(|a| a.as_str()) == Some(other.as_str())) {
                    r["agent_id"] = Value::String(d.clone());
                }
            }
        }
    }

    // This app's own settings, each merged with Smart Jelly's.
    if has_mine {
        let mine: Vec<(String, String)> = tx.prepare("SELECT key, value FROM mine.settings")?.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.filter_map(Result::ok).collect();
        for (k, v) in mine {
            if k == FROM_SERVER || k == crate::signin::SESSION_TOKEN_SETTING || k == crate::signin::SESSION_EMAIL_SETTING {
                continue;
            }
            let value = match setting(&tx, "main", &k) {
                Some(h) => merge_value(&k, &h, &v),
                None => v,
            };
            put_setting(&tx, &k, &value)?;
        }
    }

    // The agents: this app's, then Smart Jelly's own on this computer,
    // then the account's, each once. One the server changed later takes
    // its name, colour and brief.
    let mut list = union_agents(open_list, hosted_list.into_iter().filter(|a| !mapped.contains(&a.id)).collect());
    for a in server.agents.agents.iter().filter(|a| !mapped.contains(&a.id)) {
        match list.iter_mut().find(|b| b.id == a.id) {
            Some(b) if a.updated_at > b.updated_at && !open_ids.contains(&a.id) => {
                b.name = a.name.clone();
                b.mark = a.mark.clone();
                if !a.brief.trim().is_empty() {
                    b.brief = a.brief.clone();
                }
                b.may_memory = a.may_memory;
                b.updated_at = a.updated_at.clone();
            }
            Some(_) => {}
            None => list.push(here(a)),
        }
    }
    put_setting(&tx, AGENTS_KEY, &serde_json::to_string(&list).unwrap_or_else(|_| "[]".into()))?;
    put_setting(&tx, DEFAULT_KEY, default.as_deref().unwrap_or(""))?;
    for (id, turns) in &server.turns {
        let have: Vec<AgentTurn> = setting(&tx, "main", &format!("{TURNS}{id}")).and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default();
        put_setting(&tx, &format!("{TURNS}{id}"), &serde_json::to_string(&union_turns(have, turns.clone())).unwrap_or_default())?;
    }
    for (id, skills) in &server.agents.skills {
        let have: Vec<AgentSkill> = setting(&tx, "main", &format!("{SKILLS}{id}")).and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default();
        put_setting(&tx, &format!("{SKILLS}{id}"), &serde_json::to_string(&union_skills(have, skills.clone())).unwrap_or_default())?;
    }
    if !server.knowledge.is_empty() {
        let mut notes: HashMap<String, Vec<String>> = setting(&tx, "main", SITE_NOTES_KEY).and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default();
        let mut learned = server.knowledge.clone();
        learned.sort_by(|a, b| a.at.cmp(&b.at));
        for l in learned {
            add_site_lines(&mut notes, &l.site, vec![l.text]);
        }
        put_setting(&tx, SITE_NOTES_KEY, &serde_json::to_string(&notes).unwrap_or_default())?;
    }
    if !server.routines.is_empty() {
        let have: Vec<Value> = setting(&tx, "main", ROUTINES_KEY).and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default();
        put_setting(&tx, ROUTINES_KEY, &serde_json::to_string(&union_routines(have, server.routines.clone())).unwrap_or_default())?;
    }

    // This app's own rows. Captures first, so a to-do keeps the capture it
    // came from under its new id; then every table by its spec.
    let mut added = Vec::new();
    let mut maps = Maps::default();
    if has_mine {
        added = carry_events(&tx, &mut maps)?;
        let joined = same_by_identity(&tx, &mut maps)?;
        for spec in SPECS {
            carry_table(&tx, spec, &mut maps)?;
        }
        settle_threads(&tx, &maps)?;
        let pending = people_pending(&tx, &maps, joined)?;
        if !pending.is_empty() {
            put_setting(&tx, PEOPLE_KEY, &serde_json::to_string(&pending).unwrap_or_default())?;
        }
    }
    signed_in_again(&tx, has_mine, passwords)?;
    // No account here: the session stays with Smart Jelly.
    tx.execute("DELETE FROM main.settings WHERE key IN (?1, ?2, ?3)", params![FROM_SERVER, crate::signin::SESSION_TOKEN_SETTING, crate::signin::SESSION_EMAIL_SETTING])?;
    let todos: i64 = tx.query_row("SELECT count(*) FROM main.tasks WHERE status = 'open'", [], |r| r.get(0)).unwrap_or(0);
    tx.commit()?;
    Ok((Done { ok: true, at: crate::jobs::now_ms() as i64, todos: todos.max(0) as usize, agents: list.len(), agents_stayed: server.skipped }, added))
}

fn copy_ids(conn: &Connection, added: &[(i64, i64)]) -> rusqlite::Result<()> {
    conn.execute_batch("CREATE TEMP TABLE IF NOT EXISTS vmap (old INTEGER PRIMARY KEY, new INTEGER NOT NULL); DELETE FROM temp.vmap;")?;
    let mut st = conn.prepare("INSERT OR REPLACE INTO temp.vmap (old, new) VALUES (?1, ?2)")?;
    for (o, n) in added {
        st.execute(params![o, n])?;
    }
    Ok(())
}

fn meta(conn: &Connection, schema: &str, key: &str) -> Option<String> {
    conn.query_row(&format!("SELECT value FROM {schema}.meta WHERE key = ?1"), [key], |r| r.get(0)).optional().ok().flatten()
}

/// This app's own captures' vectors, under their new ids, into the staged
/// index. With no index from Smart Jelly, this app's index is the start,
/// with only those rows left. With Smart Jelly's old index folder, the
/// index starts empty: its import at launch (vector_store.rs) checks the
/// new index searches as the folder did, which other rows would fail, so
/// this app's captures are embedded again instead. Gives the new ids that
/// have a vector.
fn carry_vectors(data_dir: &Path, staging: &Path, key: &[u8], added: &[(i64, i64)]) -> Result<HashSet<i64>, String> {
    let staged = staging.join(VECTORS_FILE);
    let mine = data_dir.join(VECTORS_FILE);
    let e = |e: rusqlite::Error| e.to_string();
    if !mine.is_file() || (!staged.is_file() && staging.join(LANCE).join(VECTORS_LANCE).is_dir()) {
        return Ok(HashSet::new());
    }
    let conn = if staged.is_file() {
        let conn = keyed(&staged, key).map_err(e)?;
        conn.execute("ATTACH DATABASE ?1 AS oldv KEY ?2", params![mine.to_string_lossy().to_string(), format!("x'{}'", hex(key))]).map_err(e)?;
        // Another width cannot be searched together.
        if meta(&conn, "main", "dimension") != meta(&conn, "oldv", "dimension") {
            return Ok(HashSet::new());
        }
        copy_ids(&conn, added).map_err(e)?;
        let theirs: HashSet<String> = columns(&conn, "oldv", "event_vectors").into_iter().collect();
        let cols: Vec<String> = columns(&conn, "main", "event_vectors").into_iter().filter(|c| c != "id" && theirs.contains(c)).collect();
        conn.execute(
            &format!(
                "INSERT OR IGNORE INTO main.event_vectors (id, {}) SELECT vmap.new, {} FROM oldv.event_vectors v JOIN temp.vmap ON vmap.old = v.id",
                cols.iter().map(|c| format!("\"{c}\"")).collect::<Vec<_>>().join(", "),
                cols.iter().map(|c| format!("v.\"{c}\"")).collect::<Vec<_>>().join(", ")
            ),
            [],
        )
        .map_err(e)?;
        conn
    } else {
        copy_db(&mine, &staged).map_err(|f| format!("{f:?}"))?;
        let conn = keyed(&staged, key).map_err(e)?;
        copy_ids(&conn, added).map_err(e)?;
        // What pointed at this app's own rows goes, and is indexed again;
        // Smart Jelly's old folder is imported afresh.
        conn.execute_batch(
            "DELETE FROM question_vectors;
             DELETE FROM import_skip;
             DELETE FROM meta WHERE key IN ('legacy_import', 'legacy_read_failures');
             DELETE FROM event_vectors WHERE id NOT IN (SELECT old FROM temp.vmap);
             UPDATE event_vectors SET id = -id;
             UPDATE event_vectors SET id = (SELECT new FROM temp.vmap WHERE old = -event_vectors.id);",
        )
        .map_err(e)?;
        conn
    };
    let ids: HashSet<i64> = conn
        .prepare("SELECT id FROM main.event_vectors WHERE id IN (SELECT new FROM temp.vmap)")
        .and_then(|mut st| st.query_map([], |r| r.get(0)).map(|it| it.filter_map(Result::ok).collect()))
        .map_err(e)?;
    Ok(ids)
}

/// Captures with no vector are embedded again: the last week now, older
/// ones as a search touches them (lib.rs does the same for an empty index).
fn queue_embedding(conn: &Connection, added: &[(i64, i64)], with_vectors: &HashSet<i64>, smart_jelly_had_index: bool) -> rusqlite::Result<()> {
    if !columns(conn, "main", "events").iter().any(|c| c == "embedded_at") {
        return Ok(());
    }
    let tx = conn.unchecked_transaction()?;
    copy_ids(&tx, added)?;
    tx.execute_batch("CREATE TEMP TABLE IF NOT EXISTS has_vec (id INTEGER PRIMARY KEY); DELETE FROM temp.has_vec;")?;
    {
        let mut st = tx.prepare("INSERT OR IGNORE INTO temp.has_vec (id) VALUES (?1)")?;
        for id in with_vectors {
            st.execute([id])?;
        }
    }
    if smart_jelly_had_index {
        tx.execute("UPDATE main.events SET embedded_at = NULL WHERE id IN (SELECT new FROM temp.vmap) AND id NOT IN (SELECT id FROM temp.has_vec)", [])?;
    } else {
        tx.execute("UPDATE main.events SET embedded_at = NULL WHERE id NOT IN (SELECT id FROM temp.has_vec)", [])?;
    }
    let now = crate::jobs::now_ms() as i64;
    let ids: Vec<i64> = tx
        .prepare("SELECT id FROM main.events WHERE embedded_at IS NULL AND ts_utc >= ?1")?
        .query_map([now - 7 * 86_400_000], |r| r.get(0))?
        .filter_map(Result::ok)
        .collect();
    {
        let mut st = tx.prepare(
            "INSERT INTO main.jobs (kind, payload, status, attempts, run_after, priority, created_at, updated_at)
             SELECT ?1, ?2, 'queued', 0, ?3, 0, ?3, ?3
             WHERE NOT EXISTS (SELECT 1 FROM main.jobs WHERE kind = ?1 AND payload = ?2 AND status = 'queued')",
        )?;
        for id in ids {
            st.execute(params![crate::jobs::KIND_EMBED_EVENT, serde_json::json!({ "event_id": id }).to_string(), now])?;
        }
    }
    tx.commit()
}

/// Everything the swap needs, merged into the staged files.
fn merge(data_dir: &Path, staging: &Path, key: &[u8], passwords: Option<&HashSet<String>>) -> Result<Done, String> {
    let mine = data_dir.join(DB_FILE);
    let has_mine = mine.is_file();
    let mut conn = keyed(&staging.join(DB_FILE), key).map_err(|e| format!("the staged copy: {e}"))?;
    if has_mine {
        conn.execute("ATTACH DATABASE ?1 AS mine KEY ?2", params![mine.to_string_lossy().to_string(), format!("x'{}'", hex(key))]).map_err(|e| format!("this app's database: {e}"))?;
    }
    let (done, added) = merge_db(&mut conn, has_mine, passwords).map_err(|e| format!("merge: {e}"))?;
    if has_mine {
        let _ = conn.execute("DETACH DATABASE mine", []);
    }
    let had_index = staging.join(VECTORS_FILE).is_file() || staging.join(LANCE).join(VECTORS_LANCE).is_dir();
    let with_vectors = carry_vectors(data_dir, staging, key, &added).unwrap_or_else(|e| {
        println!("[bring-over] this app's vectors are made again: {e}");
        HashSet::new()
    });
    queue_embedding(&conn, &added, &with_vectors, had_index).map_err(|e| format!("embedding: {e}"))?;
    Ok(done)
}

#[cfg(test)]
thread_local! {
    /// A test's step to fail at, to prove everything goes back.
    static FAIL_AT: std::cell::Cell<Option<&'static str>> = const { std::cell::Cell::new(None) };
}

fn step(_name: &'static str) -> Result<(), String> {
    #[cfg(test)]
    if FAIL_AT.with(|f| f.get()) == Some(_name) {
        return Err(format!("test failure at {_name}"));
    }
    Ok(())
}

/// The staged files take the place of this app's, the old ones kept beside
/// them with the date. Each rename is journaled first; on Err every one is
/// put back.
/// Each file this app does not have yet, into its place, journaled.
fn move_missing(s: &Sides, j: &mut Journal, from: &Path, to: &Path) -> Result<(), String> {
    if !from.is_dir() {
        return Ok(());
    }
    make_dir(s, j, to)?;
    for e in std::fs::read_dir(from).map_err(|e| e.to_string())?.flatten() {
        let dst = to.join(e.file_name());
        if e.path().is_dir() {
            move_missing(s, j, &e.path(), &dst)?;
        } else if !dst.exists() {
            rename(s, j, &e.path(), &dst)?;
        }
    }
    Ok(())
}

/// Only the newest kept-aside set stays: older ones hold nothing the newer
/// one lacks (owner, 2026-12-11).
fn drop_older_backups(data_dir: &Path, stamp: &str) {
    for e in std::fs::read_dir(data_dir).into_iter().flatten().flatten() {
        let name = e.file_name().to_string_lossy().to_string();
        if name.contains(".before-bring-over-") && !name.contains(stamp) {
            let _ = if e.path().is_dir() { std::fs::remove_dir_all(e.path()) } else { std::fs::remove_file(e.path()) };
        }
    }
}

fn swap(s: &Sides, v: &dyn Vault, data_dir: &Path, staging: &Path) -> Result<String, String> {
    let s = &journal_sides(s, data_dir);
    let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S").to_string();
    let mut j = Journal::default();
    write_journal(s, &j)?;
    let run = |j: &mut Journal| -> Result<(), String> {
        for (name, aside) in [(DB_FILE, format!("jellysync.before-bring-over-{stamp}.db")), (VECTORS_FILE, format!("vectors.before-bring-over-{stamp}.db"))] {
            for ext in ["", "-wal", "-shm"] {
                let p = data_dir.join(format!("{name}{ext}"));
                if p.exists() {
                    rename(s, j, &p, &data_dir.join(format!("{aside}{ext}")))?;
                }
            }
        }
        step("aside")?;
        for name in [DB_FILE, VECTORS_FILE] {
            for ext in ["", "-wal", "-shm"] {
                let p = staging.join(format!("{name}{ext}"));
                if p.exists() {
                    rename(s, j, &p, &data_dir.join(format!("{name}{ext}")))?;
                }
            }
        }
        let lance = staging.join(LANCE).join(VECTORS_LANCE);
        if lance.is_dir() {
            if data_dir.join(VECTORS_LANCE).exists() {
                rename(s, j, &data_dir.join(VECTORS_LANCE), &data_dir.join(format!("vectors.before-bring-over-{stamp}.lance")))?;
            }
            rename(s, j, &lance, &data_dir.join(VECTORS_LANCE))?;
        }
        for dir in [FILES, CODING] {
            move_missing(s, j, &staging.join(dir), &data_dir.join(dir))?;
        }
        step("swapped")?;
        Ok(())
    };
    match run(&mut j) {
        Ok(()) => {
            let _ = std::fs::remove_file(s.open_base.join(crate::carry_from_pro::JOURNAL));
            Ok(stamp)
        }
        Err(e) => {
            undo(s, v, &j);
            Err(e)
        }
    }
}

fn write_result(data_dir: &Path, done: &Done) {
    let _ = std::fs::write(data_dir.join(RESULT), serde_json::to_string(done).unwrap_or_default());
}

fn give_up(data_dir: &Path, staging: &Path) {
    write_result(data_dir, &Done { ok: false, at: crate::jobs::now_ms() as i64, ..Default::default() });
    let _ = std::fs::remove_dir_all(staging);
}

/// The merge and the swap, once a staged copy is ready. On Err this app's
/// files are as they were, and the staged copy is gone.
pub(crate) fn apply_at(s: &Sides, v: &dyn Vault, data_dir: &Path, key: &[u8]) -> Result<Done, String> {
    let staging = data_dir.join(DIR);
    let tries = std::fs::read_to_string(staging.join(ATTEMPTS)).ok().and_then(|t| t.trim().parse::<u32>().ok()).unwrap_or(0) + 1;
    let _ = std::fs::write(staging.join(ATTEMPTS), tries.to_string());
    if tries > TRIES {
        give_up(data_dir, &staging);
        return Err("the merge stopped the app before; left as it was".into());
    }
    // Which saved logins this app holds a password for: names only, so
    // macOS asks nothing.
    let local = format!("{}:", crate::accounts::LOCAL);
    let passwords: Option<HashSet<String>> = v.list(&s.logins_service).ok().map(|all| all.into_iter().filter_map(|a| a.strip_prefix(&local).map(str::to_string)).collect());
    let merged = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| merge(data_dir, &staging, key, passwords.as_ref()))).unwrap_or_else(|_| Err("the merge stopped".into()));
    let done = match merged.and_then(|d| swap(s, v, data_dir, &staging).map(|stamp| (d, stamp))) {
        Ok(d) => d,
        Err(e) => {
            give_up(data_dir, &staging);
            return Err(e);
        }
    };
    let (done, stamp) = done;
    drop_older_backups(data_dir, &stamp);
    write_result(data_dir, &done);
    let _ = std::fs::remove_dir_all(&staging);
    Ok(done)
}

/// A swap cut short by a crash is put back first; then a staged copy is
/// merged and takes this app's place. None when there was none.
pub(crate) fn start_at(s: &Sides, v: &dyn Vault, data_dir: &Path, key: impl FnOnce() -> Vec<u8>) -> Option<Result<Done, String>> {
    if crate::carry_from_pro::recover_at(&journal_sides(s, data_dir), v) {
        println!("[bring-over] a copy that did not finish was put back");
    }
    if !data_dir.join(DIR).join(READY).exists() {
        return None;
    }
    Some(apply_at(s, v, data_dir, &key()))
}

/// At launch in the open build, before the database opens.
pub fn at_start() {
    if !crate::own_ai::open_build() {
        return;
    }
    match start_at(&Sides::from_open(), &RealVault, &crate::accounts::data_dir(), crate::keychain::get_or_create_db_key) {
        Some(Ok(d)) => println!("[bring-over] Smart Jelly's data is here: {} open to-dos, {} agents", d.todos, d.agents),
        Some(Err(e)) => println!("[bring-over] {e}; this app is as it was"),
        None => {}
    }
}

// ---- after the start: who is the same person ----------------------------------------------

/// What `settle_people` did.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct Settled {
    /// Made one by identity in the merge.
    pub merged: usize,
    pub asked: usize,
}

/// The people this app brought, settled with Smart Jelly's through the
/// app's own paths (those one by identity already are, `same_by_identity`):
/// every other one is compared by the model with the
/// look-alikes resolution would gather (`same_person`), and a single
/// "same" is merged on the five-minute tick (resolution.rs
/// `judge_in_background`). Then what is built from them is made again:
/// each one's open to-dos, the world view of the threads that took this
/// app's messages, the world, the profile and the portrait.
/// `judge` is resolution's own; with no AI to ask, the comparisons wait
/// for a start that has one.
pub(crate) fn settle_people(storage: &Storage, ai: bool, judge: &mut dyn FnMut(String, String, String, Vec<(String, String, String)>)) -> Settled {
    let Some(p) = Some(storage.get_string_setting(PEOPLE_KEY, "")).filter(|s| !s.is_empty()).and_then(|s| serde_json::from_str::<People>(&s).ok()) else {
        return Settled::default();
    };
    let mut done = Settled::default();
    let mut touched: Vec<String> = Vec::new();
    for (keep, _) in &p.merge {
        done.merged += 1;
        touched.push(keep.clone());
    }
    let exists = |id: &str| storage.with_conn(|c| c.query_row("SELECT display_name FROM people WHERE id = ?1", [id], |r| r.get::<_, String>(0)).ok());
    let mine: HashSet<&String> = p.judge.iter().collect();
    if ai {
        let known: Vec<(String, String)> = storage.with_conn(|c| {
            c.prepare("SELECT id, display_name FROM people")
                .and_then(|mut st| st.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).map(|it| it.filter_map(Result::ok).collect()))
                .unwrap_or_default()
        });
        for id in &p.judge {
            let Some(name) = exists(id) else { continue };
            let app = storage.with_conn(|c| c.query_row("SELECT app_name FROM person_aliases WHERE person_id = ?1 LIMIT 1", [id], |r| r.get::<_, String>(0)).unwrap_or_default());
            let look_alikes: Vec<(String, String, String)> = known
                .iter()
                .filter(|(k, n)| !mine.contains(k) && crate::resolution::same_person(n, &name))
                .map(|(k, n)| (k.clone(), n.clone(), if crate::resolution::people_context_enabled() { storage.people_context_for(k).unwrap_or_default() } else { String::new() }))
                .collect();
            if !look_alikes.is_empty() {
                done.asked += 1;
                judge(id.clone(), name, app, look_alikes);
            }
        }
    }
    for id in touched.iter().chain(p.judge.iter()) {
        if exists(id).is_some() {
            crate::resolution::enqueue_person_resolution(storage, id);
        }
    }
    for t in &p.threads {
        storage.enqueue_job_debounced(crate::jobs::KIND_WORLD_DIGEST, &serde_json::json!({ "conversation_id": t }), None);
    }
    for kind in [crate::jobs::KIND_RECONCILE_WORLD, crate::jobs::KIND_REFRESH_PROFILE, crate::jobs::KIND_REFRESH_PORTRAIT] {
        if !storage.has_queued_job(kind, "{}") {
            storage.enqueue_job(kind, &serde_json::json!({}), None);
        }
    }
    // The comparisons wait for an AI; the rest is done.
    let left = People { judge: if ai { Vec::new() } else { p.judge.clone() }, ..Default::default() };
    if left.is_empty() {
        storage.set_string_setting(PEOPLE_KEY, "");
    } else {
        storage.set_string_setting(PEOPLE_KEY, &serde_json::to_string(&left).unwrap_or_default());
    }
    done
}

/// After setup in the open build: the people a copy brought are settled,
/// once the app is up, off the main thread.
pub fn after_start(app: AppHandle) {
    if !crate::own_ai::open_build() {
        return;
    }
    std::thread::spawn(move || {
        use tauri::Manager;
        // Startup first: the AI and the job worker are ready by then.
        std::thread::sleep(std::time::Duration::from_secs(30));
        let storage = app.state::<Storage>();
        let done = settle_people(&storage, crate::deliberation::is_available(), &mut |id, name, from, look_alikes| {
            crate::resolution::judge_in_background(Some(id), name, from, look_alikes);
            // One comparison at a time, not a burst.
            std::thread::sleep(std::time::Duration::from_secs(2));
        });
        if done != Settled::default() {
            println!("[bring-over] people: {} merged as the same, {} for the model to compare", done.merged, done.asked);
        }
    });
}

// ---- Settings ------------------------------------------------------------------------------

/// The line under the Settings row about the last copy.
fn last_words(data_dir: &Path) -> Option<String> {
    let done: Done = serde_json::from_str(&std::fs::read_to_string(data_dir.join(RESULT)).ok()?).ok()?;
    if !done.ok {
        return Some(LAST_FAILED.into());
    }
    let when = chrono::DateTime::from_timestamp_millis(done.at)?.with_timezone(&chrono::Local).format("%-d %B").to_string();
    let mut line = format!("Last brought over on {when}. {}", crate::carry_on::summary_words(done.todos, done.agents, 0));
    if done.agents_stayed {
        line = format!("{line} {AGENTS_STAYED}");
    }
    Some(line)
}

#[derive(Serialize, Debug)]
pub struct BringOverCheck {
    /// macOS asks before Smart Jelly's key is shared.
    pub mac: bool,
    /// How the last copy went, when there was one.
    pub last: Option<String>,
}

/// Settings › Import memory shows "Bring over from Smart Jelly" in the
/// open build when Smart Jelly's data is on this computer. Reads files only.
#[tauri::command(async)]
pub fn bring_over_check() -> Option<BringOverCheck> {
    if !crate::own_ai::open_build() {
        return None;
    }
    pro_data(&Sides::from_open().pro_base)?;
    Some(BringOverCheck { mac: cfg!(target_os = "macos"), last: last_words(&crate::accounts::data_dir()) })
}

fn words(f: Failure) -> String {
    match f {
        Failure::Running => QUIT_FIRST.to_string(),
        Failure::Failed(e) => {
            println!("[bring-over] {e}; nothing was changed");
            if e.starts_with(REFUSED_MARK) { KEY_REFUSED } else { DIDNT_WORK }.to_string()
        }
    }
}

async fn stage(report: std::sync::Arc<dyn Fn(Progress) + Send + Sync>) -> Result<(), Failure> {
    let data_dir = crate::accounts::data_dir();
    let dd = data_dir.clone();
    let r = report.clone();
    let snap = tauri::async_runtime::spawn_blocking(move || {
        let key = crate::keychain::get_or_create_db_key();
        snapshot(&Sides::from_open(), &RealVault, &held_elsewhere, &dd, &key, &*r)
    })
    .await
    .map_err(|_| Failure::Failed("the copy stopped".into()))?;
    let staging = data_dir.join(DIR);
    let p = match snap {
        Ok(p) => p,
        Err(f) => {
            let _ = std::fs::remove_dir_all(&staging);
            return Err(f);
        }
    };
    // No database is held while the server is read.
    let server = match fetch_server(&p, &*report).await {
        Ok(s) => s,
        Err(e) => {
            let _ = std::fs::remove_dir_all(&staging);
            return Err(Failure::Failed(format!("the agents could not be read: {e}")));
        }
    };
    let r = report.clone();
    let done = tauri::async_runtime::spawn_blocking(move || {
        let key = crate::keychain::get_or_create_db_key();
        finish(&data_dir, &server, &key, &*r)
    })
    .await
    .map_err(|_| Failure::Failed("the copy stopped".into()))?;
    if done.is_err() {
        let _ = std::fs::remove_dir_all(&staging);
    }
    done
}

/// "Bring over": the copy is staged, then the app restarts, and the merge
/// runs before anything opens the database. Waits on the Keychain's
/// prompts and on the server; this app's database is not held meanwhile.
#[tauri::command]
pub async fn bring_over_start(app: AppHandle) -> Result<(), String> {
    if !crate::own_ai::open_build() || pro_data(&Sides::from_open().pro_base).is_none() {
        return Err(DIDNT_WORK.into());
    }
    if BUSY.swap(true, Ordering::SeqCst) {
        return Err(DIDNT_WORK.into());
    }
    use tauri::Emitter;
    let to = app.clone();
    let r = stage(std::sync::Arc::new(move |p: Progress| {
        let _ = to.emit("bring-over-progress", p);
    }))
    .await;
    BUSY.store(false, Ordering::SeqCst);
    r.map_err(words)?;
    println!("[bring-over] Smart Jelly's copy is staged; restarting to bring it in");
    app.restart();
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::carry_on::fake::FakeVault;
    use crate::storage::Storage;
    use crate::vector_store::VectorStore;

    const PRO_KEY: [u8; 32] = [5u8; 32];
    const OPEN_KEY: [u8; 32] = [7u8; 32];
    const PRO_SVC: &str = "test.sj";
    const OPEN_SVC: &str = "test.sj.open";
    const LOGINS_SVC: &str = "test.sj.logins";
    const DIM: usize = 16;

    fn sides() -> Sides {
        let root = std::env::temp_dir().join(format!("sj-bring-{}", uuid::Uuid::new_v4()));
        Sides {
            open_base: root.join("Smart Jelly-open"),
            pro_base: root.join("Smart Jelly"),
            open_service: OPEN_SVC.into(),
            pro_service: PRO_SVC.into(),
            logins_service: LOGINS_SVC.into(),
            pro_env: None,
        }
    }

    fn cleanup(s: &Sides) {
        let _ = std::fs::remove_dir_all(s.pro_base.parent().unwrap());
    }

    fn data_dir(s: &Sides) -> PathBuf {
        s.open_base.join("accounts").join(crate::accounts::LOCAL)
    }

    fn vector(i: i64) -> Vec<f32> {
        (0..DIM).map(|j| ((i * 31 + j as i64) % 7) as f32 - 3.0).collect()
    }

    fn agent(id: &str, name: &str, brief: &str, updated: &str) -> Agent {
        Agent {
            id: id.into(), name: name.into(), mark: "#346FEE".into(), may_google: true, may_inbox: true, may_card: false, may_memory: true,
            agent_email: Some("agent@example.com".into()), state: "waiting".into(), last_line: None, last_at: None, created_at: "2026-12-01T00:00:00Z".into(), updated_at: updated.into(), brief: brief.into(),
        }
    }

    fn turn(id: &str, text: &str, at: &str) -> AgentTurn {
        AgentTurn { id: id.into(), role: "agent".into(), text: text.into(), chips: None, card: None, image: None, step: None, mark: None, ack: None, at: at.into() }
    }

    fn skill(id: &str, title: &str, updated: &str) -> AgentSkill {
        AgentSkill { id: id.into(), title: title.into(), when: String::new(), sites: Vec::new(), version: 1, runs: 1, updated_at: updated.into(), text: format!("## The route\n1. {title}."), used_by: Vec::new(), derived_from: None }
    }

    fn event(st: &Storage, content: &str, hash: &str) -> i64 {
        st.with_conn(|c| {
            c.execute(
                "INSERT INTO events (ts_utc, app_name, source_type, content, content_hash, char_count) VALUES (?1, 'Mail', 'ax', ?2, ?3, 10)",
                params![crate::jobs::now_ms() as i64, content, hash],
            )
            .unwrap();
            c.last_insert_rowid()
        })
    }

    /// Smart Jelly as the owner's is: the first account, in its own folder,
    /// with a write-ahead log, an index and a saved login.
    fn smart_jelly(s: &Sides, v: &FakeVault) -> PathBuf {
        smart_jelly_with(s, v, false)
    }

    /// `lance`: its index still the old unencrypted folder, as the owner's
    /// is (it last ran before 2026-12-03's encrypted index).
    fn smart_jelly_with(s: &Sides, v: &FakeVault, lance: bool) -> PathBuf {
        let dir = s.pro_base.clone();
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("accounts.json"), r#"{"me@example.com":"first"}"#).unwrap();
        let st = Storage::open_file_for_tests(&dir.join(DB_FILE), &PRO_KEY);
        st.insert_task("Send Sindhu the deck", None, None, "Mail", None, "deck", None, None, "high", None);
        st.insert_jelly_note("Ideas", "launch on Monday", "typed", None);
        let e = event(&st, "Sindhu wants the deck", "h-pro");
        assert_eq!(e, 1);
        st.with_conn(|c| {
            c.execute("INSERT INTO saved_logins (id, site, username, created_at) VALUES ('l1', 'example.com', 'me', 1)", []).unwrap();
        });
        st.set_string_setting("agent_turns_srv-writer", &serde_json::to_string(&[turn("x", "Here is the draft.", "2026-12-01T00:00:00Z")]).unwrap());
        st.set_string_setting("loop_owners", r#"{"t-pro":{"agent_id":"srv-writer","agent_name":"Writer","at":1}}"#);
        st.set_string_setting("user_name", "Nishant");
        st.set_string_setting("last_task_extraction_watermark_ts", "500");
        st.set_string_setting("self_identities", "Nishant\nNC");
        st.set_string_setting("connectors", r#"[{"id":"notion","name":"Notion","url":"u","connected":true},{"id":"linear","name":"Linear","url":"u2","connected":true}]"#);
        st.set_string_setting(crate::signin::SESSION_TOKEN_SETTING, "tok");
        st.set_string_setting(crate::signin::SESSION_EMAIL_SETTING, "me@example.com");
        drop(st);
        if lance {
            let old = crate::rt::block_on(crate::vector_store::legacy_fixture::open(&dir.join(VECTORS_LANCE), DIM));
            crate::rt::block_on(old.add_events(&[(e, vector(e))], DIM));
        } else {
            let index = crate::rt::block_on(VectorStore::open_in(&dir, DIM, &PRO_KEY));
            crate::rt::block_on(index.upsert_many(&[(e, vector(e))])).unwrap();
        }
        v.put(PRO_SVC, "db-encryption-key", &PRO_KEY);
        v.put(LOGINS_SVC, "first:l1", b"secret");
        dir
    }

    struct Mine {
        jelly: String,
        researcher: String,
        event: i64,
    }

    /// The open app with work of its own since it started.
    fn open_app(s: &Sides) -> Mine {
        let dd = data_dir(s);
        std::fs::create_dir_all(&dd).unwrap();
        let st = Storage::open_file_for_tests(&dd.join(DB_FILE), &OPEN_KEY);
        let jelly = crate::local_agents::list(&st)[0].id.clone();
        let researcher = crate::local_agents::create(&st, "Researcher", "#346FEE", "Finds things.", true).id;
        crate::agents::save_turns(&st, &jelly, &[turn("open-1", "Found the flights.", "2026-12-05T00:00:00Z")]);
        st.set_string_setting(&format!("{SKILLS}{researcher}"), &serde_json::to_string(&[skill("k1", "Flight search", "2026-12-06T00:00:00Z")]).unwrap());
        crate::agent_tools::set_notes(&st, &researcher, &["Use the Pune office address".to_string()]);
        st.set_string_setting(SITE_NOTES_KEY, r#"{"example.com":["Sign in is at /signin"]}"#);
        st.set_string_setting("own_ai_model", "their-model");
        st.set_string_setting("user_name", "Nishant K");
        st.set_string_setting("last_task_extraction_watermark_ts", "20");
        st.set_string_setting("self_identities", "Nishant");
        st.set_string_setting("connectors", r#"[{"id":"notion","name":"Notion (mine)","url":"u","connected":true}]"#);
        st.set_string_setting("loop_owners", r#"{"t-open":{"agent_id":"x","agent_name":"Researcher","at":2}}"#);
        let mine = event(&st, "Rohit sent the contract", "h-open");
        // The same capture Smart Jelly has: not added twice.
        event(&st, "Sindhu wants the deck", "h-pro");
        st.insert_task("Book the flight to Pune", Some(mine), None, "Mail", None, "flight", None, None, "high", None);
        st.insert_jelly_note("Trip", "Pune on the 20th", "typed", None);
        drop(st);
        let index = crate::rt::block_on(VectorStore::open_in(&dd, DIM, &OPEN_KEY));
        crate::rt::block_on(index.upsert_many(&[(mine, vector(mine + 3))])).unwrap();
        drop(index);
        Mine { jelly, researcher, event: mine }
    }

    fn server() -> FromServer {
        FromServer {
            agents: AccountAgents {
                agents: vec![agent("srv-jelly", "Jelly", "Your chief of staff.", "2026-12-01T00:00:00Z"), agent("srv-writer", "Writer", "Writes launch posts.", "2026-12-01T00:00:00Z")],
                default_id: Some("srv-jelly".into()),
                skills: BTreeMap::from([("srv-writer".to_string(), vec![skill("s1", "Launch posts", "2026-12-01T10:00:00Z")])]),
            },
            turns: BTreeMap::from([
                ("srv-writer".to_string(), vec![turn("x", "Here is the final draft.", "2026-12-01T00:00:00Z"), turn("y", "Posted it?", "2026-12-02T00:00:00Z")]),
                ("srv-jelly".to_string(), vec![turn("z", "Gave the post to Writer.", "2026-12-01T05:00:00Z")]),
            ]),
            routines: vec![serde_json::json!({"agent_id": "srv-writer", "id": "r1", "label": "Weekly post", "goal": "Post the week's news"})],
            knowledge: vec![Learned { site: "https://www.linkedin.com/feed".into(), text: "Post after 9am".into(), at: "2026-12-01T00:00:00Z".into() }],
            files: vec![LibraryFile { agent_id: "srv-writer".into(), name: "draft.txt".into(), bytes: b"hello".to_vec() }],
            skipped: false,
        }
    }

    fn free(_: &Path) -> bool {
        false
    }

    fn quiet(_: Progress) {}

    fn bring(s: &Sides, v: &dyn Vault) -> Result<Done, String> {
        let dd = data_dir(s);
        snapshot(s, v, &free, &dd, &OPEN_KEY, &quiet).map_err(|f| format!("{f:?}"))?;
        finish(&dd, &server(), &OPEN_KEY, &quiet).map_err(|f| format!("{f:?}"))?;
        apply_at(s, v, &dd, &OPEN_KEY)
    }

    fn files_under(dir: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
        let mut out = BTreeMap::new();
        let mut stack = vec![dir.to_path_buf()];
        while let Some(d) = stack.pop() {
            for e in std::fs::read_dir(&d).into_iter().flatten().flatten() {
                let p = e.path();
                if p.is_dir() {
                    stack.push(p);
                } else {
                    out.insert(p.strip_prefix(dir).unwrap().to_path_buf(), std::fs::read(&p).unwrap());
                }
            }
        }
        out
    }

    fn count(st: &Storage, sql: &str) -> i64 {
        st.with_conn(|c| c.query_row(sql, [], |r| r.get(0)).unwrap())
    }

    #[test]
    fn a_copy_brings_smart_jelly_in_and_keeps_what_this_app_did() {
        let s = sides();
        let v = FakeVault::default();
        smart_jelly(&s, &v);
        let mine = open_app(&s);
        let dd = data_dir(&s);
        let pro_before = files_under(&s.pro_base);
        let pro_keys: Vec<_> = v.all().into_iter().filter(|((svc, a), _)| svc == PRO_SVC || a.starts_with("first:")).collect();

        let done = bring(&s, &v).unwrap();
        assert!(done.ok);
        // Smart Jelly as it was: not a byte, not a key.
        assert_eq!(files_under(&s.pro_base), pro_before, "nothing is written into Smart Jelly's folder");
        for (k, val) in &pro_keys {
            assert_eq!(v.all().get(k), Some(val));
        }
        assert!(!dd.join(DIR).exists() && !dd.join(crate::carry_from_pro::JOURNAL).exists());
        assert!(!s.open_base.join(crate::carry_from_pro::JOURNAL).exists(), "Smart Jelly never reads a copy as a move");
        assert!(std::fs::read_dir(&dd).unwrap().flatten().any(|e| e.file_name().to_string_lossy().starts_with("jellysync.before-bring-over-")), "the old database is kept beside it");

        let st = Storage::open_file_for_tests(&dd.join(DB_FILE), &OPEN_KEY);
        let todos: Vec<String> = st.list_tasks().into_iter().map(|t| t.description).collect();
        assert!(todos.contains(&"Send Sindhu the deck".to_string()) && todos.contains(&"Book the flight to Pune".to_string()), "{todos:?}");
        let notes: Vec<String> = st.list_jelly_notes(10).into_iter().map(|n| n.title).collect();
        assert!(notes.contains(&"Ideas".to_string()) && notes.contains(&"Trip".to_string()));
        // This app's capture, under a new id, still found by its words and
        // still the one its to-do came from; the same capture is there once.
        assert_eq!(count(&st, "SELECT count(*) FROM events"), 2);
        let found = st.search_events("Rohit", 5);
        assert_eq!(found.len(), 1);
        let new_id = found[0].id;
        assert_ne!(new_id, mine.event);
        assert_eq!(count(&st, "SELECT source_event_id FROM tasks WHERE description = 'Book the flight to Pune'"), new_id);
        // Settings: Smart Jelly's memory, this app's own choices.
        assert_eq!(st.get_string_setting("user_name", ""), "Nishant K", "a choice: this app's, the newer one");
        assert_eq!(st.get_string_setting("last_task_extraction_watermark_ts", ""), "500", "a bookmark into Smart Jelly's rows");
        assert_eq!(st.get_string_setting("self_identities", ""), "Nishant\nNC");
        let apps: Vec<Value> = serde_json::from_str(&st.get_string_setting("connectors", "[]")).unwrap();
        assert_eq!(apps.iter().map(|c| c["name"].as_str().unwrap()).collect::<Vec<_>>(), vec!["Notion (mine)", "Linear"]);
        assert_eq!(st.get_string_setting("own_ai_model", ""), "their-model");
        let owners: serde_json::Map<String, Value> = serde_json::from_str(&st.get_string_setting("loop_owners", "{}")).unwrap();
        assert!(owners.contains_key("t-pro") && owners.contains_key("t-open"));
        assert!(st.get_string_setting(crate::signin::SESSION_TOKEN_SETTING, "").is_empty(), "the session is never copied");
        assert!(st.get_string_setting(FROM_SERVER, "").is_empty());
        // Agents: this app's, and the account's writer; one Jelly, this app's.
        let ids: Vec<String> = crate::local_agents::kept(&st).into_iter().map(|a| a.id).collect();
        assert_eq!(ids, vec![mine.jelly.clone(), mine.researcher.clone(), "srv-writer".to_string()]);
        assert_eq!(crate::local_agents::default_id(&st).as_deref(), Some(mine.jelly.as_str()));
        let w = crate::local_agents::kept(&st).into_iter().find(|a| a.id == "srv-writer").unwrap();
        assert!(!w.may_inbox && w.agent_email.is_none() && w.state == "idle");
        let jelly_turns: Vec<String> = crate::agents::kept_turns(&st, &mine.jelly).into_iter().map(|t| t.id).collect();
        assert_eq!(jelly_turns, vec!["z".to_string(), "open-1".to_string()], "the account's Jelly's chat is this Jelly's");
        let writer: Vec<(String, String)> = crate::agents::kept_turns(&st, "srv-writer").into_iter().map(|t| (t.id, t.text)).collect();
        assert_eq!(writer, vec![("x".into(), "Here is the final draft.".into()), ("y".into(), "Posted it?".into())]);
        assert_eq!(crate::local_skills::of(&st, "srv-writer")[0].title, "Launch posts");
        assert_eq!(crate::local_skills::of(&st, &mine.researcher)[0].title, "Flight search");
        assert_eq!(crate::agent_tools::notes(&st, &mine.researcher), vec!["Use the Pune office address".to_string()]);
        let sites: HashMap<String, Vec<String>> = serde_json::from_str(&st.get_string_setting(SITE_NOTES_KEY, "{}")).unwrap();
        assert_eq!(sites.get("linkedin.com"), Some(&vec!["Post after 9am".to_string()]));
        assert_eq!(sites.get("example.com"), Some(&vec!["Sign in is at /signin".to_string()]));
        let routines: Vec<Value> = serde_json::from_str(&st.get_string_setting(ROUTINES_KEY, "[]")).unwrap();
        assert_eq!(routines.len(), 1);
        assert_eq!(std::fs::read(dd.join(FILES).join("srv-writer").join("draft.txt")).unwrap(), b"hello");
        // The saved login, with its password under this app's name.
        // Its password stays with Smart Jelly, so the login is added again here.
        assert_eq!(count(&st, "SELECT count(*) FROM saved_logins WHERE id = 'l1'"), 0);
        assert!(!v.all().contains_key(&(LOGINS_SVC.to_string(), "local:l1".to_string())));
        drop(st);
        // Searchable by meaning: Smart Jelly's vector and this app's, moved.
        let index = crate::rt::block_on(VectorStore::open_in(&dd, DIM, &OPEN_KEY));
        assert_eq!(crate::rt::block_on(index.row_count()), 2);
        assert_eq!(crate::rt::block_on(index.search(&vector(mine.event + 3), 1))[0].0, new_id);
        assert_eq!(crate::rt::block_on(index.search(&vector(1), 1))[0].0, 1);
        drop(index);
        assert!(last_words(&dd).unwrap().starts_with("Last brought over on "));

        // Again, later: merged again, nothing twice.
        let st = Storage::open_file_for_tests(&dd.join(DB_FILE), &OPEN_KEY);
        let before = (st.list_tasks().len(), count(&st, "SELECT count(*) FROM events"), crate::agents::kept_turns(&st, &mine.jelly).len(), crate::local_agents::kept(&st).len(), st.list_jelly_notes(10).len());
        drop(st);
        bring(&s, &v).unwrap();
        let st = Storage::open_file_for_tests(&dd.join(DB_FILE), &OPEN_KEY);
        let after = (st.list_tasks().len(), count(&st, "SELECT count(*) FROM events"), crate::agents::kept_turns(&st, &mine.jelly).len(), crate::local_agents::kept(&st).len(), st.list_jelly_notes(10).len());
        assert_eq!(after, before);
        let sites: HashMap<String, Vec<String>> = serde_json::from_str(&st.get_string_setting(SITE_NOTES_KEY, "{}")).unwrap();
        assert_eq!(sites.get("linkedin.com").map(|l| l.len()), Some(1));
        assert_eq!(st.search_events("Rohit", 5).len(), 1);
        drop(st);
        let index = crate::rt::block_on(VectorStore::open_in(&dd, DIM, &OPEN_KEY));
        assert_eq!(crate::rt::block_on(index.row_count()), 2);
        drop(index);
        assert_eq!(files_under(&s.pro_base), pro_before);
        // Only the newest set kept aside.
        let kept: Vec<String> = std::fs::read_dir(&dd).unwrap().flatten().map(|e| e.file_name().to_string_lossy().to_string()).filter(|n| n.contains(".before-bring-over-")).collect();
        assert_eq!(kept.iter().filter(|n| n.starts_with("jellysync.") && n.ends_with(".db")).count(), 1, "{kept:?}");
        assert_eq!(kept.iter().filter(|n| n.starts_with("vectors.") && n.ends_with(".db")).count(), 1, "{kept:?}");
        cleanup(&s);
    }

    /// Smart Jelly's old unencrypted index is copied as it is, and this
    /// app's own import encrypts it at launch beside this app's vectors.
    #[test]
    fn an_old_index_folder_comes_over_and_still_searches() {
        let s = sides();
        let v = FakeVault::default();
        smart_jelly_with(&s, &v, true);
        let mine = open_app(&s);
        let dd = data_dir(&s);
        let pro_before = files_under(&s.pro_base);
        bring(&s, &v).unwrap();
        assert_eq!(files_under(&s.pro_base), pro_before, "Smart Jelly's folder as it was");
        assert!(dd.join(VECTORS_LANCE).is_dir());
        let st = Storage::open_file_for_tests(&dd.join(DB_FILE), &OPEN_KEY);
        let new_id = st.search_events("Rohit", 5)[0].id;
        // This app's capture is embedded again, under its new id.
        assert_eq!(count(&st, &format!("SELECT count(*) FROM events WHERE id = {new_id} AND embedded_at IS NULL")), 1);
        let job = serde_json::json!({ "event_id": new_id }).to_string();
        assert_eq!(st.with_conn(|c| c.query_row("SELECT count(*) FROM jobs WHERE kind = ?1 AND payload = ?2 AND status = 'queued'", params![crate::jobs::KIND_EMBED_EVENT, job], |r| r.get::<_, i64>(0)).unwrap()), 1);
        drop(st);
        assert_ne!(new_id, mine.event);
        let index = crate::rt::block_on(VectorStore::open_in(&dd, DIM, &OPEN_KEY));
        assert_eq!(crate::rt::block_on(index.row_count()), 1);
        assert_eq!(crate::rt::block_on(index.search(&vector(1), 1))[0].0, 1, "Smart Jelly's capture");
        assert!(!dd.join(VECTORS_LANCE).exists(), "imported, and the clear folder removed");
        drop(index);
        cleanup(&s);
    }

    #[test]
    fn smart_jelly_running_or_a_failed_step_leaves_this_app_as_it_was() {
        for at in ["aside", "swapped"] {
            let s = sides();
            let v = FakeVault::default();
            smart_jelly(&s, &v);
            open_app(&s);
            let dd = data_dir(&s);
            assert!(matches!(snapshot(&s, &v, &|_: &Path| true, &dd, &OPEN_KEY, &quiet), Err(Failure::Running)));
            let open_before = files_under(&dd);
            let pro_before = files_under(&s.pro_base);
            FAIL_AT.with(|f| f.set(Some(at)));
            let r = bring(&s, &v);
            FAIL_AT.with(|f| f.set(None));
            assert!(r.is_err(), "{at}");
            let mut now = files_under(&dd);
            now.remove(Path::new(RESULT));
            assert_eq!(now, open_before, "{at}: this app's files as they were");
            assert_eq!(files_under(&s.pro_base), pro_before);
            assert_eq!(last_words(&dd).as_deref(), Some(LAST_FAILED));
            let st = Storage::open_file_for_tests(&dd.join(DB_FILE), &OPEN_KEY);
            assert_eq!(st.list_tasks().len(), 1, "{at}: only its own to-do");
            drop(st);
            cleanup(&s);
        }
    }

    /// People and what this app worked out about them come with new ids
    /// where they need them, every reference following; a thread both apps
    /// read is one thread. Who is the same person is then settled by the
    /// app's own paths: identity merges, the model for the rest.
    #[test]
    fn people_and_what_this_app_worked_out_come_over_and_settle() {
        let s = sides();
        let v = FakeVault::default();
        let pro = smart_jelly(&s, &v);
        let st = Storage::open_file_for_tests(&pro.join(DB_FILE), &PRO_KEY);
        st.with_conn(|c| {
            c.execute_batch(
                "INSERT INTO people (id, display_name, kind, created_at) VALUES ('h-sindhu', 'Sindhu Rao', 'person', 1), ('h-rohit', 'Rohit Sharma', 'person', 1), ('h-asha', 'Asha Iyer', 'person', 1);
                 INSERT INTO person_aliases (person_id, app_name, raw_name) VALUES ('h-sindhu', 'WhatsApp', 'Sindhu'), ('h-rohit', 'Mail', 'Rohit Sharma'), ('h-asha', 'Mail', 'Asha Iyer');
                 INSERT INTO person_identities (person_key, kind, value, source, seen_at) VALUES ('h-asha', 'email', 'asha@example.com', 'mail', 1);
                 INSERT INTO person_facts (person_id, fact_type, value, first_seen_at, last_seen_at) VALUES ('h-rohit', 'city', 'Delhi', 1, 1);
                 INSERT INTO conversations (id, app_name, thread_key, title, created_at, updated_at, last_message_at) VALUES ('c-h', 'WhatsApp', 'wa:sindhu', 'Sindhu', 1, 1, 1);
                 INSERT INTO messages (conversation_id, sender, direction, text, text_hash, ts_utc) VALUES ('c-h', 'Sindhu', 'in', 'Send the deck', 'm1', 1);
                 INSERT INTO summaries (kind, ref_id, text, started_at, ended_at, created_at) VALUES ('day', '2026-12-01', 'Launch prep', 1, 1, 1);
                 INSERT INTO world_entities (name, kind, summary, updated_at) VALUES ('Launch', 'project', 'The launch', 1);",
            )
            .unwrap();
        });
        drop(st);
        open_app(&s);
        let dd = data_dir(&s);
        let st = Storage::open_file_for_tests(&dd.join(DB_FILE), &OPEN_KEY);
        st.with_conn(|c| {
            c.execute_batch(
                "INSERT INTO people (id, display_name, kind, created_at) VALUES ('o-sindhu', 'Sindhu', 'person', 2), ('o-rohit', 'Rohit', 'person', 2), ('o-asha', 'Asha', 'person', 2), ('o-meera', 'Meera Nair', 'person', 2);
                 INSERT INTO person_aliases (person_id, app_name, raw_name) VALUES ('o-sindhu', 'WhatsApp', 'Sindhu'), ('o-sindhu', 'Slack', 'Sindhu R'), ('o-rohit', 'Slack', 'Rohit'), ('o-asha', 'Calendly', 'Asha'), ('o-meera', 'Slack', 'Meera Nair');
                 INSERT INTO person_facts (person_id, fact_type, value, first_seen_at, last_seen_at) VALUES ('o-sindhu', 'role', 'Designer', 2, 2);
                 INSERT INTO person_identities (person_key, kind, value, source, seen_at) VALUES ('o-asha', 'email', 'asha@example.com', 'calendly', 2);
                 INSERT INTO person_facts (person_id, fact_type, value, first_seen_at, last_seen_at) VALUES ('o-rohit', 'city', 'Pune', 2, 2);
                 INSERT INTO conversations (id, app_name, thread_key, title, created_at, updated_at, last_message_at, last_extraction_ts) VALUES ('c-o', 'WhatsApp', 'wa:sindhu', 'Sindhu', 2, 2, 2, 9), ('c-o2', 'Slack', 'sl:rohit', 'Rohit', 2, 2, 2, 0);
                 INSERT INTO messages (conversation_id, sender, direction, text, text_hash, ts_utc) VALUES ('c-o', 'Sindhu', 'in', 'Send the deck', 'm1', 1), ('c-o', 'Sindhu', 'in', 'And the invoice', 'm2', 5), ('c-o2', 'Rohit', 'in', 'I moved to Pune', 'm3', 6);
                 INSERT INTO person_fact_observations (fact_id, conversation_id, app_name, excerpt, seen_at) VALUES ((SELECT id FROM person_facts WHERE value = 'Pune'), 'c-o2', 'Slack', 'I moved to Pune', 6);
                 INSERT INTO summaries (kind, ref_id, text, started_at, ended_at, created_at) VALUES ('day', '2026-12-05', 'Pune trip', 5, 5, 5);
                 INSERT INTO memory_edges (src_kind, src_id, dst_kind, dst_id, relation, stability, first_seen_at, last_seen_at) VALUES ('summary', '1', 'person', 'o-meera', 'mentions', 1.0, 5, 5);
                 INSERT INTO world_entities (name, kind, summary, updated_at) VALUES ('Pune trip', 'project', 'The trip', 5);",
            )
            .unwrap();
        });
        drop(st);

        bring(&s, &v).unwrap();
        let st = Storage::open_file_for_tests(&dd.join(DB_FILE), &OPEN_KEY);
        let one = |sql: &str| -> String { st.with_conn(|c| c.query_row(sql, [], |r| r.get::<_, rusqlite::types::Value>(0)).map(|v| text_of(&v).unwrap_or_default()).unwrap()) };
        // The thread both read is one thread, with this app's new message,
        // and what this app already read in it is not read again.
        assert_eq!(one("SELECT count(*) FROM conversations WHERE thread_key = 'wa:sindhu'"), "1");
        assert_eq!(one("SELECT message_count FROM conversations WHERE id = 'c-h'"), "2");
        assert_eq!(one("SELECT last_extraction_ts FROM conversations WHERE id = 'c-h'"), "9");
        // A fact under a new id, its sighting following it.
        let fact = one("SELECT id FROM person_facts WHERE person_id = 'o-rohit'");
        assert_ne!(fact, "1");
        assert_eq!(one("SELECT fact_id FROM person_fact_observations WHERE conversation_id = 'c-o2'"), fact);
        // A link to this app's summary follows it to its new id.
        let summary = one("SELECT id FROM summaries WHERE ref_id = '2026-12-05'");
        assert_ne!(summary, "1");
        assert_eq!(one("SELECT src_id FROM memory_edges WHERE dst_id = 'o-meera'"), summary);
        assert_eq!(one("SELECT count(*) FROM world_entities"), "2");
        // One person by identity: this app's rows are under Smart Jelly's id.
        assert_eq!(one("SELECT count(*) FROM people WHERE id IN ('o-sindhu', 'o-asha')"), "0");
        assert_eq!(one("SELECT person_id FROM person_aliases WHERE raw_name = 'Sindhu R'"), "h-sindhu");
        assert_eq!(one("SELECT person_id FROM person_facts WHERE value = 'Designer'"), "h-sindhu");
        assert_eq!(one("SELECT person_id FROM person_aliases WHERE raw_name = 'Asha'"), "h-asha");
        let p: People = serde_json::from_str(&st.get_string_setting(PEOPLE_KEY, "")).unwrap();
        assert_eq!(p.merge.iter().cloned().collect::<HashSet<_>>(), HashSet::from([("h-sindhu".to_string(), "o-sindhu".to_string()), ("h-asha".to_string(), "o-asha".to_string())]));
        assert_eq!(p.judge.iter().cloned().collect::<HashSet<_>>(), HashSet::from(["o-rohit".to_string(), "o-meera".to_string()]));
        assert_eq!(one("SELECT count(*) FROM people WHERE id IN ('o-rohit', 'o-meera', 'h-rohit')"), "3", "nobody is merged by name");
        assert_eq!(p.threads.iter().cloned().collect::<HashSet<_>>(), HashSet::from(["c-h".to_string(), "c-o2".to_string()]));

        // No AI yet: the views are made again, the comparisons wait.
        let mut asked: Vec<(String, Vec<String>)> = Vec::new();
        let done = settle_people(&st, false, &mut |id, _, _, look| asked.push((id, look.into_iter().map(|l| l.0).collect())));
        assert_eq!(done, Settled { merged: 2, asked: 0 });
        assert!(st.has_queued_job(crate::jobs::KIND_RESOLVE_TASKS_FOR_PERSON, &serde_json::json!({ "person_id": "h-sindhu" }).to_string()));
        assert_eq!(one(&format!("SELECT count(*) FROM jobs WHERE kind = '{}' AND payload LIKE '%c-h%'", crate::jobs::KIND_WORLD_DIGEST)), "1");
        // With an AI: Rohit is put to the model with Smart Jelly's Rohit
        // Sharma; nobody is merged by name here.
        let done = settle_people(&st, true, &mut |id, _, _, look| asked.push((id, look.into_iter().map(|l| l.0).collect())));
        assert_eq!(done, Settled { merged: 0, asked: 1 });
        assert_eq!(asked, vec![("o-rohit".to_string(), vec!["h-rohit".to_string()])]);
        assert_eq!(one("SELECT count(*) FROM people WHERE id = 'o-rohit'"), "1");
        assert!(st.get_string_setting(PEOPLE_KEY, "").is_empty());
        drop(st);
        cleanup(&s);
    }

    /// The vault, with every read counted.
    struct Counting<'a> {
        inner: &'a FakeVault,
        reads: std::sync::Mutex<Vec<(String, String)>>,
    }

    impl Vault for Counting<'_> {
        fn list(&self, service: &str) -> Result<Vec<String>, String> {
            self.inner.list(service)
        }
        fn get(&self, service: &str, account: &str) -> Result<Option<Vec<u8>>, String> {
            self.reads.lock().unwrap().push((service.into(), account.into()));
            self.inner.get(service, account)
        }
        fn set(&self, service: &str, account: &str, value: &[u8]) -> Result<(), String> {
            self.inner.set(service, account, value)
        }
        fn delete(&self, service: &str, account: &str) {
            self.inner.delete(service, account)
        }
    }

    fn data_key_item(v: &FakeVault) {
        use base64::Engine;
        v.put(PRO_SVC, crate::line::DATA_KEY_ACCOUNT, base64::engine::general_purpose::STANDARD.encode([3u8; 32]).as_bytes());
    }

    /// macOS asks twice at most (owner, 2026-12-12: "the security prompt
    /// appearing again & again"): the database key and the data key.
    /// Saved passwords and connected apps' sign-ins are not read; here
    /// they are signed in again, as the app already shows it.
    #[test]
    fn only_two_keys_are_read_and_sign_ins_are_done_again_here() {
        let s = sides();
        let v = FakeVault::default();
        smart_jelly(&s, &v);
        data_key_item(&v);
        for item in ["connector-notion", "connector-linear", "connector-linear-keys", "calendly-tokens", "google_connector", "supermemory-tokens", "edits-token"] {
            v.put(PRO_SVC, item, b"theirs");
        }
        open_app(&s);
        let dd = data_dir(&s);
        let st = Storage::open_file_for_tests(&dd.join(DB_FILE), &OPEN_KEY);
        st.with_conn(|c| c.execute("INSERT INTO saved_logins (id, site, username, created_at) VALUES ('o1', 'example.org', 'me', 2)", []).unwrap());
        drop(st);
        v.put(LOGINS_SVC, "local:o1", b"mine");
        let before = v.all();
        let counted = Counting { inner: &v, reads: Default::default() };
        bring(&s, &counted).unwrap();
        let reads = counted.reads.lock().unwrap().clone();
        assert_eq!(reads, vec![(PRO_SVC.to_string(), "db-encryption-key".to_string()), (PRO_SVC.to_string(), crate::line::DATA_KEY_ACCOUNT.to_string())], "two prompts at most");
        assert_eq!(v.all(), before, "no Keychain item made or changed");
        let st = Storage::open_file_for_tests(&dd.join(DB_FILE), &OPEN_KEY);
        let logins: Vec<String> = st.saved_logins().into_iter().map(|l| l.id).collect();
        assert_eq!(logins, vec!["o1".to_string()], "only logins whose password is here");
        let apps: Vec<Value> = serde_json::from_str(&st.get_string_setting("connectors", "[]")).unwrap();
        let on = |id: &str| apps.iter().find(|c| c["id"] == id).map(|c| c["connected"].as_bool());
        assert_eq!(on("notion"), Some(Some(true)), "this app's own stays connected");
        assert_eq!(on("linear"), Some(Some(false)), "Smart Jelly's waits for Connect");
        drop(st);
        cleanup(&s);
    }

    /// A Deny on the data key copies the memory and leaves the account's
    /// agents in Smart Jelly, and the line in Settings says so.
    #[test]
    fn a_refused_data_key_still_copies_the_memory() {
        let s = sides();
        let v = FakeVault { denied: Some((PRO_SVC.into(), crate::line::DATA_KEY_ACCOUNT.into())), ..Default::default() };
        smart_jelly(&s, &v);
        data_key_item(&v);
        open_app(&s);
        let dd = data_dir(&s);
        let p = snapshot(&s, &v, &free, &dd, &OPEN_KEY, &quiet).unwrap();
        assert!(p.data_key.is_none());
        let server = crate::rt::block_on(fetch_server(&p, &quiet)).unwrap();
        assert!(server.skipped && server.agents.agents.is_empty());
        finish(&dd, &server, &OPEN_KEY, &quiet).unwrap();
        let done = apply_at(&s, &v, &dd, &OPEN_KEY).unwrap();
        assert!(done.agents_stayed);
        let st = Storage::open_file_for_tests(&dd.join(DB_FILE), &OPEN_KEY);
        assert!(st.list_tasks().iter().any(|t| t.description == "Send Sindhu the deck"), "the memory came");
        drop(st);
        assert!(last_words(&dd).unwrap().ends_with(AGENTS_STAYED));
        cleanup(&s);
    }

    /// A Deny on the database key copies nothing, and says how to try again.
    #[test]
    fn a_refused_database_key_copies_nothing() {
        let s = sides();
        let v = FakeVault { denied: Some((PRO_SVC.into(), "db-encryption-key".into())), ..Default::default() };
        smart_jelly(&s, &v);
        open_app(&s);
        let dd = data_dir(&s);
        let f = snapshot(&s, &v, &free, &dd, &OPEN_KEY, &quiet).err().unwrap();
        assert_eq!(words(f), KEY_REFUSED);
        assert!(!dd.join(DIR).exists());
        cleanup(&s);
    }

    /// The bar moves forward only: the copy by bytes, the re-key, the
    /// server, then getting ready to restart, ending full.
    #[test]
    fn progress_moves_through_each_step_to_the_end() {
        let s = sides();
        let v = FakeVault::default();
        smart_jelly(&s, &v);
        open_app(&s);
        let dd = data_dir(&s);
        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::<Progress>::new()));
        let log = seen.clone();
        let rec = move |p: Progress| log.lock().unwrap().push(p);
        let p = snapshot(&s, &v, &free, &dd, &OPEN_KEY, &rec).unwrap();
        let server = crate::rt::block_on(fetch_server(&p, &rec)).unwrap();
        finish(&dd, &server, &OPEN_KEY, &rec).unwrap();
        let all = seen.lock().unwrap().clone();
        assert!(all.windows(2).all(|w| w[1].done >= w[0].done), "{all:?}");
        assert_eq!(all.first().unwrap(), &Progress { done: 0.0, step: STEP_MEMORY });
        assert!(all.iter().any(|p| p.step == STEP_MEMORY && p.done > 0.0 && p.done < COPY_TO), "the copy moves by bytes: {all:?}");
        assert!(all.iter().any(|p| p.step == STEP_MEMORY && p.done == REKEY_TO));
        let steps: Vec<&str> = all.iter().map(|p| p.step).fold(Vec::new(), |mut v, s| {
            if v.last() != Some(&s) {
                v.push(s);
            }
            v
        });
        assert_eq!(steps, vec![STEP_MEMORY, STEP_AGENTS, STEP_RESTART]);
        assert_eq!(all.last().unwrap(), &Progress { done: 1.0, step: STEP_RESTART });
        cleanup(&s);
    }

    /// Every setting that reads like a bookmark is classified: a bookmark
    /// of Smart Jelly's rows, or a choice named so. A new one must be
    /// placed here before it ships.
    #[test]
    fn every_bookmark_like_setting_is_classified() {
        const LOOK_ALIKE_CHOICES: &[&str] = &[
            "excluded_apps_since", "open_first_launch_at", "try_pro_shown_at", "try_pro_shown", "email_updates_asked", "first_loop_opened",
            "tray_promoted_once", "autostart_setup_done", "own_keys_saved", "brought_in_done", "brought_skills_sent", "cloud_skill_sent",
            "signup_source_sent", "first_run_complete", "local_agents_paused", "watches_declined", "update_auto", "retention_days",
        ];
        let looks = |k: &str| {
            ["_since", "cursor", "watermark", "last_", "_at", "backfill", "seen", "_done", "_day", "_pass", "_ts", "version", "synced", "_v1", "_v2", "_v5", "_sent", "_once", "_shown", "_asked", "_opened", "_checked", "_owed", "_hour", "_tick"]
                .iter()
                .any(|p| k.contains(p))
        };
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut missing = Vec::new();
        for e in std::fs::read_dir(&dir).unwrap().flatten() {
            let path = e.path();
            if path.extension().and_then(|x| x.to_str()) != Some("rs") || path.file_name().is_some_and(|n| n == "bring_over.rs") {
                continue;
            }
            let text = std::fs::read_to_string(&path).unwrap();
            let body = text.split("mod tests").next().unwrap_or("");
            let mut keys: Vec<String> = Vec::new();
            for marker in ["_setting(\"", "_KEY: &str = \"", "KEY_CARD: &str = \"", "_SETTING: &str = \""] {
                for part in body.split(marker).skip(1) {
                    if let Some(k) = part.split('"').next().filter(|k| k.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')) {
                        keys.push(k.to_string());
                    }
                }
            }
            for k in keys {
                if looks(&k) && !is_bookmark(&k) && !LOOK_ALIKE_CHOICES.contains(&k.as_str()) && !UNION_OBJECTS.contains(&k.as_str()) && !missing.contains(&k) {
                    missing.push(k);
                }
            }
        }
        assert!(missing.is_empty(), "settings to classify in bring_over.rs (BOOKMARKS, or a choice in this list): {missing:?}");
    }

    /// A start that crashed in the merge is tried once more, then the copy
    /// is let go and this app opens as it was. A crash mid-swap is put back
    /// first by the shared journal (carry_from_pro.rs `recover_at`).
    #[test]
    fn a_copy_that_keeps_stopping_the_app_is_let_go() {
        let s = sides();
        let v = FakeVault::default();
        smart_jelly(&s, &v);
        open_app(&s);
        let dd = data_dir(&s);
        snapshot(&s, &v, &free, &dd, &OPEN_KEY, &quiet).unwrap();
        finish(&dd, &server(), &OPEN_KEY, &quiet).unwrap();
        std::fs::write(dd.join(DIR).join(ATTEMPTS), TRIES.to_string()).unwrap();
        let before = files_under(&dd)
            .into_iter()
            .filter(|(k, _)| !k.starts_with(DIR))
            .collect::<BTreeMap<_, _>>();
        assert!(apply_at(&s, &v, &dd, &OPEN_KEY).is_err());
        assert!(!dd.join(DIR).exists());
        let mut now = files_under(&dd);
        now.remove(Path::new(RESULT));
        assert_eq!(now, before);
        assert_eq!(last_words(&dd).as_deref(), Some(LAST_FAILED));
        assert!(!crate::carry_from_pro::recover_at(&journal_sides(&s, &dd), &v), "no journal left");
        cleanup(&s);
    }

    /// The app died mid-swap: the next start puts this app back, then
    /// merges the staged copy again from the start.
    #[test]
    fn a_crash_mid_swap_is_put_back_and_the_copy_goes_on() {
        let s = sides();
        let v = FakeVault::default();
        smart_jelly(&s, &v);
        open_app(&s);
        let dd = data_dir(&s);
        snapshot(&s, &v, &free, &dd, &OPEN_KEY, &quiet).unwrap();
        finish(&dd, &server(), &OPEN_KEY, &quiet).unwrap();
        // As if it stopped with this app's database aside and the staged
        // one half in place, its journal still there.
        let js = journal_sides(&s, &dd);
        let mut j = Journal::default();
        rename(&js, &mut j, &dd.join(DB_FILE), &dd.join("jellysync.before-bring-over-x.db")).unwrap();
        std::fs::copy(dd.join(DIR).join(DB_FILE), dd.join("half")).unwrap();
        rename(&js, &mut j, &dd.join("half"), &dd.join(DB_FILE)).unwrap();
        assert!(start_at(&s, &v, &dd, || OPEN_KEY.to_vec()).unwrap().is_ok());
        assert!(!dd.join("jellysync.before-bring-over-x.db").exists(), "put back before the copy went on");
        let st = Storage::open_file_for_tests(&dd.join(DB_FILE), &OPEN_KEY);
        let todos: Vec<String> = st.list_tasks().into_iter().map(|t| t.description).collect();
        assert!(todos.contains(&"Send Sindhu the deck".to_string()) && todos.contains(&"Book the flight to Pune".to_string()), "{todos:?}");
        drop(st);
        assert!(start_at(&s, &v, &dd, || OPEN_KEY.to_vec()).is_none(), "nothing left to do");
        cleanup(&s);
    }

    #[test]
    fn a_wrong_key_or_no_smart_jelly_changes_nothing() {
        let s = sides();
        let v = FakeVault::default();
        assert!(matches!(snapshot(&s, &v, &free, &data_dir(&s), &OPEN_KEY, &quiet), Err(Failure::Failed(_))), "no Smart Jelly here");
        smart_jelly(&s, &v);
        let wrong = FakeVault::default();
        wrong.put(PRO_SVC, "db-encryption-key", &[9u8; 32]);
        let before = files_under(&s.pro_base);
        assert!(matches!(snapshot(&s, &wrong, &free, &data_dir(&s), &OPEN_KEY, &quiet), Err(Failure::Failed(_))));
        assert_eq!(files_under(&s.pro_base), before);
        cleanup(&s);
    }

    #[test]
    fn settings_merge_by_kind() {
        assert_eq!(merge_value("own_ai_model", "a", "b"), "b");
        assert_eq!(merge_value("retention_days", "30", "90"), "90", "a choice: this app's");
        assert_eq!(merge_value("last_task_extraction_watermark_ts", "900", "20"), "900", "a bookmark: Smart Jelly's");
        assert_eq!(merge_value("git_watch::repo", "h", "o"), "h");
        assert_eq!(merge_value("agent_task_a1", "h", "o"), "o");
        assert_eq!(merge_value("loop_owners", r#"{"a":1,"b":1}"#, r#"{"b":2}"#), r#"{"a":1,"b":2}"#);
        assert_eq!(merge_value(DEFAULT_KEY, "h", ""), "h");
        let many: Vec<AgentTurn> = (0..TURNS_KEEP + 5).map(|i| turn(&format!("t{i}"), "x", &format!("2026-12-01T00:{:02}:{:02}Z", i / 60, i % 60))).collect();
        let merged: Vec<AgentTurn> = serde_json::from_str(&merge_value("agent_turns_a", &serde_json::to_string(&many[..10]).unwrap(), &serde_json::to_string(&many).unwrap())).unwrap();
        assert_eq!(merged.len(), TURNS_KEEP);
        assert_eq!(merged.last().unwrap().id, many.last().unwrap().id);
        let skills: Vec<AgentSkill> = serde_json::from_str(&merge_value(
            "agent_skills_a",
            &serde_json::to_string(&[skill("s1", "Launch posts", "2026-12-01")]).unwrap(),
            &serde_json::to_string(&[skill("s9", "launch posts", "2026-12-09"), skill("s2", "Invoices", "2026-12-02")]).unwrap(),
        ))
        .unwrap();
        assert_eq!(skills.iter().map(|k| k.id.as_str()).collect::<Vec<_>>(), vec!["s9", "s2"], "one per title, the newer, newest first");
        // Unreadable on one side: this app's.
        assert_eq!(merge_value("agent_turns_a", "not json", "[]"), "[]");
        assert_eq!(site_key("https://www.LinkedIn.com/feed?x=1"), "linkedin.com");
    }

    /// The keys mirrored here are the ones the modules keep.
    #[test]
    fn the_keys_are_where_their_modules_keep_them() {
        let st = Storage::in_memory_for_tests();
        let a = crate::local_agents::create(&st, "Researcher", "#346FEE", "Finds things.", true);
        assert!(st.get_string_setting(AGENTS_KEY, "").contains(&a.id));
        assert_eq!(crate::local_agents::default_id(&st), Some(st.get_string_setting(DEFAULT_KEY, "")));
        crate::agents::save_turns(&st, "a1", &[turn("t", "hi", "2026-12-01T00:00:00Z")]);
        assert!(st.get_string_setting(&format!("{TURNS}a1"), "").contains("hi"));
        crate::agent_tools::set_notes(&st, "a1", &["kept".to_string()]);
        assert!(st.get_string_setting(&format!("{NOTES}a1"), "").contains("kept"));
        st.set_string_setting(&format!("{SKILLS}a1"), &serde_json::to_string(&[skill("s", "Invoices", "2026-12-01")]).unwrap());
        assert_eq!(crate::local_skills::of(&st, "a1").len(), 1);
        assert!(include_str!("local_browser.rs").contains(&format!("SITE_NOTES_KEY: &str = \"{SITE_NOTES_KEY}\"")));
        assert!(include_str!("local_browser.rs").contains(&format!("SITE_NOTES_MAX: usize = {SITE_NOTES_MAX};")));
    }

    #[test]
    fn the_words_hold_no_dash() {
        for w in [QUIT_FIRST, LAST_FAILED, KEY_REFUSED, AGENTS_STAYED, STEP_MEMORY, STEP_AGENTS, STEP_RESTART] {
            assert!(!w.contains('\u{2014}') && !w.contains('\u{2013}'), "{w}");
        }
        let d = Done { ok: true, at: crate::jobs::now_ms() as i64, todos: 3, agents: 2, agents_stayed: false };
        let dir = std::env::temp_dir().join(format!("sj-bring-words-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        write_result(&dir, &d);
        let w = last_words(&dir).unwrap();
        assert!(!w.contains('\u{2014}') && !w.contains('\u{2013}') && w.contains("3 to-dos, 2 agents"), "{w}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
