//! "Carry on where you left off" the other way (board 344, owner
//! 2026-12-03): the hosted app's data becomes the open build's, in place.
//! Board 343 in reverse (carry_on.rs), with its vault, lock check, journal
//! and words.
//!
//! 1. The open build's first launch, before it makes a folder of its own
//!    (`offer_now`, `run_offer`): when the hosted app's active account
//!    has data here that has not moved, it offers to carry it on.
//! 2. "Carry on" (`pro_carry_start`): the hosted app must not hold its
//!    database. The account's agents and their skills are read from its
//!    server once, with its session, which is never copied. Its database
//!    key and its other saved keys are copied to this build's names and
//!    read back; never the account's data key or this computer's phone
//!    key. Its folder is renamed into this build's `accounts/local` (one
//!    volume: a rename, no copy; the first account's data, which sits in
//!    the hosted app's own folder, moves entry by entry). The hosted app
//!    gets a marker, this build starts in its no-account folder with the
//!    person's AI choice, and the app restarts. A journal lists each change
//!    before it is made, so a failure, or a crash, puts every one back.
//! 3. After the restart (`after_restart`): the session goes, the agents
//!    are this computer's with the same ids (so chats, to-dos, Dream and
//!    coding jobs stay with them), work that waited for approval still
//!    waits, and onboarding goes on past what is already known.
//!
//! Nothing is deleted from the server and the plan is never touched.
//! Coming back (board 343) takes this marker away again, so the two moves
//! can alternate.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use tauri::AppHandle;

use crate::agents::{AccountAgents, AgentTurn};
use crate::carry_on::{Failure, RealVault, Sides, Vault, DB_FILE, DB_KEY_ITEM, DIDNT_WORK, OPEN_ENV};
use crate::storage::Storage;

/// In the hosted app's folder once its data moved: it then only says
/// where it went.
pub(crate) const MARKER: &str = "moved-to-open";
/// In this build's folder while a move is under way (and in its data
/// folder while a copy is, bring_over.rs).
pub(crate) const JOURNAL: &str = "carry-from-pro.journal";
/// In the moved folder: what is left to do after the restart.
const CARRIED: &str = "carried-from-pro.json";
/// In this build's folder: "Start fresh" was pressed, so the offer is not
/// made again.
const DECLINED: &str = "carry-from-pro-declined";
/// What the open build's first launch writes (own_ai.rs): their presence
/// means it is not a first launch.
const OPEN_STARTED: &str = "open-started";
pub(crate) const OWN_AI_FILE: &str = "own-ai";
/// This build's link, which the hosted app opens to hand over.
pub(crate) const OPEN_SCHEME: &str = "smartjelly-open";

/// Vault items kept once per build, named `<base>` in production and
/// `<base>.<env>` elsewhere (calendly.rs, google_auth.rs, supermemory.rs).
const PER_BUILD: [&str; 3] = ["calendly-tokens", "google_connector", "supermemory-tokens"];

/// What the hosted app's own folder holds for every account and for the
/// app itself: never moved with the first account's data.
const LEAVE: [&str; 19] = [
    READY,
    "account",
    "accounts.json",
    "account.handoff",
    "accounts",
    OWN_AI_FILE,
    OPEN_STARTED,
    MARKER,
    "carry-on.journal",
    "dev-door",
    "own-ai-work",
    "own-ai-tmp",
    "chime.wav",
    "mcp.sock",
    "mcp.port",
    ".DS_Store",
    "moved-to-pro",
    "Logs",
    crate::carry_on::BRING_BACK,
];

// ---- words people read ------------------------------------------------------------------

pub const QUIT_PRO_FIRST: &str = "Quit Smart Jelly first, then press Carry on.";
pub const QUIT_PRO_FIRST_BACK: &str = "Quit Smart Jelly first, then press Bring it back here.";

// ---- where things are ---------------------------------------------------------------

/// The hosted app's active account folder and its slug, when an account
/// owns it and it has not moved. Its other accounts stay where they are.
pub(crate) fn pro_data(pro_base: &Path) -> Option<(String, PathBuf)> {
    if pro_base.join(MARKER).exists() {
        return None;
    }
    let s = std::fs::read_to_string(pro_base.join("account")).unwrap_or_default();
    let s = s.trim();
    let slug = if s.is_empty() || !s.chars().all(|c| c.is_ascii_alphanumeric()) { crate::accounts::FIRST } else { s };
    // The hosted app's own no-account folder is no account's.
    if slug == crate::accounts::LOCAL {
        return None;
    }
    let reg: serde_json::Map<String, serde_json::Value> = std::fs::read_to_string(pro_base.join("accounts.json"))
        .ok()
        .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default();
    if !reg.values().any(|v| v.as_str() == Some(slug)) {
        return None;
    }
    let dir = if slug == crate::accounts::FIRST { pro_base.to_path_buf() } else { pro_base.join("accounts").join(slug) };
    dir.join(DB_FILE).is_file().then(|| (slug.to_string(), dir))
}

/// The open build's first launch, read without changing anything: no
/// folder chosen, no mode chosen, no account ever signed in (own_ai.rs
/// `first_launch`), and the offer not turned down.
fn first_launch(open_base: &Path) -> bool {
    ![OPEN_STARTED, OWN_AI_FILE, "account", "accounts.json", DECLINED].iter().any(|f| open_base.join(f).exists())
}

/// Written by every hosted build that understands a move, at each launch.
/// Hosted 1.0.0 does not: after a move it would open empty, as if new. So
/// the open build offers to carry its data only once this file is there.
pub const READY: &str = "moves-ready";

/// At launch in a hosted build: says it understands a move, so the open
/// build may offer one. Best effort; without it the offer just waits.
pub fn mark_ready() {
    if crate::own_ai::open_build() {
        return;
    }
    let file = crate::app_paths::base_dir().join(READY);
    if !file.exists() {
        let _ = std::fs::write(file, "");
    }
}

fn offer_at(s: &Sides) -> bool {
    first_launch(&s.open_base) && s.pro_base.join(READY).exists() && pro_data(&s.pro_base).is_some()
}

/// At launch: the open build's first launch on a computer with the hosted
/// app's data. Reads files only; nothing asks the Keychain yet.
pub fn offer_now() -> bool {
    crate::own_ai::open_build() && offer_at(&Sides::from_open())
}

/// "Bring it back here" in the open build whose data went to the hosted
/// app (board 344 follow-up, owner approved 2026-12-03): this move again,
/// when the hosted app's active account has data here that has not moved.
fn back_at(s: &Sides) -> bool {
    s.open_base.join(crate::carry_on::MARKER).exists() && pro_data(&s.pro_base).is_some()
}

pub fn back_now() -> bool {
    crate::own_ai::open_build() && back_at(&Sides::from_open())
}

/// Before the dialog: the move may start, and the hosted app is not
/// running. Reads files only; nothing asks the Keychain yet.
pub(crate) fn back_check_at(s: &Sides, held: &dyn Fn(&Path) -> bool) -> Result<(), Failure> {
    let Some((_, from)) = pro_data(&s.pro_base).filter(|_| back_at(s)) else { return Err(Failure::Failed("nothing to bring back".into())) };
    if held(&from.join(DB_FILE)) {
        return Err(Failure::Running);
    }
    Ok(())
}

pub(crate) fn back_check() -> Result<(), String> {
    match back_check_at(&Sides::from_open(), &crate::carry_on::held_elsewhere) {
        Ok(()) => Ok(()),
        Err(Failure::Running) => Err(QUIT_PRO_FIRST_BACK.into()),
        Err(Failure::Failed(e)) => {
            println!("[carry-from-pro] {e}");
            Err(DIDNT_WORK.into())
        }
    }
}

/// The hosted app's database key's name for an account's folder.
pub(crate) fn pro_key_item(slug: &str) -> String {
    if slug == crate::accounts::FIRST { DB_KEY_ITEM.to_string() } else { format!("{DB_KEY_ITEM}-{slug}") }
}

/// The name a hosted app item has here; None for what belongs to one
/// build only: database keys (the one in use is moved by name), the
/// account's data key, this computer's phone key, and another build's copy
/// of a per-build item.
fn open_name(pro_account: &str, pro_env: Option<&str>) -> Option<String> {
    if pro_account.starts_with(DB_KEY_ITEM) || pro_account == crate::line::DATA_KEY_ACCOUNT || pro_account == "phone-mac-key" {
        return None;
    }
    for base in PER_BUILD {
        if pro_account == base {
            return pro_env.is_none().then(|| format!("{base}.{OPEN_ENV}"));
        }
        if let Some(env) = pro_account.strip_prefix(base).and_then(|r| r.strip_prefix('.')) {
            return (Some(env) == pro_env).then(|| format!("{base}.{OPEN_ENV}"));
        }
    }
    Some(pro_account.to_string())
}

// ---- before the move ------------------------------------------------------------------

/// What is read from the hosted app before anything moves. The session
/// and the data key are used once, to read the agents, and never kept.
pub(crate) struct Prepared {
    pub(crate) slug: String,
    pub(crate) from: PathBuf,
    pub(crate) logins: Vec<String>,
    pub(crate) token: String,
    pub(crate) data_key: Option<[u8; 32]>,
}

/// One setting from the hosted app's database, opened with its key.
pub(crate) fn pro_setting(db: &Path, key: &[u8], name: &str) -> Option<String> {
    let conn = rusqlite::Connection::open(db).ok()?;
    let hex: String = key.iter().map(|b| format!("{b:02x}")).collect();
    conn.pragma_update(None, "key", format!("x'{hex}'")).ok()?;
    conn.query_row("SELECT value FROM settings WHERE key = ?1", [name], |r| r.get::<_, String>(0)).ok()
}

/// Proves the key opens the hosted app's database, and reads what the
/// move needs. Changes nothing.
pub(crate) fn prepare(s: &Sides, v: &dyn Vault, held: &dyn Fn(&Path) -> bool) -> Result<Prepared, Failure> {
    let Some((slug, from)) = pro_data(&s.pro_base) else { return Err(Failure::Failed("no hosted app data here".into())) };
    if held(&from.join(DB_FILE)) {
        return Err(Failure::Running);
    }
    let key = match v.get(&s.pro_service, &pro_key_item(&slug)) {
        Ok(Some(k)) if k.len() == 32 => k,
        Ok(_) => return Err(Failure::Failed("no database key for the hosted app".into())),
        Err(e) => return Err(Failure::Failed(format!("the hosted app's key could not be read: {e}"))),
    };
    let logins = crate::carry_on::opens_with(&from.join(DB_FILE), &key)?;
    let token = pro_setting(&from.join(DB_FILE), &key, crate::signin::SESSION_TOKEN_SETTING).unwrap_or_default();
    let data_key = if token.is_empty() { None } else { pro_data_key(s, v)? };
    Ok(Prepared { slug, from, logins, token, data_key })
}

/// The account's data key, which opens its agents' briefs, turns and files:
/// read, never copied.
pub(crate) fn pro_data_key(s: &Sides, v: &dyn Vault) -> Result<Option<[u8; 32]>, Failure> {
    match v.get(&s.pro_service, crate::line::DATA_KEY_ACCOUNT) {
        Ok(Some(b)) => {
            use base64::Engine;
            Ok(base64::engine::general_purpose::STANDARD.decode(String::from_utf8_lossy(&b).trim()).ok().and_then(|k| <[u8; 32]>::try_from(k.as_slice()).ok()))
        }
        Ok(None) => Ok(None),
        Err(e) => Err(Failure::Failed(format!("the hosted app's data key could not be read: {e}"))),
    }
}

/// The account's agents, read from its server with its session. A session
/// that is gone (signed out, or no longer good) leaves the agents on the
/// server: there is nothing to read them with.
pub(crate) async fn fetch_agents(p: &Prepared) -> Result<AccountAgents, String> {
    if p.token.is_empty() {
        return Ok(AccountAgents::default());
    }
    match crate::agents::account_agents(&p.token, p.data_key.as_ref()).await? {
        Some(a) => Ok(a),
        None => {
            println!("[carry-from-pro] the session is no longer good; the agents stay with the account");
            Ok(AccountAgents::default())
        }
    }
}

// ---- the move -------------------------------------------------------------------------------

/// Each change before it is made, so `undo` can put it back.
/// Also the journal of "Bring over from Smart Jelly" (bring_over.rs), kept
/// in this build's data folder there.
#[derive(Serialize, Deserialize, Default, Debug)]
pub(crate) struct Journal {
    /// Vault items this move made: (service, account).
    pub(crate) made: Vec<(String, String)>,
    /// A vault item written over: (service, account, where its old value
    /// was kept first).
    pub(crate) replaced: Vec<(String, String, String)>,
    /// Folders this move made, removed again when empty.
    pub(crate) dirs: Vec<PathBuf>,
    /// Each rename, (from, to), in order.
    pub(crate) renamed: Vec<(PathBuf, PathBuf)>,
    /// Each file written or removed, with what it held before.
    pub(crate) files: Vec<(PathBuf, Option<String>)>,
}

pub(crate) fn write_journal(s: &Sides, j: &Journal) -> Result<(), String> {
    std::fs::write(s.open_base.join(JOURNAL), serde_json::to_string(j).unwrap_or_default()).map_err(|e| format!("journal: {e}"))
}

/// Puts back each change the journal lists, newest first.
pub(crate) fn undo(s: &Sides, v: &dyn Vault, j: &Journal) {
    for (path, before) in j.files.iter().rev() {
        let _ = match before {
            Some(text) => std::fs::write(path, text),
            None => std::fs::remove_file(path),
        };
    }
    for (from, to) in j.renamed.iter().rev() {
        if to.exists() && !from.exists() {
            if let Err(e) = std::fs::rename(to, from) {
                println!("[carry-from-pro] could not move {} back: {e}", to.display());
            }
        }
    }
    for dir in j.dirs.iter().rev() {
        let _ = std::fs::remove_dir(dir);
    }
    for (service, account, kept) in j.replaced.iter().rev() {
        if let Ok(Some(old)) = v.get(service, kept) {
            let _ = v.set(service, account, &old);
        }
    }
    for (service, account) in j.made.iter().rev() {
        v.delete(service, account);
    }
    let _ = std::fs::remove_file(s.open_base.join(JOURNAL));
}

/// A move cut short by a crash is put back, before anything opens a folder.
pub(crate) fn recover_at(s: &Sides, v: &dyn Vault) -> bool {
    let Ok(text) = std::fs::read_to_string(s.open_base.join(JOURNAL)) else { return false };
    match serde_json::from_str::<Journal>(&text) {
        Ok(j) => undo(s, v, &j),
        Err(_) => {
            let _ = std::fs::remove_file(s.open_base.join(JOURNAL));
        }
    }
    true
}

/// At launch, in the open build (carry_on.rs `recover_unfinished`).
pub fn recover_unfinished() {
    if recover_at(&Sides::from_open(), &RealVault) {
        println!("[carry-from-pro] a move that did not finish was put back");
    }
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

/// Writes (or, with None, removes) a file, journaled first.
fn change_file(s: &Sides, j: &mut Journal, path: PathBuf, text: Option<&str>) -> Result<(), String> {
    j.files.push((path.clone(), std::fs::read_to_string(&path).ok()));
    write_journal(s, j)?;
    match text {
        Some(t) => std::fs::write(&path, t).map_err(|e| format!("{}: {e}", path.display())),
        None => match std::fs::remove_file(&path) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(format!("{}: {e}", path.display())),
            _ => Ok(()),
        },
    }
}

pub(crate) fn rename(s: &Sides, j: &mut Journal, from: &Path, to: &Path) -> Result<(), String> {
    j.renamed.push((from.to_path_buf(), to.to_path_buf()));
    write_journal(s, j)?;
    std::fs::rename(from, to).map_err(|e| format!("rename {}: {e}", from.display()))
}

pub(crate) fn make_dir(s: &Sides, j: &mut Journal, dir: &Path) -> Result<(), String> {
    if dir.exists() {
        return Ok(());
    }
    j.dirs.push(dir.to_path_buf());
    write_journal(s, j)?;
    std::fs::create_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))
}

/// The move itself, after `prepare` and the agents were read. Nothing is
/// changed on Err.
pub(crate) fn move_out(s: &Sides, v: &dyn Vault, p: &Prepared, agents: &AccountAgents, held: &dyn Fn(&Path) -> bool) -> Result<(), Failure> {
    // The hosted app may have been opened while the agents were read.
    if pro_data(&s.pro_base).map(|(slug, _)| slug) != Some(p.slug.clone()) {
        return Err(Failure::Failed("the hosted app's data changed meanwhile".into()));
    }
    if held(&p.from.join(DB_FILE)) {
        return Err(Failure::Running);
    }
    let local = crate::accounts::LOCAL;
    let open_items: HashSet<String> = v.list(&s.open_service).map_err(Failure::Failed)?.into_iter().collect();
    // What to copy: each saved key this build does not have yet, under
    // this build's name.
    let mut copies: Vec<(String, String, String, String)> = Vec::new();
    for account in v.list(&s.pro_service).map_err(Failure::Failed)? {
        if let Some(name) = open_name(&account, s.pro_env.as_deref()).filter(|n| !open_items.contains(n)) {
            copies.push((s.pro_service.clone(), account, s.open_service.clone(), name));
        }
    }
    let login_items: HashSet<String> = v.list(&s.logins_service).map_err(Failure::Failed)?.into_iter().collect();
    for id in &p.logins {
        let (src, dst) = (format!("{}:{id}", p.slug), format!("{local}:{id}"));
        if login_items.contains(&src) && !login_items.contains(&dst) {
            copies.push((s.logins_service.clone(), src, s.logins_service.clone(), dst));
        }
    }
    // The hosted app's choice of AI, if it had one; else this build's own.
    let own_ai = std::fs::read_to_string(s.pro_base.join(OWN_AI_FILE)).ok().map(|t| t.trim().to_string()).filter(|t| !t.is_empty()).unwrap_or_else(|| "key".into());

    let _ = std::fs::create_dir_all(&s.open_base);
    let mut j = Journal::default();
    write_journal(s, &j).map_err(Failure::Failed)?;
    let to = s.open_base.join("accounts").join(local);

    let run = |j: &mut Journal| -> Result<(), String> {
        // The database key under this build's name for its folder. One
        // already there (from a folder put aside) is kept first, never lost.
        let key_item = format!("{DB_KEY_ITEM}-{local}");
        let key = v.get(&s.pro_service, &pro_key_item(&p.slug))?.ok_or("the key went")?;
        if let Some(old) = v.get(&s.open_service, &key_item)? {
            let kept = format!("{key_item}-before-{}", crate::jobs::now_ms());
            j.made.push((s.open_service.clone(), kept.clone()));
            write_journal(s, j)?;
            v.set(&s.open_service, &kept, &old)?;
            if v.get(&s.open_service, &kept)?.as_deref() != Some(old.as_slice()) {
                return Err(format!("{kept} did not read back the same"));
            }
            j.replaced.push((s.open_service.clone(), key_item.clone(), kept));
        } else {
            j.made.push((s.open_service.clone(), key_item.clone()));
        }
        write_journal(s, j)?;
        v.set(&s.open_service, &key_item, &key)?;
        if v.get(&s.open_service, &key_item)?.as_deref() != Some(key.as_slice()) {
            return Err(format!("{key_item} did not read back the same"));
        }
        for (src_service, src, dst_service, dst) in &copies {
            let Some(value) = v.get(src_service, src)? else { continue };
            j.made.push((dst_service.clone(), dst.clone()));
            write_journal(s, j)?;
            v.set(dst_service, dst, &value)?;
            // Read back: a write that said yes is not proof it landed.
            if v.get(dst_service, dst)?.as_deref() != Some(value.as_slice()) {
                return Err(format!("{dst} did not read back the same"));
            }
        }
        step("keys")?;

        make_dir(s, j, &s.open_base.join("accounts"))?;
        // Anything already at the folder's place is put aside, not merged.
        if to.exists() {
            let aside = s.open_base.join("accounts").join(format!("{local}-before-{}", crate::jobs::now_ms()));
            rename(s, j, &to, &aside)?;
        }
        if p.slug == crate::accounts::FIRST {
            // The first account's data sits beside what every account shares.
            make_dir(s, j, &to)?;
            let mut names: Vec<String> = std::fs::read_dir(&p.from)
                .map_err(|e| format!("read {}: {e}", p.from.display()))?
                .flatten()
                .map(|e| e.file_name().to_string_lossy().to_string())
                .filter(|n| !LEAVE.contains(&n.as_str()))
                .collect();
            names.sort();
            for name in names {
                rename(s, j, &p.from.join(&name), &to.join(&name))?;
            }
        } else {
            rename(s, j, &p.from, &to)?;
        }
        step("renamed")?;

        let carried = Carried { stage: STAGE_MOVED.into(), at: crate::jobs::now_ms() as i64, from: agents.clone(), ..Default::default() };
        change_file(s, j, to.join(CARRIED), Some(&serde_json::to_string(&carried).unwrap_or_default()))?;
        private(&to.join(CARRIED));
        // This build starts in its no-account folder, with their AI.
        change_file(s, j, s.open_base.join("account"), Some(local))?;
        change_file(s, j, s.open_base.join(OWN_AI_FILE), Some(&own_ai))?;
        change_file(s, j, s.open_base.join(OPEN_STARTED), Some("1"))?;
        // Data that went to the hosted app before is back (board 343).
        if s.open_base.join(crate::carry_on::MARKER).exists() {
            change_file(s, j, s.open_base.join(crate::carry_on::MARKER), None)?;
        }
        step("carried")?;
        let by = serde_json::json!({ "scheme": OPEN_SCHEME, "at": crate::jobs::now_ms() as i64, "slug": p.slug });
        change_file(s, j, s.pro_base.join(MARKER), Some(&by.to_string()))?;
        step("marker")?;
        Ok(())
    };
    match run(&mut j) {
        Ok(()) => {
            let _ = std::fs::remove_file(s.open_base.join(JOURNAL));
            Ok(())
        }
        Err(e) => {
            undo(s, v, &j);
            Err(Failure::Failed(e))
        }
    }
}

/// Only this person may read it: it holds their agents' briefs until the
/// restart puts them in the encrypted database.
fn private(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
    }
    #[cfg(not(unix))]
    let _ = path;
}

// ---- after the restart -------------------------------------------------------------------

const STAGE_MOVED: &str = "moved";
const STAGE_SETTLED: &str = "settled";

#[derive(Serialize, Deserialize, Default, Clone, Debug)]
struct Carried {
    stage: String,
    at: i64,
    /// The account's agents and skills; emptied once they are in the database.
    #[serde(default)]
    from: AccountAgents,
    #[serde(default)]
    agents_total: usize,
    /// "You're on Smart Jelly" was shown.
    #[serde(default)]
    shown: bool,
}

/// One change to the file at a time: startup and the screen.
static CARRIED_EDIT: Mutex<()> = Mutex::new(());

fn read_carried(path: &Path) -> Option<Carried> {
    serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()
}

fn change_carried(path: &Path, f: impl FnOnce(&mut Carried)) -> Option<Carried> {
    let _one = CARRIED_EDIT.lock().unwrap_or_else(|e| e.into_inner());
    let mut c = read_carried(path)?;
    f(&mut c);
    std::fs::write(path, serde_json::to_string(&c).unwrap_or_default()).ok()?;
    Some(c)
}

fn carried_path() -> PathBuf {
    crate::accounts::data_dir().join(CARRIED)
}

/// Run once the moved database is open, before setup reads it.
pub fn after_restart(storage: &Storage) {
    settle_at(storage, &carried_path(), &crate::commands::install_stamp());
}

fn settle_at(storage: &Storage, path: &Path, stamp: &str) {
    let Some(c) = read_carried(path) else { return };
    if c.stage != STAGE_MOVED {
        return;
    }
    // No account here: the session stays with the hosted app.
    storage.set_string_setting(crate::signin::SESSION_TOKEN_SETTING, "");
    storage.set_string_setting(crate::signin::SESSION_EMAIL_SETTING, "");
    let agents = &c.from.agents;
    // What waited for approval with the account's agents as they were.
    let waited: HashSet<String> = if agents.is_empty() { HashSet::new() } else { crate::loop_owner::waiting_with(storage, agents).into_iter().collect() };
    if !agents.is_empty() {
        crate::local_agents::take_over(storage, agents, c.from.default_id.as_deref());
    }
    for (id, skills) in &c.from.skills {
        add_skills(storage, id, skills);
    }
    // An agent's own "waiting" stayed with the server: the loop keeps it.
    let local = crate::local_agents::list(storage);
    let waits: HashSet<String> = crate::loop_owner::waiting_with(storage, &local).into_iter().collect();
    for id in waited.difference(&waits) {
        crate::loop_settle::keep_waiting(storage, id);
    }
    crate::commands::resume_onboarding_at(storage, crate::carry_on::resume_step(storage), stamp);
    let total = agents.len();
    change_carried(path, |c| {
        c.stage = STAGE_SETTLED.into();
        c.agents_total = total;
        // In the encrypted database now.
        c.from = AccountAgents::default();
    });
    println!("[carry-from-pro] settled: {total} agent(s), {} waiting kept", waited.len());
}

/// An agent's skills, kept on the server, go in its chat the way an agent
/// here keeps them (agent_context.rs `skills_from_turns`), unless its chat
/// already has them.
fn add_skills(storage: &Storage, id: &str, skills: &[crate::agents::AgentSkill]) {
    let have = crate::agent_context::skills_from_turns(&crate::agents::kept_turns(storage, id));
    let turns: Vec<AgentTurn> = skills
        .iter()
        .filter(|s| !s.title.trim().is_empty() && !s.text.trim().is_empty())
        .filter(|s| !have.iter().any(|h| h.title.eq_ignore_ascii_case(s.title.trim()) && h.text.is_some()))
        .map(|s| AgentTurn {
            id: uuid::Uuid::new_v4().to_string(),
            role: "agent".into(),
            text: format!("Saved what I learned as a skill: {}", s.title.trim()),
            chips: None,
            card: Some(serde_json::json!({ "kind": "report", "title": format!("Skill: {}", s.title.trim()), "text": s.text })),
            image: None,
            step: None,
            mark: None,
            ack: None,
            at: if s.updated_at.is_empty() { chrono::Utc::now().to_rfc3339() } else { s.updated_at.clone() },
        })
        .collect();
    if !turns.is_empty() {
        crate::agents::merge_turns(storage, id, turns);
    }
}

/// "You're on Smart Jelly", once, at the end of onboarding.
pub(crate) fn summary(storage: &Storage) -> Option<crate::carry_on::CarryOnSummary> {
    let c = read_carried(&carried_path())?;
    if c.shown || c.stage == STAGE_MOVED {
        return None;
    }
    let local = crate::local_agents::list(storage);
    let waiting = crate::loop_owner::waiting_with(storage, &local).len();
    Some(crate::carry_on::CarryOnSummary {
        text: crate::carry_on::summary_words(storage.list_tasks().len(), c.agents_total, waiting),
        pick_ai: !crate::openai::is_available(),
    })
}

pub(crate) fn seen() {
    change_carried(&carried_path(), |c| c.shown = true);
}

// ---- the offer, on the open build's first launch ------------------------------------------

#[derive(Serialize, Debug)]
pub struct ProCarryCheck {
    /// macOS asks before the key is shared.
    pub mac: bool,
}

/// Whether to offer "Carry on where you left off" on this launch.
#[tauri::command]
pub fn pro_carry_check() -> Option<ProCarryCheck> {
    offer_now().then(|| ProCarryCheck { mac: cfg!(target_os = "macos") })
}

/// "Carry on": the move, then a restart into the moved folder. Waits on the
/// Keychain's prompts and on the server; nothing holds a database meanwhile.
/// From the first launch's offer, or from "Bring it back here".
#[tauri::command]
pub async fn pro_carry_start(app: AppHandle) -> Result<(), String> {
    let said = |f: Failure| match f {
        Failure::Running => QUIT_PRO_FIRST.to_string(),
        Failure::Failed(e) => {
            println!("[carry-from-pro] {e}; everything was put back");
            DIDNT_WORK.to_string()
        }
    };
    if !offer_now() && !back_now() {
        return Err(DIDNT_WORK.into());
    }
    let p = tauri::async_runtime::spawn_blocking(|| prepare(&Sides::from_open(), &RealVault, &crate::carry_on::held_elsewhere))
        .await
        .map_err(|_| DIDNT_WORK.to_string())?
        .map_err(said)?;
    let agents = fetch_agents(&p).await.map_err(|e| said(Failure::Failed(format!("the agents could not be read: {e}"))))?;
    tauri::async_runtime::spawn_blocking(move || move_out(&Sides::from_open(), &RealVault, &p, &agents, &crate::carry_on::held_elsewhere))
        .await
        .map_err(|_| DIDNT_WORK.to_string())?
        .map_err(said)?;
    println!("[carry-from-pro] the hosted app's data is this build's now; restarting into it");
    app.restart();
}

/// "Start fresh": the offer is not made again, and the first launch goes on
/// as it always did.
#[tauri::command]
pub fn pro_carry_fresh(app: AppHandle) -> Result<(), String> {
    let base = Sides::from_open().open_base;
    let _ = std::fs::create_dir_all(&base);
    std::fs::write(base.join(DECLINED), "1").map_err(|e| {
        println!("[carry-from-pro] {e}");
        "That didn't save. Try again.".to_string()
    })?;
    app.restart();
}

/// The offer alone, before this build has a data folder: nothing here
/// opens, makes or changes one until the person chooses.
pub fn run_offer(context: tauri::Context<tauri::Wry>) {
    tauri::Builder::default()
        .invoke_handler(tauri::generate_handler![crate::carry_on::moved_away, pro_carry_check, pro_carry_start, pro_carry_fresh])
        .run(context)
        .expect("error while running the offer");
}

// ---- The hosted app, once its data moved ------------------------------------------------

pub(crate) fn pro_marker() -> Option<serde_json::Value> {
    let text = std::fs::read_to_string(crate::app_paths::base_dir().join(MARKER)).ok()?;
    Some(serde_json::from_str(&text).unwrap_or(serde_json::Value::Null))
}

/// The hosted app whose data moved to the open build, or is moving there
/// now: it only says so, and never makes or changes a data folder.
pub fn pro_moved_away() -> bool {
    if crate::own_ai::open_build() {
        return false;
    }
    let moving = Sides::from_open().open_base.join(JOURNAL).exists();
    // Staging is not the hosted app the open build moves from.
    let production = crate::storage::build_env().is_none();
    production && (pro_marker().is_some() || moving)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agents::{Agent, AgentSkill};
    use crate::carry_on::fake::FakeVault;
    use std::collections::BTreeMap;

    const PRO_KEY: [u8; 32] = [5u8; 32];
    const PRO_SVC: &str = "test.sj";
    const OPEN_SVC: &str = "test.sj.open";
    const LOGINS_SVC: &str = "test.sj.logins";
    const OTHER: &str = "0123456789ab";

    fn sides() -> Sides {
        let root = std::env::temp_dir().join(format!("sj-back-{}", uuid::Uuid::new_v4()));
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

    fn agent(id: &str, name: &str, brief: &str, state: &str) -> Agent {
        Agent {
            id: id.into(), name: name.into(), mark: "#346FEE".into(), may_google: true, may_inbox: false, may_card: false, may_memory: true,
            agent_email: Some("agent@example.com".into()), state: state.into(), last_line: None, last_at: None, created_at: "2026-12-01T00:00:00Z".into(), updated_at: "2026-12-01T00:00:00Z".into(), brief: brief.into(),
        }
    }

    /// The account as its server keeps it: Jelly, and a writer whose work
    /// waits for approval.
    fn account() -> AccountAgents {
        let skill = AgentSkill {
            id: "s1".into(), title: "Launch posts".into(), when: String::new(), sites: Vec::new(), version: 2, runs: 3, updated_at: "2026-12-01T10:00:00Z".into(),
            text: "## When to use\nA launch.\n## The route\n1. Draft.".into(), used_by: Vec::new(), derived_from: None,
        };
        AccountAgents {
            agents: vec![
                agent("srv-jelly", "Jelly", "Your chief of staff. Takes any job none of your other agents is for and does it, or gives it to the agent made for it.", "idle"),
                agent("srv-writer", "Writer", "Writes launch posts.", "waiting"),
            ],
            default_id: Some("srv-jelly".into()),
            skills: BTreeMap::from([("srv-writer".to_string(), vec![skill])]),
        }
    }

    /// The hosted app with a signed-in account: in its own folder, or (the
    /// first account) in the hosted app's folder itself.
    fn pro_app(s: &Sides, v: &FakeVault, first: bool) -> PathBuf {
        let slug = if first { crate::accounts::FIRST } else { OTHER };
        let dir = if first { s.pro_base.clone() } else { s.pro_base.join("accounts").join(slug) };
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(s.pro_base.join("account"), slug).unwrap();
        std::fs::write(s.pro_base.join("accounts.json"), format!(r#"{{"me@example.com":"{slug}"}}"#)).unwrap();
        std::fs::write(s.pro_base.join(OWN_AI_FILE), "claude").unwrap();
        std::fs::write(s.pro_base.join(READY), "").unwrap();
        // What every account and the app share: never moved.
        std::fs::write(s.pro_base.join("chime.wav"), b"chime").unwrap();
        std::fs::create_dir_all(s.pro_base.join("accounts").join("someone")).unwrap();
        std::fs::write(s.pro_base.join("accounts").join("someone").join("note"), b"theirs").unwrap();
        std::fs::create_dir_all(dir.join("vectors.lance")).unwrap();
        std::fs::write(dir.join("vectors.lance").join("index"), b"vectors").unwrap();
        std::fs::create_dir_all(dir.join("coding")).unwrap();
        std::fs::write(dir.join("coding").join("j1.json"), r#"{"agent_id":"srv-writer","task":"t"}"#).unwrap();
        let st = Storage::open_file_for_tests(&dir.join(DB_FILE), &PRO_KEY);
        let t1 = st.insert_task("Send Sindhu the deck", None, None, "Mail", None, "deck", None, None, "high", None);
        let t2 = st.insert_task("Pay the invoice", None, None, "Mail", None, "invoice", None, None, "high", None);
        let t3 = st.insert_task("Book the room", None, None, "Mail", None, "room", None, None, "high", None);
        st.update_task_status(&t2.id, "done");
        st.update_task_status(&t3.id, "snoozed");
        st.pickup_put(&crate::storage::PickupRow { id: "p1".into(), task_id: t3.id.clone(), title: "Book it".into(), seen_at: 1, agent_id: Some("srv-jelly".into()), agent_name: Some("Jelly".into()), status: "ready".into(), context: "[]".into(), steps: "[]".into(), updated_at: 1, ..Default::default() });
        st.start_meeting_note("Google Meet", Some("Google Meet with Sindhu"));
        let chat = st.open_session("Smart Jelly", "chat", 1_700_000_000_000);
        st.insert_session_turn(&chat, "user", "what did Sindhu say");
        st.insert_jelly_note("Ideas", "launch on Monday", "typed", None);
        st.with_conn(|c| {
            c.execute("INSERT INTO events (ts_utc, app_name, source_type, content, content_hash, char_count) VALUES (1, 'Mail', 'ax', 'Sindhu wants the deck', 'h', 21)", []).unwrap();
            c.execute("INSERT INTO memory_edges (src_kind, src_id, dst_kind, dst_id, relation, stability, first_seen_at, last_seen_at) VALUES ('person', 'sindhu', 'task', 'deck', 'owes', 1.0, 1, 1)", []).unwrap();
            c.execute("INSERT INTO saved_logins (id, site, username, created_at) VALUES ('l1', 'example.com', 'me', 1)", []).ok();
        });
        st.set_string_setting("agent_turns_srv-writer", r#"[{"id":"x","role":"agent","text":"Here is the draft.","at":"2026-12-01T00:00:00Z"}]"#);
        // The writer has the deck, and its own state says it waits.
        st.set_string_setting("loop_owners", &format!(r#"{{"{}":{{"agent_id":"srv-writer","agent_name":"Writer","at":1}}}}"#, t1.id));
        st.set_string_setting("user_name", "Nishant");
        st.set_bool_setting("first_run_complete", true);
        st.set_string_setting(crate::signin::SESSION_TOKEN_SETTING, "tok");
        st.set_string_setting(crate::signin::SESSION_EMAIL_SETTING, "me@example.com");
        drop(st);
        v.put(PRO_SVC, &pro_key_item(slug), &PRO_KEY);
        v.put(PRO_SVC, "cloud-reasoning-api-key-openai", b"sk-own");
        v.put(PRO_SVC, "calendly-tokens", b"{\"t\":1}");
        v.put(PRO_SVC, "calendly-tokens.staging", b"{\"t\":2}");
        v.put(PRO_SVC, "connector-notion", b"notion");
        v.put(PRO_SVC, "supermemory-tokens", b"sm");
        v.put(PRO_SVC, "line-data-key", b"AAAA");
        v.put(PRO_SVC, "phone-mac-key", b"phone");
        v.put(LOGINS_SVC, &format!("{slug}:l1"), b"secret");
        dir
    }

    const TABLES: [&str; 9] = ["tasks", "dream_pickups", "meeting_notes", "sessions", "session_turns", "jelly_notes", "events", "memory_edges", "saved_logins"];

    fn dump(st: &Storage, table: &str) -> Vec<String> {
        st.with_conn(|c| {
            let mut q = c.prepare(&format!("SELECT * FROM {table} ORDER BY rowid")).unwrap();
            let n = q.column_count();
            q.query_map([], |r| Ok((0..n).map(|i| format!("{:?}", r.get_ref(i).unwrap())).collect::<Vec<_>>().join("|"))).unwrap().map(Result::unwrap).collect()
        })
    }

    fn free(_: &Path) -> bool {
        false
    }

    fn carry(s: &Sides, v: &FakeVault) -> Result<(), Failure> {
        let p = prepare(s, v, &free)?;
        move_in_open(s, v, &p)
    }

    fn move_in_open(s: &Sides, v: &FakeVault, p: &Prepared) -> Result<(), Failure> {
        move_out(s, v, p, &account(), &free)
    }

    fn open_dir(s: &Sides) -> PathBuf {
        s.open_base.join("accounts").join(crate::accounts::LOCAL)
    }

    /// Everything in the hosted app's folder, by path, with its bytes.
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

    #[test]
    fn carrying_on_moves_everything_in_place_with_each_to_dos_state() {
        let _jobs = crate::coding::test_jobs_dir("carry-from-pro-move");
        for first in [false, true] {
            let s = sides();
            let v = FakeVault::default();
            let from = pro_app(&s, &v, first);
            let before = Storage::open_file_for_tests(&from.join(DB_FILE), &PRO_KEY);
            let was: Vec<Vec<String>> = TABLES.iter().map(|t| dump(&before, t)).collect();
            let states: Vec<(String, String)> = before.list_tasks().into_iter().map(|t| (t.id, t.status)).collect();
            let waiting = crate::loop_owner::waiting_with(&before, &account().agents);
            let deck = before.list_tasks().into_iter().find(|t| t.description == "Send Sindhu the deck").unwrap().id;
            assert!(waiting.contains(&deck), "the writer's work waits for approval");
            for (t, rows) in TABLES.iter().zip(&was) {
                assert!(!rows.is_empty(), "{t} has something to carry");
            }
            drop(before);
            assert!(offer_at(&s), "a first launch with the hosted app's data");

            carry(&s, &v).unwrap();
            let to = open_dir(&s);
            assert!(to.join(DB_FILE).is_file());
            assert!(!from.join(DB_FILE).exists(), "a rename, not a copy");
            assert_eq!(std::fs::read(to.join("vectors.lance").join("index")).unwrap(), b"vectors", "the vector index comes along");
            assert!(!s.open_base.join(JOURNAL).exists());
            // What every account shares stays with the hosted app.
            assert_eq!(std::fs::read(s.pro_base.join("chime.wav")).unwrap(), b"chime");
            assert_eq!(std::fs::read(s.pro_base.join("accounts").join("someone").join("note")).unwrap(), b"theirs");
            assert!(s.pro_base.join("accounts.json").is_file() && s.pro_base.join("account").is_file());
            // The keys: the database key under this build's name, theirs
            // under this build's names; never the account's own keys.
            let keys = v.all();
            assert_eq!(keys.get(&(OPEN_SVC.into(), "db-encryption-key-local".into())).unwrap(), &PRO_KEY.to_vec());
            assert_eq!(keys.get(&(OPEN_SVC.into(), "cloud-reasoning-api-key-openai".into())).unwrap(), b"sk-own");
            assert_eq!(keys.get(&(OPEN_SVC.into(), "calendly-tokens.open".into())).unwrap(), b"{\"t\":1}", "production's, not staging's");
            assert_eq!(keys.get(&(OPEN_SVC.into(), "supermemory-tokens.open".into())).unwrap(), b"sm");
            assert_eq!(keys.get(&(OPEN_SVC.into(), "connector-notion".into())).unwrap(), b"notion");
            for own in ["line-data-key", "phone-mac-key", "calendly-tokens", "calendly-tokens.staging"] {
                assert!(!keys.contains_key(&(OPEN_SVC.into(), own.into())), "{own}");
            }
            assert_eq!(keys.get(&(LOGINS_SVC.into(), "local:l1".into())).unwrap(), b"secret");
            assert!(keys.contains_key(&(PRO_SVC.into(), pro_key_item(if first { "first" } else { OTHER }))), "nothing is deleted");
            // This build starts with no account, on their AI; the hosted app steps aside.
            assert_eq!(std::fs::read_to_string(s.open_base.join("account")).unwrap(), "local");
            assert_eq!(std::fs::read_to_string(s.open_base.join(OWN_AI_FILE)).unwrap(), "claude");
            assert!(s.open_base.join(OPEN_STARTED).exists());
            assert!(s.pro_base.join(MARKER).exists() && pro_data(&s.pro_base).is_none());
            assert!(!offer_at(&s), "never offered twice");

            // After the restart: every row as it was, each to-do in its state.
            let after = Storage::open_file_for_tests(&to.join(DB_FILE), &PRO_KEY);
            for (t, rows) in TABLES.iter().zip(&was) {
                assert_eq!(&dump(&after, t), rows, "{t}");
            }
            settle_at(&after, &to.join(CARRIED), "stamp");
            let now: Vec<(String, String)> = after.list_tasks().into_iter().map(|t| (t.id, t.status)).collect();
            assert_eq!(now, states, "same to-dos, same states");
            assert!(after.get_string_setting(crate::signin::SESSION_TOKEN_SETTING, "").is_empty(), "the session is never carried");
            assert!(after.get_string_setting(crate::signin::SESSION_EMAIL_SETTING, "").is_empty());
            // The agents are this computer's, same ids, Jelly the default.
            let local = crate::local_agents::kept(&after);
            assert_eq!(local.iter().map(|a| a.id.as_str()).collect::<Vec<_>>(), vec!["srv-jelly", "srv-writer"]);
            assert_eq!(crate::local_agents::default_id(&after).as_deref(), Some("srv-jelly"));
            let w = local.iter().find(|a| a.id == "srv-writer").unwrap();
            assert_eq!((w.name.as_str(), w.mark.as_str(), w.brief.as_str(), w.may_memory), ("Writer", "#346FEE", "Writes launch posts.", true));
            // Google now works on this computer (local_actions.rs); the inbox,
            // the card and the agent's address are the server's.
            assert!(!w.may_inbox && !w.may_card && w.agent_email.is_none(), "what only the server gives is left off");
            // Its chat, its skill, its to-do, its Dream row and its job stay with it.
            let turns = crate::agents::kept_turns(&after, "srv-writer");
            assert!(turns.iter().any(|t| t.text == "Here is the draft."));
            let skills = crate::agent_context::skills_from_turns(&turns);
            assert!(skills.iter().any(|k| k.title == "Launch posts" && k.text.as_deref().is_some_and(|t| t.contains("The route"))), "its skill");
            assert_eq!(after.pickup_get("p1").unwrap().agent_id.as_deref(), Some("srv-jelly"));
            assert!(std::fs::read_to_string(to.join("coding").join("j1.json")).unwrap().contains("srv-writer"));
            // What waited for approval still waits, with the agents here.
            assert_eq!(crate::loop_owner::waiting_with(&after, &crate::local_agents::list(&after)), waiting, "as it was");
            assert!(crate::loop_settle::all(&after).contains_key(&deck), "kept by its own record, the agent here being idle");
            // Onboarding goes on past their name.
            assert!(!after.get_bool_setting("first_run_complete", true));
            assert_eq!(after.get_string_setting("onboarding_step", ""), "apps");
            let c = read_carried(&to.join(CARRIED)).unwrap();
            assert_eq!((c.stage.as_str(), c.agents_total), (STAGE_SETTLED, 2));
            assert!(c.from.agents.is_empty(), "briefs live in the encrypted database only");
            // Once only.
            settle_at(&after, &to.join(CARRIED), "other");
            assert_eq!(after.get_string_setting("onboarding_install", ""), "stamp");
            drop(after);
            cleanup(&s);
        }
    }

    #[test]
    fn a_failure_at_any_step_puts_everything_back() {
        let _jobs = crate::coding::test_jobs_dir("carry-from-pro-fail");
        for first in [false, true] {
            for at in ["keys", "renamed", "carried", "marker"] {
                let s = sides();
                let v = FakeVault::default();
                let from = pro_app(&s, &v, first);
                // A folder an earlier copy left: put aside, never lost.
                std::fs::create_dir_all(&s.open_base).unwrap();
                std::fs::write(s.open_base.join(crate::carry_on::MARKER), "{}").unwrap();
                v.put(OPEN_SVC, "db-encryption-key-local", &[1u8; 32]);
                let keys_before = v.all();
                let pro_before = files_under(&s.pro_base);
                let open_before = files_under(&s.open_base);
                FAIL_AT.with(|f| f.set(Some(at)));
                let r = carry(&s, &v);
                FAIL_AT.with(|f| f.set(None));
                assert!(matches!(r, Err(Failure::Failed(_))), "{at}");
                assert_eq!(v.all(), keys_before, "{first} {at}: no key added, lost or changed");
                assert_eq!(files_under(&s.pro_base), pro_before, "{first} {at}: the hosted app as it was");
                assert_eq!(files_under(&s.open_base), open_before, "{first} {at}: this build as it was");
                assert!(!open_dir(&s).exists(), "{first} {at}: no folder left behind");
                let st = Storage::open_file_for_tests(&from.join(DB_FILE), &PRO_KEY);
                assert_eq!(st.list_tasks().len(), 3, "{at}");
                drop(st);
                cleanup(&s);
            }
        }
    }

    #[test]
    fn an_old_key_here_is_kept_before_it_is_replaced() {
        let s = sides();
        let v = FakeVault::default();
        pro_app(&s, &v, false);
        v.put(OPEN_SVC, "db-encryption-key-local", &[1u8; 32]);
        std::fs::create_dir_all(open_dir(&s)).unwrap();
        std::fs::write(open_dir(&s).join("left"), b"from before").unwrap();
        carry(&s, &v).unwrap();
        let kept: Vec<_> = v.all().into_iter().filter(|((svc, a), _)| svc == OPEN_SVC && a.starts_with("db-encryption-key-local-before-")).collect();
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].1, vec![1u8; 32]);
        let aside: Vec<_> = std::fs::read_dir(s.open_base.join("accounts")).unwrap().flatten().filter(|e| e.file_name().to_string_lossy().starts_with("local-before-")).collect();
        assert_eq!(std::fs::read(aside[0].path().join("left")).unwrap(), b"from before");
        cleanup(&s);
    }

    #[test]
    fn a_crash_midway_is_put_back_at_the_next_launch() {
        let s = sides();
        let v = FakeVault::default();
        let from = pro_app(&s, &v, false);
        let keys_before = v.all();
        carry(&s, &v).unwrap();
        // As if the app died after the rename, before the journal went.
        let to = open_dir(&s);
        let j = Journal {
            made: vec![(OPEN_SVC.into(), "db-encryption-key-local".into())],
            dirs: vec![s.open_base.join("accounts")],
            renamed: vec![(from.clone(), to.clone())],
            files: vec![(to.join(CARRIED), None), (s.pro_base.join(MARKER), None)],
            ..Default::default()
        };
        write_journal(&s, &j).unwrap();
        assert!(recover_at(&s, &v));
        assert!(from.join(DB_FILE).is_file() && !to.exists() && !s.pro_base.join(MARKER).exists());
        assert!(!v.all().contains_key(&(OPEN_SVC.into(), "db-encryption-key-local".into())));
        assert!(keys_before.iter().all(|(k, val)| v.all().get(k) == Some(val)));
        assert!(!recover_at(&s, &v), "nothing left to put back");
        cleanup(&s);
    }

    #[test]
    fn a_running_smart_jelly_pro_or_a_refused_key_changes_nothing() {
        let s = sides();
        let v = FakeVault::default();
        let from = pro_app(&s, &v, false);
        assert!(matches!(prepare(&s, &v, &|_: &Path| true), Err(Failure::Running)));
        // Opened while the agents were read.
        let p = prepare(&s, &v, &free).unwrap();
        assert!(matches!(move_out(&s, &v, &p, &account(), &|_: &Path| true), Err(Failure::Running)));
        assert!(from.join(DB_FILE).is_file() && !s.pro_base.join(MARKER).exists() && !open_dir(&s).exists());
        let denied = FakeVault { denied: Some((PRO_SVC.into(), pro_key_item(OTHER))), ..Default::default() };
        for ((svc, acct), val) in v.all() {
            denied.put(&svc, &acct, &val);
        }
        assert!(matches!(prepare(&s, &denied, &free), Err(Failure::Failed(_))));
        // A key that does not open the database stops it before anything moves.
        let wrong = FakeVault::default();
        wrong.put(PRO_SVC, &pro_key_item(OTHER), &[9u8; 32]);
        assert!(matches!(prepare(&s, &wrong, &free), Err(Failure::Failed(_))));
        assert!(from.join(DB_FILE).is_file());
        cleanup(&s);
    }

    #[test]
    fn only_a_first_launch_with_an_accounts_unmoved_data_is_offered() {
        let s = sides();
        assert!(!offer_at(&s), "no hosted app here");
        let v = FakeVault::default();
        pro_app(&s, &v, false);
        assert!(offer_at(&s));
        // A hosted build too old to understand a move (1.0.0) is never offered.
        std::fs::remove_file(s.pro_base.join(READY)).unwrap();
        assert!(!offer_at(&s), "hosted app without {READY}");
        std::fs::write(s.pro_base.join(READY), "").unwrap();
        assert!(offer_at(&s));
        // Not an account's folder: the hosted app's own no-account one.
        std::fs::write(s.pro_base.join("account"), "local").unwrap();
        assert!(!offer_at(&s));
        std::fs::write(s.pro_base.join("account"), OTHER).unwrap();
        // A folder no account owns.
        std::fs::write(s.pro_base.join("accounts.json"), "{}").unwrap();
        assert!(!offer_at(&s));
        std::fs::write(s.pro_base.join("accounts.json"), format!(r#"{{"me@example.com":"{OTHER}"}}"#)).unwrap();
        // Not a first launch, or turned down.
        std::fs::create_dir_all(&s.open_base).unwrap();
        for used in [OPEN_STARTED, OWN_AI_FILE, "account", "accounts.json", DECLINED] {
            std::fs::write(s.open_base.join(used), "x").unwrap();
            assert!(!offer_at(&s), "{used}");
            std::fs::remove_file(s.open_base.join(used)).unwrap();
        }
        assert!(offer_at(&s));
        cleanup(&s);
    }

    #[test]
    fn vault_names_follow_the_build_and_one_build_keys_stay_put() {
        assert_eq!(open_name("calendly-tokens", None).as_deref(), Some("calendly-tokens.open"));
        assert_eq!(open_name("calendly-tokens.staging", None), None, "staging's own");
        assert_eq!(open_name("calendly-tokens.staging", Some("staging")).as_deref(), Some("calendly-tokens.open"));
        assert_eq!(open_name("calendly-tokens", Some("staging")), None, "production's own");
        assert_eq!(open_name("google_connector", None).as_deref(), Some("google_connector.open"));
        assert_eq!(open_name("connector-notion", None).as_deref(), Some("connector-notion"));
        assert_eq!(open_name("cloud-reasoning-api-key-openai", None).as_deref(), Some("cloud-reasoning-api-key-openai"));
        for own in ["db-encryption-key", "db-encryption-key-0123456789ab", "line-data-key", "phone-mac-key"] {
            assert_eq!(open_name(own, None), None, "{own}");
        }
    }

    /// Board 344, then 343 back, then 344 again: each move finds the data,
    /// each marker is taken away by the move back, and nothing is lost.
    #[test]
    fn there_and_back_and_there_again() {
        let _jobs = crate::coding::test_jobs_dir("carry-from-pro-back");
        let s = sides();
        let v = FakeVault::default();
        let from = pro_app(&s, &v, true);
        let before = Storage::open_file_for_tests(&from.join(DB_FILE), &PRO_KEY);
        let was: Vec<Vec<String>> = TABLES.iter().map(|t| dump(&before, t)).collect();
        drop(before);

        // There: into the open build.
        carry(&s, &v).unwrap();
        let open = Storage::open_file_for_tests(&open_dir(&s).join(DB_FILE), &PRO_KEY);
        settle_at(&open, &open_dir(&s).join(CARRIED), "stamp");
        // Work done in the open build: a new agent of its own.
        let mine = crate::local_agents::create(&open, "Researcher", "#346FEE", "Finds things.", true);
        drop(open);

        // Back: board 343 finds it, and the hosted app opens as itself again.
        assert!(s.pro_base.join(MARKER).exists());
        let who = crate::carry_on::Who { email: "me@example.com".into(), token: "tok2".into() };
        let slug = crate::carry_on::move_in(&s, &v, &who, &free).unwrap();
        assert!(!s.pro_base.join(MARKER).exists(), "the hosted app is itself again");
        assert!(s.open_base.join(crate::carry_on::MARKER).exists(), "the open build steps aside");
        let pro_dir = s.pro_base.join("accounts").join(&slug);
        let back = Storage::open_file_for_tests(&pro_dir.join(DB_FILE), &PRO_KEY);
        for (t, rows) in TABLES.iter().zip(&was) {
            assert_eq!(&dump(&back, t), rows, "{t} came back as it was");
        }
        // The account's own agents are kept, not made twice; only the new one is made.
        let server: HashSet<String> = account().agents.into_iter().map(|a| a.id).collect();
        let local = crate::local_agents::kept(&back);
        let default = crate::local_agents::default_id(&back);
        drop(back);
        let steps = crate::carry_on::agent_steps_for_tests(&local, default.as_deref(), Some("srv-jelly"), &server);
        assert_eq!(steps, vec![("srv-jelly".to_string(), "default"), ("srv-writer".to_string(), "keep"), (mine.id.clone(), "create")]);

        // And there again: the open build's marker goes, the hosted app's comes.
        assert_eq!(pro_data(&s.pro_base).map(|(s, _)| s), Some(slug.clone()));
        let p = prepare(&s, &v, &free).unwrap();
        move_in_open(&s, &v, &p).unwrap();
        assert!(!s.open_base.join(crate::carry_on::MARKER).exists(), "the open build opens as itself again");
        assert!(s.pro_base.join(MARKER).exists());
        assert!(open_dir(&s).join(DB_FILE).is_file());
        let again = Storage::open_file_for_tests(&open_dir(&s).join(DB_FILE), &PRO_KEY);
        assert_eq!(dump(&again, "tasks"), was[0]);
        drop(again);
        cleanup(&s);
    }

    /// "Bring it back here" in the open build whose data went to the hosted
    /// app: only then, only with the hosted app quit, and it is this move.
    #[test]
    fn bring_it_back_here_runs_this_move_again_once_smart_jelly_pro_is_quit() {
        let _jobs = crate::coding::test_jobs_dir("carry-from-pro-bring-back");
        let s = sides();
        let v = FakeVault::default();
        pro_app(&s, &v, false);
        // Nothing went to the hosted app from here: nothing to bring back.
        assert!(!back_at(&s));
        assert!(matches!(back_check_at(&s, &free), Err(Failure::Failed(_))));

        // There (this move), then back to the hosted app (board 343).
        carry(&s, &v).unwrap();
        assert!(!back_at(&s), "the data is here");
        let who = crate::carry_on::Who { email: "me@example.com".into(), token: "tok2".into() };
        let slug = crate::carry_on::move_in(&s, &v, &who, &free).unwrap();
        assert!(back_at(&s), "the open app says where it went, and can bring it back");

        // The hosted app is running: refused, and nothing changes.
        assert_eq!(back_check_at(&s, &|_: &Path| true), Err(Failure::Running));
        assert!(s.open_base.join(crate::carry_on::MARKER).exists() && !s.pro_base.join(MARKER).exists());
        assert!(!open_dir(&s).exists());

        // Quit: the same journaled move, the same dialog's "Carry on".
        back_check_at(&s, &free).unwrap();
        let p = prepare(&s, &v, &free).unwrap();
        move_in_open(&s, &v, &p).unwrap();
        assert!(open_dir(&s).join(DB_FILE).is_file());
        assert!(!s.pro_base.join("accounts").join(&slug).join(DB_FILE).exists(), "a rename, not a copy");
        assert!(!s.open_base.join(crate::carry_on::MARKER).exists(), "the open build opens as itself again");
        assert!(s.pro_base.join(MARKER).exists());
        assert!(!back_at(&s), "not offered twice");
        cleanup(&s);
    }

    /// The encrypted vector index moves with the data, from an account's
    /// own folder and from the hosted app's folder itself (the first
    /// account, moved file by file), and opens with the key carried over.
    #[test]
    fn the_encrypted_vector_index_moves_and_still_searches() {
        use crate::vector_store::VectorStore;
        let _jobs = crate::coding::test_jobs_dir("carry-from-pro-vectors");
        for first in [false, true] {
            let s = sides();
            let v = FakeVault::default();
            let from = pro_app(&s, &v, first);
            let dim = 16;
            let rows: Vec<(i64, Vec<f32>)> = (0..20).map(|i| (i, (0..dim).map(|j| ((i * 31 + j as i64) % 7) as f32 - 3.0).collect())).collect();
            let index = crate::rt::block_on(VectorStore::open_in(&from, dim, &PRO_KEY));
            crate::rt::block_on(index.upsert_many(&rows)).unwrap();
            crate::rt::block_on(index.replace_questions("note", "n1", &[("pick up the keys".into(), rows[4].1.clone())])).unwrap();
            let before = crate::rt::block_on(index.search(&rows[3].1, 5));
            drop(index);

            carry(&s, &v).unwrap();
            let to = open_dir(&s);
            assert!(!from.join(crate::vector_store::FILE_NAME).exists(), "first={first}: moved, not copied");
            let key = v.get(OPEN_SVC, "db-encryption-key-local").unwrap().unwrap();
            let index = crate::rt::block_on(VectorStore::open_in(&to, dim, &key));
            assert_eq!(crate::rt::block_on(index.row_count()), 20, "first={first}");
            assert_eq!(crate::rt::block_on(index.search(&rows[3].1, 5)), before, "first={first}");
            assert_eq!(crate::rt::block_on(index.search_questions_of(&rows[4].1, &["note"], 1))[0].1, "n1");
            drop(index);
            cleanup(&s);
        }
    }

    #[test]
    fn the_words_hold_no_dash() {
        for w in [QUIT_PRO_FIRST, QUIT_PRO_FIRST_BACK, DIDNT_WORK] {
            assert!(!w.contains('\u{2014}') && !w.contains('\u{2013}'), "{w}");
        }
    }
}
