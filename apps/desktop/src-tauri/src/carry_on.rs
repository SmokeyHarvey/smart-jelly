//! "Carry on where you left off" (board 343, owner 2026-12-02): the open
//! build's data becomes the signed-in Smart Jelly Pro account's, in place.
//! Owner: "automatic memory sync & same to-do with their state (most
//! important) & agents, dreams, meetings, etc all same as it was with open
//! app". Nothing to choose and nothing lost.
//!
//! 1. Before a restart (`carry_on_start`): the open app must not hold its
//!    database. Its database key and its other saved keys are read from its
//!    vault and saved under this build's names, never over one this build
//!    has. Its account folder is renamed into this build's `accounts/`
//!    under a new slug (one volume: a rename, no copy). The open folder gets
//!    a marker, the account points at the new folder with its session left
//!    for it, and the app restarts into it. A journal lists each change
//!    before it is made, so a failure, or a crash, puts every one back.
//! 2. After the restart (`after_restart`, before anything else reads the
//!    data): what was queued for sync with no account is dropped and
//!    everything is queued to go up; onboarding goes on past what the open
//!    app already asked.
//! 3. Once signed in (`finish_later`): the open app's agents are made on the
//!    server, its "Jelly" is the account's default one, and each old agent
//!    id in the data becomes the new one, so chats, jobs and to-dos stay
//!    with their agent.

use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Manager, State};

use crate::agents::Agent;
use crate::storage::Storage;

/// In the open build's folder once its data moved: the open app then only
/// says where it went (`moved_away`).
pub(crate) const MARKER: &str = "moved-to-pro";
/// In this build's folder while a move is under way.
const JOURNAL: &str = "carry-on.journal";
/// In the moved folder: what is left to do after the restart.
const CARRIED: &str = "carried-from-open.json";
pub(crate) const DB_FILE: &str = "jellysync.db";
pub(crate) const DB_KEY_ITEM: &str = "db-encryption-key";
/// The open build's JELLY_ENV.
pub(crate) const OPEN_ENV: &str = "open";

// ---- words people read ------------------------------------------------------------------

pub const QUIT_FIRST: &str = "Quit Smart Jelly first, then press Carry on.";
pub const QUIT_FIRST_BACK: &str = "Quit Smart Jelly first, then press Bring it back here.";
pub const DIDNT_WORK: &str = "That didn't work. Nothing was changed.";

// ---- where things are ---------------------------------------------------------------

/// Both builds' folders and vault names.
pub(crate) struct Sides {
    pub open_base: PathBuf,
    pub pro_base: PathBuf,
    pub open_service: String,
    pub pro_service: String,
    /// Saved logins, one vault for every build, each item named by its slug.
    pub logins_service: String,
    /// This build's JELLY_ENV: None for production, "staging".
    pub pro_env: Option<String>,
}

impl Sides {
    fn real() -> Self {
        let pro_base = crate::app_paths::base_dir();
        Sides {
            open_base: pro_base.with_file_name(format!("{}-{OPEN_ENV}", crate::app_paths::FOLDER)),
            pro_base,
            open_service: format!("{}.{OPEN_ENV}", crate::keychain::SERVICE),
            pro_service: crate::keychain::service().to_string(),
            logins_service: format!("{}.logins", crate::keychain::SERVICE),
            pro_env: crate::storage::build_env().map(str::to_string),
        }
    }

    /// The same, seen from the open build (carry_from_pro.rs, board 344):
    /// Smart Jelly Pro is the production build.
    pub(crate) fn from_open() -> Self {
        let pro_base = crate::app_paths::shared_dir();
        Sides {
            open_base: pro_base.with_file_name(format!("{}-{OPEN_ENV}", crate::app_paths::FOLDER)),
            pro_base,
            open_service: format!("{}.{OPEN_ENV}", crate::keychain::SERVICE),
            pro_service: crate::keychain::SERVICE.to_string(),
            logins_service: format!("{}.logins", crate::keychain::SERVICE),
            pro_env: None,
        }
    }
}

/// The open build's data folder and its slug, when it has data and has not
/// moved. Its data is always under `accounts/` (accounts::start_local).
fn open_data(open_base: &Path) -> Option<(String, PathBuf)> {
    if open_base.join(MARKER).exists() {
        return None;
    }
    let s = std::fs::read_to_string(open_base.join("account")).unwrap_or_default();
    let s = s.trim();
    let slug = if s.is_empty() || !s.chars().all(|c| c.is_ascii_alphanumeric()) { crate::accounts::LOCAL } else { s };
    if slug == crate::accounts::FIRST {
        return None;
    }
    let dir = open_base.join("accounts").join(slug);
    dir.join(DB_FILE).is_file().then(|| (slug.to_string(), dir))
}

/// The vault name an open build's item has here; None for what belongs to
/// one build only: database keys (the one in use is moved by name), the
/// account's data key and this computer's phone key.
fn pro_name(open_account: &str, pro_env: Option<&str>) -> Option<String> {
    if open_account.starts_with(DB_KEY_ITEM) || open_account == crate::line::DATA_KEY_ACCOUNT || open_account == "phone-mac-key" {
        return None;
    }
    Some(match open_account.strip_suffix(&format!(".{OPEN_ENV}")) {
        Some(base) => match pro_env {
            Some(env) => format!("{base}.{env}"),
            None => base.to_string(),
        },
        None => open_account.to_string(),
    })
}

// ---- the vault ------------------------------------------------------------------------

/// The Keychain, or the Credential Manager, by service and account.
pub(crate) trait Vault {
    /// Every account under `service`, without reading a value (no prompt).
    fn list(&self, service: &str) -> Result<Vec<String>, String>;
    /// Ok(None) only when there is no such item; any other failure (a
    /// prompt said no) is an error.
    fn get(&self, service: &str, account: &str) -> Result<Option<Vec<u8>>, String>;
    fn set(&self, service: &str, account: &str, value: &[u8]) -> Result<(), String>;
    fn delete(&self, service: &str, account: &str);
}

pub(crate) struct RealVault;

#[cfg(target_os = "macos")]
impl Vault for RealVault {
    fn list(&self, service: &str) -> Result<Vec<String>, String> {
        use security_framework::item::{ItemClass, ItemSearchOptions, Limit};
        match ItemSearchOptions::new().class(ItemClass::generic_password()).service(service).load_attributes(true).limit(Limit::All).search() {
            Ok(items) => Ok(items.iter().filter_map(|r| r.simplify_dict()).filter_map(|d| d.get("acct").cloned()).collect()),
            Err(e) if e.code() == security_framework_sys::base::errSecItemNotFound => Ok(Vec::new()),
            Err(e) => Err(format!("{e:?}")),
        }
    }
    fn get(&self, service: &str, account: &str) -> Result<Option<Vec<u8>>, String> {
        match security_framework::passwords::get_generic_password(service, account) {
            Ok(v) => Ok(Some(v)),
            Err(e) if e.code() == security_framework_sys::base::errSecItemNotFound => Ok(None),
            Err(e) => Err(format!("{e:?}")),
        }
    }
    fn set(&self, service: &str, account: &str, value: &[u8]) -> Result<(), String> {
        security_framework::passwords::set_generic_password(service, account, value).map_err(|e| format!("{e:?}"))
    }
    fn delete(&self, service: &str, account: &str) {
        let _ = security_framework::passwords::delete_generic_password(service, account);
    }
}

#[cfg(windows)]
impl Vault for RealVault {
    fn list(&self, service: &str) -> Result<Vec<String>, String> {
        crate::keychain::win::list_accounts(service).map_err(|e| e.to_string())
    }
    fn get(&self, service: &str, account: &str) -> Result<Option<Vec<u8>>, String> {
        match crate::keychain::win::get_generic_password(service, account) {
            Ok(v) => Ok(Some(v)),
            Err(e) if e.not_found() => Ok(None),
            Err(e) => Err(e.to_string()),
        }
    }
    fn set(&self, service: &str, account: &str, value: &[u8]) -> Result<(), String> {
        crate::keychain::win::set_generic_password(service, account, value).map_err(|e| e.to_string())
    }
    fn delete(&self, service: &str, account: &str) {
        let _ = crate::keychain::win::delete_generic_password(service, account);
    }
}

// ---- is the open app running ----------------------------------------------------------------

/// Whether another process holds the database: the open app keeps a lock
/// on it for as long as it runs (storage.rs, `unix-excl`), and a folder
/// renamed under a running app would go on being written.
#[cfg(unix)]
pub(crate) fn held_elsewhere(db: &Path) -> bool {
    use std::os::unix::io::AsRawFd;
    let Ok(f) = std::fs::OpenOptions::new().read(true).write(true).open(db) else { return false };
    // SAFETY: a plain struct, zeroed then filled; fcntl only reads and
    // writes it for the call.
    let mut lock: libc::flock = unsafe { std::mem::zeroed() };
    lock.l_type = libc::F_WRLCK as _;
    lock.l_whence = libc::SEEK_SET as _;
    // SQLite's lock bytes: the pending byte, the reserved byte and the
    // shared range after them.
    lock.l_start = 0x4000_0000;
    lock.l_len = 0x200;
    // SAFETY: `f` is open for the call and `lock` is a valid flock.
    let r = unsafe { libc::fcntl(f.as_raw_fd(), libc::F_GETLK, &mut lock) };
    r == 0 && lock.l_type as i32 != libc::F_UNLCK as i32
}

/// Windows refuses a file open for no sharing while another app has it.
#[cfg(windows)]
pub(crate) fn held_elsewhere(db: &Path) -> bool {
    use std::os::windows::fs::OpenOptionsExt;
    db.exists() && std::fs::OpenOptions::new().read(true).share_mode(0).open(db).is_err()
}

// ---- the move -------------------------------------------------------------------------------

/// Each change before it is made, so `undo` can put it back.
#[derive(Serialize, Deserialize, Default, Debug)]
struct Journal {
    from: PathBuf,
    to: PathBuf,
    /// Vault items this move made: (service, account).
    made: Vec<(String, String)>,
    renamed: bool,
    carried: bool,
    marker: bool,
    /// The account files as they were, by name; None when absent.
    place_before: BTreeMap<String, Option<String>>,
    placed: bool,
    /// Smart Jelly Pro's "moved to Smart Jelly" marker as it was, once
    /// taken away (board 344's move, coming back).
    #[serde(default)]
    pro_marker: Option<String>,
}

#[derive(Debug, PartialEq)]
pub(crate) enum Failure {
    /// The open app is running: the person quits it and tries again.
    Running,
    Failed(String),
}

pub(crate) struct Who {
    pub email: String,
    pub token: String,
}

fn write_journal(s: &Sides, j: &Journal) -> Result<(), String> {
    std::fs::write(s.pro_base.join(JOURNAL), serde_json::to_string(j).unwrap_or_default()).map_err(|e| format!("journal: {e}"))
}

/// Puts back each change the journal lists, newest first.
fn undo(s: &Sides, v: &dyn Vault, j: &Journal) {
    if j.placed {
        for name in crate::accounts::PLACE_FILES {
            let path = s.pro_base.join(name);
            match j.place_before.get(name).cloned().flatten() {
                Some(text) => {
                    let _ = std::fs::write(&path, text);
                }
                None => {
                    let _ = std::fs::remove_file(&path);
                }
            }
        }
    }
    if let Some(text) = &j.pro_marker {
        let _ = std::fs::write(s.pro_base.join(crate::carry_from_pro::MARKER), text);
    }
    if j.marker {
        let _ = std::fs::remove_file(s.open_base.join(MARKER));
    }
    if j.renamed && j.to.exists() && !j.from.exists() {
        if let Err(e) = std::fs::rename(&j.to, &j.from) {
            println!("[carry-on] could not move {} back: {e}", j.to.display());
        }
    }
    if j.carried {
        let _ = std::fs::remove_file(j.from.join(CARRIED));
    }
    for (service, account) in j.made.iter().rev() {
        v.delete(service, account);
    }
    let _ = std::fs::remove_file(s.pro_base.join(JOURNAL));
}

/// A move cut short by a crash is put back, before anything opens a folder.
pub(crate) fn recover_at(s: &Sides, v: &dyn Vault) -> bool {
    let Ok(text) = std::fs::read_to_string(s.pro_base.join(JOURNAL)) else { return false };
    match serde_json::from_str::<Journal>(&text) {
        Ok(j) => undo(s, v, &j),
        Err(_) => {
            let _ = std::fs::remove_file(s.pro_base.join(JOURNAL));
        }
    }
    true
}

/// At launch, each build its own move: the open build's is board 344's.
pub fn recover_unfinished() {
    if crate::own_ai::open_build() {
        return crate::carry_from_pro::recover_unfinished();
    }
    if recover_at(&Sides::real(), &RealVault) {
        println!("[carry-on] a move that did not finish was put back");
    }
}

/// Opens the open build's database with its key, changing nothing: the
/// key is proved before anything moves. Gives the saved logins' ids. A
/// database another app holds is the open app running.
pub(crate) fn opens_with(db: &Path, key: &[u8]) -> Result<Vec<String>, Failure> {
    let failed = |what: &str, e: rusqlite::Error| match e.sqlite_error_code() {
        Some(rusqlite::ErrorCode::DatabaseBusy | rusqlite::ErrorCode::DatabaseLocked) => Failure::Running,
        _ => Failure::Failed(format!("{what}: {e}")),
    };
    let conn = rusqlite::Connection::open(db).map_err(|e| failed("open", e))?;
    let hex: String = key.iter().map(|b| format!("{b:02x}")).collect();
    conn.pragma_update(None, "key", format!("x'{hex}'")).map_err(|e| failed("key", e))?;
    conn.query_row("SELECT count(*) FROM sqlite_master", [], |r| r.get::<_, i64>(0)).map_err(|e| failed("the key does not open it", e))?;
    let ids = conn
        .prepare("SELECT id FROM saved_logins")
        .and_then(|mut st| st.query_map([], |r| r.get::<_, String>(0)).map(|it| it.filter_map(Result::ok).collect()))
        .unwrap_or_default();
    Ok(ids)
}

/// A slug no folder and no database key here uses yet.
fn pick_slug(s: &Sides, pro_items: &HashSet<String>, email: &str) -> String {
    let free = |slug: &str| !s.pro_base.join("accounts").join(slug).exists() && !pro_items.contains(&format!("{DB_KEY_ITEM}-{slug}"));
    let first = crate::accounts::slug_for(email);
    if free(&first) {
        return first;
    }
    loop {
        let slug: String = uuid::Uuid::new_v4().simple().to_string().chars().take(12).collect();
        if free(&slug) {
            return slug;
        }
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

/// The move itself. Ok gives the new slug; nothing is changed on Err.
pub(crate) fn move_in(s: &Sides, v: &dyn Vault, who: &Who, held: &dyn Fn(&Path) -> bool) -> Result<String, Failure> {
    let Some((open_slug, from)) = open_data(&s.open_base) else { return Err(Failure::Failed("no open data here".into())) };
    if held(&from.join(DB_FILE)) {
        return Err(Failure::Running);
    }
    let key_item = format!("{DB_KEY_ITEM}-{open_slug}");
    let key = match v.get(&s.open_service, &key_item) {
        Ok(Some(k)) if k.len() == 32 => k,
        Ok(_) => return Err(Failure::Failed("no database key for the open build".into())),
        Err(e) => return Err(Failure::Failed(format!("the open build's key could not be read: {e}"))),
    };
    let logins = opens_with(&from.join(DB_FILE), &key)?;
    let pro_items: HashSet<String> = v.list(&s.pro_service).map_err(Failure::Failed)?.into_iter().collect();
    let slug = pick_slug(s, &pro_items, &who.email);
    let to = s.pro_base.join("accounts").join(&slug);

    // What to copy: the key under the new folder's name, and each other
    // saved key this build does not have yet.
    let mut copies: Vec<(String, String, String, String)> = vec![(s.open_service.clone(), key_item, s.pro_service.clone(), format!("{DB_KEY_ITEM}-{slug}"))];
    for account in v.list(&s.open_service).map_err(Failure::Failed)? {
        if let Some(name) = pro_name(&account, s.pro_env.as_deref()).filter(|n| !pro_items.contains(n)) {
            copies.push((s.open_service.clone(), account, s.pro_service.clone(), name));
        }
    }
    let login_items: HashSet<String> = v.list(&s.logins_service).map_err(Failure::Failed)?.into_iter().collect();
    for id in logins {
        let (src, dst) = (format!("{open_slug}:{id}"), format!("{slug}:{id}"));
        if login_items.contains(&src) && !login_items.contains(&dst) {
            copies.push((s.logins_service.clone(), src, s.logins_service.clone(), dst));
        }
    }

    let mut j = Journal { from: from.clone(), to: to.clone(), ..Default::default() };
    for name in crate::accounts::PLACE_FILES {
        j.place_before.insert(name.to_string(), std::fs::read_to_string(s.pro_base.join(name)).ok());
    }
    let _ = std::fs::create_dir_all(s.pro_base.join("accounts"));
    write_journal(s, &j).map_err(Failure::Failed)?;

    let mut run = || -> Result<(), String> {
        for (src_service, src, dst_service, dst) in &copies {
            let Some(value) = v.get(src_service, src)? else { continue };
            j.made.push((dst_service.clone(), dst.clone()));
            write_journal(s, &j)?;
            v.set(dst_service, dst, &value)?;
            // Read back: a write that said yes is not proof it landed.
            if v.get(dst_service, dst)?.as_deref() != Some(value.as_slice()) {
                return Err(format!("{dst} did not read back the same"));
            }
        }
        step("keys")?;
        j.renamed = true;
        write_journal(s, &j)?;
        std::fs::rename(&from, &to).map_err(|e| format!("rename: {e}"))?;
        step("renamed")?;
        j.carried = true;
        write_journal(s, &j)?;
        let carried = Carried { stage: STAGE_MOVED.into(), at: crate::jobs::now_ms() as i64, ..Default::default() };
        std::fs::write(to.join(CARRIED), serde_json::to_string(&carried).unwrap_or_default()).map_err(|e| format!("carried: {e}"))?;
        j.marker = true;
        write_journal(s, &j)?;
        let by = serde_json::json!({ "scheme": pro_scheme(s.pro_env.as_deref()), "at": crate::jobs::now_ms() as i64 });
        std::fs::write(s.open_base.join(MARKER), by.to_string()).map_err(|e| format!("marker: {e}"))?;
        // Back from the open build (board 344): this build opens as itself
        // again, and the next move can go the other way.
        let pro_marker = s.pro_base.join(crate::carry_from_pro::MARKER);
        if let Ok(text) = std::fs::read_to_string(&pro_marker) {
            j.pro_marker = Some(text);
            write_journal(s, &j)?;
            std::fs::remove_file(&pro_marker).map_err(|e| format!("pro marker: {e}"))?;
        }
        step("marker")?;
        j.placed = true;
        write_journal(s, &j)?;
        crate::accounts::assign_at(&s.pro_base, &who.email, &slug, &who.token).map_err(|e| format!("account: {e}"))?;
        step("placed")?;
        Ok(())
    };
    match run() {
        Ok(()) => {
            let _ = std::fs::remove_file(s.pro_base.join(JOURNAL));
            Ok(slug)
        }
        Err(e) => {
            undo(s, v, &j);
            Err(Failure::Failed(e))
        }
    }
}

/// This build's own link, which the open app opens to hand over.
fn pro_scheme(env: Option<&str>) -> String {
    match env {
        Some(e) => format!("smartjelly-{e}"),
        None => "smartjelly".to_string(),
    }
}

// ---- after the restart -------------------------------------------------------------------

const STAGE_MOVED: &str = "moved";
const STAGE_SETTLED: &str = "settled";
const STAGE_DONE: &str = "done";

#[derive(Serialize, Deserialize, Default, Clone, Debug)]
struct Carried {
    stage: String,
    at: i64,
    /// Old agent id to the account's, as each one is made.
    #[serde(default)]
    agents: BTreeMap<String, String>,
    #[serde(default)]
    agents_total: usize,
    /// "You're on Smart Jelly Pro" was shown.
    #[serde(default)]
    shown: bool,
}

/// One change to the file at a time: startup, the agents and the screen.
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

/// Where onboarding goes on: past the name and the reading choice when the
/// open app already has them. Permissions are asked, as for any new app.
pub(crate) fn resume_step(storage: &Storage) -> &'static str {
    if storage.get_string_setting("user_name", "").trim().is_empty() {
        "about"
    } else if !crate::reading::chosen(storage) {
        "apps"
    } else {
        "permissions"
    }
}

/// Run once the moved database is open, before setup reads it.
pub fn after_restart(storage: &Storage) {
    if crate::own_ai::open_build() {
        return crate::carry_from_pro::after_restart(storage);
    }
    settle_at(storage, &carried_path(), &crate::commands::install_stamp());
}

fn settle_at(storage: &Storage, path: &Path, stamp: &str) {
    let Some(c) = read_carried(path) else { return };
    if c.stage != STAGE_MOVED {
        return;
    }
    match crate::account_sync::start_over(storage, crate::jobs::now_ms() as i64) {
        Ok(n) => println!("[carry-on] {n} thing(s) queued to sync"),
        // Tried again at the next launch.
        Err(e) => return println!("[carry-on] sync could not start over: {e}"),
    }
    crate::commands::resume_onboarding_at(storage, resume_step(storage), stamp);
    let total = crate::local_agents::kept(storage).len();
    change_carried(path, |c| {
        c.stage = STAGE_SETTLED.into();
        c.agents_total = total;
    });
}

// ---- the agents --------------------------------------------------------------------------

#[derive(Debug, PartialEq)]
enum AgentStep {
    /// The open "Jelly" is the account's default one; `patch` when the
    /// person changed it, so it reads as they left it.
    Default { old: String, new: String, patch: bool },
    /// One the account already has by this id: it came from the account
    /// (board 344) and goes back to it as the person left it, not twice.
    Keep { id: String },
    Create { old: String },
}

/// What becomes of each agent not yet carried. Pure, for the tests.
fn agent_steps(local: &[Agent], local_default: Option<&str>, server_default: Option<&str>, server_ids: &HashSet<String>, done: &BTreeMap<String, String>) -> Vec<AgentStep> {
    local
        .iter()
        .filter(|a| !done.contains_key(&a.id))
        .map(|a| match (local_default == Some(a.id.as_str()), server_default) {
            (true, Some(d)) => AgentStep::Default { old: a.id.clone(), new: d.to_string(), patch: !crate::local_agents::is_stock_chief(a) },
            _ if server_ids.contains(&a.id) => AgentStep::Keep { id: a.id.clone() },
            _ => AgentStep::Create { old: a.id.clone() },
        })
        .collect()
}

/// Each agent's step by id, for board 344's there-and-back test.
#[cfg(test)]
pub(crate) fn agent_steps_for_tests(local: &[Agent], local_default: Option<&str>, server_default: Option<&str>, server_ids: &HashSet<String>) -> Vec<(String, &'static str)> {
    agent_steps(local, local_default, server_default, server_ids, &BTreeMap::new())
        .into_iter()
        .map(|s| match s {
            AgentStep::Default { old, .. } => (old, "default"),
            AgentStep::Keep { id } => (id, "keep"),
            AgentStep::Create { old } => (old, "create"),
        })
        .collect()
}

/// Every place an agent id is kept on this computer takes the new one:
/// settings (chats, to-dos it holds, what Jelly gave it), Dream's rows and
/// coding jobs' files. Ids are random, so a plain replace is exact.
fn remap_agent(storage: &Storage, data_dir: &Path, old: &str, new: &str) -> Result<(), String> {
    if old == new {
        return Ok(());
    }
    storage
        .with_conn(|c| -> rusqlite::Result<()> {
            let like = format!("%{old}%");
            // A key the new id already has is left under the old one.
            c.execute("UPDATE OR IGNORE settings SET key = replace(key, ?1, ?2) WHERE key LIKE ?3", rusqlite::params![old, new, like])?;
            c.execute("UPDATE settings SET value = replace(value, ?1, ?2) WHERE value LIKE ?3", rusqlite::params![old, new, like])?;
            c.execute("UPDATE dream_pickups SET agent_id = ?2 WHERE agent_id = ?1", rusqlite::params![old, new])?;
            Ok(())
        })
        .map_err(|e| e.to_string())?;
    storage.forget_cached_settings();
    replace_in_files(&data_dir.join("coding"), old, new, 2);
    Ok(())
}

fn replace_in_files(dir: &Path, old: &str, new: &str, depth: u8) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for e in entries.flatten() {
        let path = e.path();
        if path.is_dir() {
            if depth > 0 {
                replace_in_files(&path, old, new, depth - 1);
            }
            continue;
        }
        if path.extension().and_then(|x| x.to_str()) != Some("json") || e.metadata().map(|m| m.len() > 4_000_000).unwrap_or(true) {
            continue;
        }
        if let Ok(text) = std::fs::read_to_string(&path) {
            if text.contains(old) {
                let _ = std::fs::write(&path, text.replace(old, new));
            }
        }
    }
}

/// Makes the open app's agents the account's, once signed in. Retried at
/// the next launch when the server can't be reached.
pub fn finish_later(app: AppHandle) {
    if crate::own_ai::open_build() {
        return;
    }
    let path = carried_path();
    if !read_carried(&path).is_some_and(|c| c.stage == STAGE_SETTLED) {
        return;
    }
    tauri::async_runtime::spawn(async move {
        // The session is put back from the database during setup.
        for _ in 0..120 {
            if crate::backend::session_token().is_some() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_secs(1)).await;
        }
        match carry_agents(&app, &path).await {
            Ok(()) => {
                change_carried(&path, |c| c.stage = STAGE_DONE.into());
                println!("[carry-on] the agents are the account's now");
                let _ = app.emit("agents-changed", ());
            }
            Err(e) => println!("[carry-on] the agents will be carried at the next launch: {e}"),
        }
    });
}

async fn carry_agents(app: &AppHandle, path: &Path) -> Result<(), String> {
    let (local, local_default) = {
        let storage = app.state::<Storage>();
        (crate::local_agents::kept(&storage), crate::local_agents::default_id(&storage))
    };
    if local.is_empty() {
        return Ok(());
    }
    // The account's agents, its default one marked (agents.rs).
    let server_ids: HashSet<String> = crate::agents::agents_list(app.clone()).await?.into_iter().map(|a| a.id).collect();
    let server_default = crate::agents::default_agent_id();
    let done = read_carried(path).map(|c| c.agents).unwrap_or_default();
    let data_dir = crate::accounts::data_dir();
    for s in agent_steps(&local, local_default.as_deref(), server_default.as_deref(), &server_ids, &done) {
        let (old, new) = match s {
            AgentStep::Default { old, new, patch } => {
                if patch {
                    let a = local.iter().find(|a| a.id == old).ok_or("gone")?;
                    crate::agents::agent_update(new.clone(), Some(a.name.clone()), Some(a.mark.clone()), Some(a.brief.clone()), None, None, None, Some(a.may_memory)).await?;
                }
                (old, new)
            }
            AgentStep::Keep { id } => {
                let a = local.iter().find(|a| a.id == id).ok_or("gone")?;
                crate::agents::agent_update(id.clone(), Some(a.name.clone()), Some(a.mark.clone()), Some(a.brief.clone()), None, None, None, Some(a.may_memory)).await?;
                (id.clone(), id)
            }
            AgentStep::Create { old } => {
                let a = local.iter().find(|a| a.id == old).ok_or("gone")?;
                let made = crate::agents::agent_create(app.clone(), a.name.clone(), a.mark.clone(), a.brief.clone(), false, false, false, a.may_memory).await?;
                (old, made.id)
            }
        };
        // Kept before the ids change, so a second run never makes it twice.
        change_carried(path, |c| {
            c.agents.insert(old.clone(), new.clone());
        });
        remap_agent(&app.state::<Storage>(), &data_dir, &old, &new)?;
    }
    Ok(())
}

// ---- what the person sees ------------------------------------------------------------------

/// "41 to-dos, 3 agents and your memory are here. 2 are waiting for your
/// approval, as they were."
pub(crate) fn summary_words(todos: usize, agents: usize, waiting: usize) -> String {
    let count = |n: usize, one: &str, many: &str| if n == 1 { format!("1 {one}") } else { format!("{n} {many}") };
    let mut parts = Vec::new();
    if todos > 0 {
        parts.push(count(todos, "to-do", "to-dos"));
    }
    if agents > 0 {
        parts.push(count(agents, "agent", "agents"));
    }
    let first = if parts.is_empty() { "Your memory is here.".to_string() } else { format!("{} and your memory are here.", parts.join(", ")) };
    match waiting {
        0 => first,
        1 => format!("{first} 1 is waiting for your approval, as it was."),
        n => format!("{first} {n} are waiting for your approval, as they were."),
    }
}

#[derive(Serialize, Debug)]
pub struct CarryOnCheck {
    /// The open build's data is on this computer and has not moved.
    pub found: bool,
    /// This account has nothing of its own here, so it may take it.
    pub allowed: bool,
    /// macOS asks before the key is shared.
    pub mac: bool,
}

/// Anything of the account's own in the folder open now.
fn has_own_data(storage: &Storage) -> bool {
    storage.with_conn(|c| {
        [
            "SELECT EXISTS(SELECT 1 FROM tasks)",
            "SELECT EXISTS(SELECT 1 FROM events)",
            "SELECT EXISTS(SELECT 1 FROM jelly_notes)",
            "SELECT EXISTS(SELECT 1 FROM meeting_notes)",
            "SELECT EXISTS(SELECT 1 FROM sessions WHERE kind IN ('chat', 'voice'))",
        ]
        .iter()
        // A table that can't be read counts as data: never take over.
        .any(|q| c.query_row(q, [], |r| r.get::<_, bool>(0)).unwrap_or(true))
    })
}

/// After sign-in in onboarding: is there open-build data to carry on with.
#[tauri::command(async)]
pub fn carry_on_check(storage: State<Storage>) -> CarryOnCheck {
    let mac = cfg!(target_os = "macos");
    if crate::own_ai::open_build() || crate::signin::signed_in_email(&storage).is_none() {
        return CarryOnCheck { found: false, allowed: false, mac };
    }
    let found = open_data(&Sides::real().open_base).is_some();
    CarryOnCheck { found, allowed: found && !has_own_data(&storage), mac }
}

/// "Carry on": the move, then a restart into the moved folder. Waits on
/// the Keychain's prompts; the database is not held meanwhile.
#[tauri::command(async)]
pub fn carry_on_start(app: AppHandle, storage: State<Storage>) -> Result<(), String> {
    let Some(email) = crate::signin::signed_in_email(&storage) else { return Err(DIDNT_WORK.into()) };
    let token = storage.get_string_setting(crate::signin::SESSION_TOKEN_SETTING, "");
    if crate::own_ai::open_build() || token.is_empty() || has_own_data(&storage) {
        return Err(DIDNT_WORK.into());
    }
    match move_in(&Sides::real(), &RealVault, &Who { email, token }, &held_elsewhere) {
        Ok(slug) => {
            println!("[carry-on] the open build's data is this account's now ({slug}); restarting into it");
            app.restart();
        }
        Err(Failure::Running) => Err(QUIT_FIRST.into()),
        Err(Failure::Failed(e)) => {
            println!("[carry-on] {e}; everything was put back");
            Err(DIDNT_WORK.into())
        }
    }
}

#[derive(Serialize, Debug)]
pub struct CarryOnSummary {
    pub text: String,
    /// No AI is set up yet: the button is "Pick your AI" (board 344).
    pub pick_ai: bool,
}

/// "You're on Smart Jelly Pro" (or, in the open build, "You're on Smart
/// Jelly"), once, at the end of onboarding.
#[tauri::command(async)]
pub fn carry_on_summary(storage: State<Storage>) -> Option<CarryOnSummary> {
    if crate::own_ai::open_build() {
        return crate::carry_from_pro::summary(&storage);
    }
    let c = read_carried(&carried_path())?;
    if c.shown || c.stage == STAGE_MOVED {
        return None;
    }
    let todos = storage.list_tasks().len();
    Some(CarryOnSummary { text: summary_words(todos, c.agents_total, crate::loop_owner::waiting_count(&storage)), pick_ai: false })
}

#[tauri::command(async)]
pub fn carry_on_seen() {
    if crate::own_ai::open_build() {
        return crate::carry_from_pro::seen();
    }
    change_carried(&carried_path(), |c| c.shown = true);
}

// ---- the open app, once its data moved -------------------------------------------------------

fn moved_marker(open_base: &Path) -> Option<serde_json::Value> {
    let text = std::fs::read_to_string(open_base.join(MARKER)).ok()?;
    Some(serde_json::from_str(&text).unwrap_or(serde_json::Value::Null))
}

/// The open build whose data moved: it only says so.
pub fn open_moved_away() -> bool {
    crate::own_ai::open_build() && moved_marker(&crate::app_paths::base_dir()).is_some()
}

/// Either build whose data moved to the other (Smart Jelly Pro's is board
/// 344's): it only says so.
pub fn moved_away_here() -> bool {
    open_moved_away() || crate::carry_from_pro::pro_moved_away()
}

#[tauri::command]
pub fn moved_away() -> bool {
    moved_away_here()
}

/// Opens the app the data went to: Smart Jelly Pro from the open build, the
/// open build from Smart Jelly Pro.
#[tauri::command]
pub fn moved_open_pro(app: AppHandle) {
    let (marker, fallback) = if crate::own_ai::open_build() {
        (moved_marker(&crate::app_paths::base_dir()), pro_scheme(None))
    } else {
        (crate::carry_from_pro::pro_marker(), crate::carry_from_pro::OPEN_SCHEME.to_string())
    };
    let scheme = marker
        .and_then(|m| m.get("scheme").and_then(|s| s.as_str()).map(str::to_string))
        .filter(|s| s.starts_with("smartjelly") && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '-'))
        .unwrap_or(fallback);
    if let Err(e) = tauri_plugin_opener::open_url(format!("{scheme}://today"), None::<&str>) {
        println!("[carry-on] could not open the other app: {e}");
    }
    app.exit(0);
}

#[tauri::command]
pub fn moved_quit(app: AppHandle) {
    app.exit(0);
}

// ---- "Bring it back here" ------------------------------------------------------------------

/// In Smart Jelly Pro's folder from "Bring it back here" until the next
/// sign-in: their choice of AI, put aside so the sign-in comes first.
pub(crate) const BRING_BACK: &str = "bring-back.json";

/// "Bring it back here" in Smart Jelly Pro whose data went to the open app
/// (board 344 follow-up, owner approved 2026-12-03). The open app's data
/// must be here and the open app not running. Smart Jelly Pro then opens as
/// itself again: the sign-in comes first, and after it onboarding offers
/// this file's carry-on, the same journaled move. Nothing else changes.
pub(crate) fn bring_back_at(s: &Sides, held: &dyn Fn(&Path) -> bool) -> Result<(), Failure> {
    let marker = s.pro_base.join(crate::carry_from_pro::MARKER);
    if !marker.exists() {
        return Err(Failure::Failed("Smart Jelly Pro's data did not move".into()));
    }
    let Some((_, from)) = open_data(&s.open_base) else { return Err(Failure::Failed("no open data here".into())) };
    if held(&from.join(DB_FILE)) {
        return Err(Failure::Running);
    }
    // With an AI of its own and nobody signed in, Smart Jelly Pro would open
    // on Connect your AI, with no sign-in.
    let own_ai = s.pro_base.join(crate::carry_from_pro::OWN_AI_FILE);
    let aside = s.pro_base.join(BRING_BACK);
    let kept = std::fs::read_to_string(&own_ai).ok();
    if let Some(text) = &kept {
        std::fs::write(&aside, serde_json::json!({ "own_ai": text }).to_string()).map_err(|e| Failure::Failed(format!("aside: {e}")))?;
        if let Err(e) = std::fs::remove_file(&own_ai) {
            let _ = std::fs::remove_file(&aside);
            return Err(Failure::Failed(format!("own ai: {e}")));
        }
    }
    if let Err(e) = std::fs::remove_file(&marker) {
        if let Some(text) = &kept {
            let _ = std::fs::write(&own_ai, text);
            let _ = std::fs::remove_file(&aside);
        }
        return Err(Failure::Failed(format!("marker: {e}")));
    }
    Ok(())
}

/// Signed in: the AI choice put aside by "Bring it back here" is theirs
/// again, unless they chose another meanwhile. True when it came back.
pub(crate) fn put_back_ai_at(base: &Path) -> bool {
    let aside = base.join(BRING_BACK);
    let Ok(text) = std::fs::read_to_string(&aside) else { return false };
    let own_ai = base.join(crate::carry_from_pro::OWN_AI_FILE);
    let word = serde_json::from_str::<serde_json::Value>(&text).ok().and_then(|v| v.get("own_ai").and_then(|w| w.as_str()).map(str::to_string)).unwrap_or_default();
    let back = !word.trim().is_empty() && !own_ai.exists() && std::fs::write(&own_ai, word).is_ok();
    let _ = std::fs::remove_file(&aside);
    back
}

/// At sign-in, before the account's folder is chosen.
pub fn signed_in() {
    if put_back_ai_at(&crate::app_paths::base_dir()) {
        crate::own_ai::load();
        println!("[carry-on] the AI choice put aside for the sign-in is back");
    }
}

/// "Bring it back here" on the notice. Smart Jelly Pro restarts into
/// itself, where the sign-in and then the carry-on follow. The open build
/// answers Ok when board 344's move may start, and shows its dialog.
#[tauri::command(async)]
pub fn moved_bring_back(app: AppHandle) -> Result<(), String> {
    if crate::own_ai::open_build() {
        return crate::carry_from_pro::back_check();
    }
    match bring_back_at(&Sides::real(), &held_elsewhere) {
        Ok(()) => {
            println!("[carry-on] bringing the open app's data back: Smart Jelly Pro opens as itself");
            app.restart();
        }
        Err(Failure::Running) => Err(QUIT_FIRST_BACK.into()),
        Err(Failure::Failed(e)) => {
            println!("[carry-on] {e}; nothing was changed");
            Err(DIDNT_WORK.into())
        }
    }
}

/// The open app with its data gone to Smart Jelly Pro, or Smart Jelly Pro
/// with its data gone to the open app: one window that says so, and nothing
/// that opens or makes a data folder. "Bring it back here" starts the move
/// back, with its own checks and journal. It no longer opens at login.
pub fn run_moved_notice(context: tauri::Context<tauri::Wry>) {
    tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_autostart::init(tauri_plugin_autostart::MacosLauncher::LaunchAgent, None))
        .setup(|app| {
            use tauri_plugin_autostart::ManagerExt;
            let _ = app.autolaunch().disable();
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![moved_away, moved_open_pro, moved_quit, moved_bring_back, crate::carry_from_pro::pro_carry_start])
        .run(context)
        .expect("error while running the moved notice");
}

/// A vault in memory, for this move's tests and board 344's.
#[cfg(test)]
pub(crate) mod fake {
    use super::Vault;
    use std::collections::HashMap;
    use std::sync::Mutex;

    #[derive(Default)]
    pub(crate) struct FakeVault {
        pub items: Mutex<HashMap<(String, String), Vec<u8>>>,
        /// A read the person said no to.
        pub denied: Option<(String, String)>,
    }

    impl FakeVault {
        pub fn put(&self, service: &str, account: &str, value: &[u8]) {
            self.items.lock().unwrap().insert((service.into(), account.into()), value.to_vec());
        }
        pub fn all(&self) -> HashMap<(String, String), Vec<u8>> {
            self.items.lock().unwrap().clone()
        }
    }

    impl Vault for FakeVault {
        fn list(&self, service: &str) -> Result<Vec<String>, String> {
            Ok(self.items.lock().unwrap().keys().filter(|(s, _)| s == service).map(|(_, a)| a.clone()).collect())
        }
        fn get(&self, service: &str, account: &str) -> Result<Option<Vec<u8>>, String> {
            if self.denied.as_ref() == Some(&(service.to_string(), account.to_string())) {
                return Err("denied".into());
            }
            Ok(self.items.lock().unwrap().get(&(service.to_string(), account.to_string())).cloned())
        }
        fn set(&self, service: &str, account: &str, value: &[u8]) -> Result<(), String> {
            self.put(service, account, value);
            Ok(())
        }
        fn delete(&self, service: &str, account: &str) {
            self.items.lock().unwrap().remove(&(service.to_string(), account.to_string()));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::fake::FakeVault;
    use super::*;

    const OPEN_KEY: [u8; 32] = [7u8; 32];
    const OPEN_SVC: &str = "test.sj.open";
    const PRO_SVC: &str = "test.sj";
    const LOGINS_SVC: &str = "test.sj.logins";

    fn sides() -> Sides {
        let root = std::env::temp_dir().join(format!("sj-carry-{}", uuid::Uuid::new_v4()));
        let s = Sides {
            open_base: root.join("Smart Jelly-open"),
            pro_base: root.join("Smart Jelly"),
            open_service: OPEN_SVC.into(),
            pro_service: PRO_SVC.into(),
            logins_service: LOGINS_SVC.into(),
            pro_env: None,
        };
        std::fs::create_dir_all(&s.pro_base).unwrap();
        // Pro's own first folder and pointer, as after a first sign-in.
        std::fs::write(s.pro_base.join("account"), "first").unwrap();
        std::fs::write(s.pro_base.join("accounts.json"), r#"{"me@example.com":"first"}"#).unwrap();
        s
    }

    fn who() -> Who {
        Who { email: "me@example.com".into(), token: "tok".into() }
    }

    fn agent(id: &str, name: &str, brief: &str) -> Agent {
        Agent {
            id: id.into(), name: name.into(), mark: "#346FEE".into(), may_google: false, may_inbox: false, may_card: false, may_memory: true,
            agent_email: None, state: "idle".into(), last_line: None, last_at: None, created_at: "2026-12-01T00:00:00Z".into(), updated_at: "2026-12-01T00:00:00Z".into(), brief: brief.into(),
        }
    }

    /// The open app's folder with real data in an encrypted database.
    fn open_app(s: &Sides, v: &FakeVault) -> PathBuf {
        let dir = s.open_base.join("accounts").join("local");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(s.open_base.join("account"), "local").unwrap();
        std::fs::write(s.open_base.join("own-ai"), "key").unwrap();
        std::fs::create_dir_all(dir.join("vectors.lance")).unwrap();
        std::fs::write(dir.join("vectors.lance").join("index"), b"vectors").unwrap();
        std::fs::create_dir_all(dir.join("coding")).unwrap();
        std::fs::write(dir.join("coding").join("j1.json"), r#"{"agent_id":"old-writer","task":"t"}"#).unwrap();
        let st = Storage::open_file_for_tests(&dir.join(DB_FILE), &OPEN_KEY);
        let t1 = st.insert_task("Send Sindhu the deck", None, None, "Mail", None, "deck", None, None, "high", None);
        let t2 = st.insert_task("Pay the invoice", None, None, "Mail", None, "invoice", None, None, "high", None);
        let t3 = st.insert_task("Book the room", None, None, "Mail", None, "room", None, None, "high", None);
        st.update_task_status(&t2.id, "done");
        st.update_task_status(&t3.id, "snoozed");
        st.pickup_put(&crate::storage::PickupRow { id: "p1".into(), task_id: t1.id.clone(), title: "Send the deck".into(), seen_at: 1, agent_id: Some("old-writer".into()), agent_name: Some("Writer".into()), status: "ready".into(), context: "[]".into(), steps: "[]".into(), updated_at: 1, ..Default::default() });
        st.start_meeting_note("Google Meet", Some("Google Meet with Sindhu"));
        let chat = st.open_session("Smart Jelly", "chat", 1_700_000_000_000);
        st.insert_session_turn(&chat, "user", "what did Sindhu say");
        st.insert_jelly_note("Ideas", "launch on Monday", "typed", None);
        st.with_conn(|c| {
            c.execute("INSERT INTO events (ts_utc, app_name, source_type, content, content_hash, char_count) VALUES (1, 'Mail', 'ax', 'Sindhu wants the deck', 'h', 21)", []).unwrap();
            c.execute("INSERT INTO memory_edges (src_kind, src_id, dst_kind, dst_id, relation, stability, first_seen_at, last_seen_at) VALUES ('person', 'sindhu', 'task', 'deck', 'owes', 1.0, 1, 1)", []).unwrap();
            c.execute("INSERT INTO saved_logins (id, site, username, created_at) VALUES ('l1', 'example.com', 'me', 1)", []).ok();
        });
        let jelly = agent("old-jelly", "Jelly", "Your chief of staff. Takes any job none of your other agents is for and does it, or gives it to the agent made for it.");
        let writer = agent("old-writer", "Writer", "Writes launch posts.");
        st.set_string_setting("local_agents", &serde_json::to_string(&vec![jelly, writer]).unwrap());
        st.set_string_setting("local_agents_default", "old-jelly");
        st.set_string_setting("agent_turns_old-writer", r#"[{"id":"x","role":"agent","text":"Here is the draft.","at":"2026-12-01T00:00:00Z"}]"#);
        st.set_string_setting("loop_owners", &format!(r#"{{"{}":{{"agent_id":"old-writer","agent_name":"Writer","at":1}}}}"#, t1.id));
        st.set_string_setting("user_name", "Nishant");
        st.set_bool_setting("first_run_complete", true);
        st.set_string_setting("sync_seeded", "1");
        st.with_conn(|c| {
            crate::account_sync::install(c).unwrap();
            c.execute("INSERT INTO sync_outbox (kind, ref, op, at) VALUES ('task', 'stale', 'put', 1)", []).unwrap();
        });
        drop(st);
        v.put(OPEN_SVC, "db-encryption-key-local", &OPEN_KEY);
        v.put(OPEN_SVC, "cloud-reasoning-api-key-openai", b"sk-own");
        v.put(OPEN_SVC, "calendly-tokens.open", b"{\"t\":1}");
        v.put(OPEN_SVC, "line-data-key", b"open-data-key");
        v.put(LOGINS_SVC, "local:l1", b"secret");
        dir
    }

    const TABLES: [&str; 9] = ["tasks", "dream_pickups", "meeting_notes", "sessions", "session_turns", "jelly_notes", "events", "memory_edges", "settings"];

    fn dump(st: &Storage, table: &str) -> Vec<String> {
        st.with_conn(|c| {
            let mut q = c.prepare(&format!("SELECT * FROM {table} ORDER BY rowid")).unwrap();
            let n = q.column_count();
            q.query_map([], |r| Ok((0..n).map(|i| format!("{:?}", r.get_ref(i).unwrap())).collect::<Vec<_>>().join("|"))).unwrap().map(Result::unwrap).collect()
        })
    }

    fn not_failing() -> impl Fn(&Path) -> bool {
        |_| false
    }

    #[test]
    fn carrying_on_moves_everything_in_place_with_each_to_dos_state() {
        let s = sides();
        let v = FakeVault::default();
        let from = open_app(&s, &v);
        let before = Storage::open_file_for_tests(&from.join(DB_FILE), &OPEN_KEY);
        let was: Vec<Vec<String>> = TABLES.iter().map(|t| dump(&before, t)).collect();
        let states: Vec<(String, String)> = before.list_tasks().into_iter().map(|t| (t.id, t.status)).collect();
        let waiting = crate::loop_owner::waiting_count(&before);
        for (t, rows) in TABLES.iter().zip(&was) {
            assert!(!rows.is_empty(), "{t} has something to carry");
        }
        drop(before);
        assert!(open_data(&s.open_base).is_some());

        let slug = move_in(&s, &v, &who(), &not_failing()).unwrap();
        let to = s.pro_base.join("accounts").join(&slug);
        assert!(!from.exists(), "a rename, not a copy");
        assert_eq!(std::fs::read(to.join("vectors.lance").join("index")).unwrap(), b"vectors", "the vector index comes along");
        assert!(!s.pro_base.join(JOURNAL).exists());
        // The keys: the database key under the new folder's name, the
        // person's own under this build's names; never the account's data key.
        let keys = v.all();
        assert_eq!(keys.get(&(PRO_SVC.into(), format!("db-encryption-key-{slug}"))).unwrap(), &OPEN_KEY.to_vec());
        assert_eq!(keys.get(&(PRO_SVC.into(), "cloud-reasoning-api-key-openai".into())).unwrap(), b"sk-own");
        assert_eq!(keys.get(&(PRO_SVC.into(), "calendly-tokens".into())).unwrap(), b"{\"t\":1}");
        assert!(!keys.contains_key(&(PRO_SVC.into(), "line-data-key".into())));
        assert_eq!(keys.get(&(LOGINS_SVC.into(), format!("{slug}:l1"))).unwrap(), b"secret");
        assert!(keys.contains_key(&(OPEN_SVC.into(), "db-encryption-key-local".into())), "nothing is deleted");
        // The account points at it, with its session waiting.
        assert_eq!(std::fs::read_to_string(s.pro_base.join("account")).unwrap(), slug);
        assert!(std::fs::read_to_string(s.pro_base.join("accounts.json")).unwrap().contains(&slug));
        assert!(std::fs::read_to_string(s.pro_base.join("account.handoff")).unwrap().contains("tok"));
        // The open app steps aside, and its data is not offered again.
        assert!(moved_marker(&s.open_base).is_some());
        assert!(open_data(&s.open_base).is_none());

        // After the restart: every row as it was, each to-do in its state.
        let after = Storage::open_file_for_tests(&to.join(DB_FILE), &OPEN_KEY);
        for (t, rows) in TABLES.iter().zip(&was) {
            assert_eq!(&dump(&after, t), rows, "{t}");
        }
        settle_at(&after, &to.join(CARRIED), "stamp");
        let now: Vec<(String, String)> = after.list_tasks().into_iter().map(|t| (t.id, t.status)).collect();
        assert_eq!(now, states, "same to-dos, same states");
        assert_eq!(crate::loop_owner::waiting_count(&after), waiting, "what waited for approval still waits");
        // Every to-do, done ones too, goes up; nothing stale does.
        let queued: Vec<String> = after.with_conn(|c| c.prepare("SELECT ref FROM sync_outbox WHERE kind = 'task'").unwrap().query_map([], |r| r.get(0)).unwrap().map(Result::unwrap).collect());
        assert_eq!(queued.len(), 3);
        assert!(!queued.contains(&"stale".to_string()));
        // Onboarding goes on past the name; the session is not dropped.
        assert!(!after.get_bool_setting("first_run_complete", true));
        assert_eq!(after.get_string_setting("onboarding_step", ""), "apps");
        assert_eq!(after.get_string_setting("onboarding_install", ""), "stamp");
        let c = read_carried(&to.join(CARRIED)).unwrap();
        assert_eq!((c.stage.as_str(), c.agents_total), (STAGE_SETTLED, 2));
        // Once only.
        settle_at(&after, &to.join(CARRIED), "other");
        assert_eq!(after.get_string_setting("onboarding_install", ""), "stamp");
        let _ = std::fs::remove_dir_all(s.pro_base.parent().unwrap());
    }

    #[test]
    fn a_failure_at_any_step_puts_everything_back() {
        for at in ["keys", "renamed", "marker", "placed"] {
            let s = sides();
            let v = FakeVault::default();
            let from = open_app(&s, &v);
            let keys_before = v.all();
            let files_before: Vec<Option<String>> = crate::accounts::PLACE_FILES.iter().map(|f| std::fs::read_to_string(s.pro_base.join(f)).ok()).collect();
            FAIL_AT.with(|f| f.set(Some(at)));
            let r = move_in(&s, &v, &who(), &not_failing());
            FAIL_AT.with(|f| f.set(None));
            assert!(matches!(r, Err(Failure::Failed(_))), "{at}");
            assert!(from.join(DB_FILE).is_file(), "{at}: the folder is back");
            assert!(!from.join(CARRIED).exists(), "{at}");
            assert_eq!(v.all(), keys_before, "{at}: no key added or lost");
            let files_now: Vec<Option<String>> = crate::accounts::PLACE_FILES.iter().map(|f| std::fs::read_to_string(s.pro_base.join(f)).ok()).collect();
            assert_eq!(files_now, files_before, "{at}");
            assert!(!s.open_base.join(MARKER).exists(), "{at}");
            assert!(!s.pro_base.join(JOURNAL).exists(), "{at}");
            assert!(std::fs::read_dir(s.pro_base.join("accounts")).unwrap().next().is_none(), "{at}: no folder left behind");
            // The data still opens with its key.
            let st = Storage::open_file_for_tests(&from.join(DB_FILE), &OPEN_KEY);
            assert_eq!(st.list_tasks().len(), 3, "{at}");
            drop(st);
            let _ = std::fs::remove_dir_all(s.pro_base.parent().unwrap());
        }
    }

    #[test]
    fn a_crash_midway_is_put_back_at_the_next_launch() {
        let s = sides();
        let v = FakeVault::default();
        let from = open_app(&s, &v);
        let slug = move_in(&s, &v, &who(), &not_failing()).unwrap();
        let to = s.pro_base.join("accounts").join(&slug);
        // As if the app died after the rename, before the journal went.
        let j = Journal { from: from.clone(), to: to.clone(), made: vec![(PRO_SVC.into(), format!("db-encryption-key-{slug}"))], renamed: true, carried: true, marker: true, ..Default::default() };
        write_journal(&s, &j).unwrap();
        assert!(recover_at(&s, &v));
        assert!(from.join(DB_FILE).is_file() && !to.exists() && !s.open_base.join(MARKER).exists());
        assert!(!v.all().contains_key(&(PRO_SVC.into(), format!("db-encryption-key-{slug}"))));
        assert!(!recover_at(&s, &v), "nothing left to put back");
        let _ = std::fs::remove_dir_all(s.pro_base.parent().unwrap());
    }

    #[test]
    fn a_running_open_app_or_a_refused_key_changes_nothing() {
        let s = sides();
        let v = FakeVault::default();
        let from = open_app(&s, &v);
        assert_eq!(move_in(&s, &v, &who(), &|_: &Path| true), Err(Failure::Running));
        let denied = FakeVault { denied: Some((OPEN_SVC.into(), "cloud-reasoning-api-key-openai".into())), ..Default::default() };
        for ((svc, acct), val) in v.all() {
            denied.put(&svc, &acct, &val);
        }
        let before = denied.all();
        assert!(matches!(move_in(&s, &denied, &who(), &not_failing()), Err(Failure::Failed(_))));
        assert_eq!(denied.all(), before);
        assert!(from.join(DB_FILE).is_file() && !s.open_base.join(MARKER).exists());
        // A key that does not open the database stops it before anything moves.
        let wrong = FakeVault::default();
        wrong.put(OPEN_SVC, "db-encryption-key-local", &[9u8; 32]);
        assert!(matches!(move_in(&s, &wrong, &who(), &not_failing()), Err(Failure::Failed(_))));
        assert!(from.join(DB_FILE).is_file());
        let _ = std::fs::remove_dir_all(s.pro_base.parent().unwrap());
    }

    #[test]
    fn an_account_with_its_own_data_is_refused() {
        let st = Storage::in_memory_for_tests();
        assert!(!has_own_data(&st), "a new account's folder");
        st.set_string_setting("user_name", "Nishant");
        assert!(!has_own_data(&st), "settings are not data of its own");
        st.insert_task("Reply to Rohit", None, None, "Mail", None, "x", None, None, "high", None);
        assert!(has_own_data(&st));
        let notes = Storage::in_memory_for_tests();
        notes.insert_jelly_note("Mine", "already here", "typed", None);
        assert!(has_own_data(&notes));
        let chats = Storage::in_memory_for_tests();
        chats.open_session("Smart Jelly", "chat", 1);
        assert!(has_own_data(&chats));
    }

    #[test]
    fn the_marker_makes_the_open_app_step_aside_and_its_data_is_never_offered_again() {
        let s = sides();
        let v = FakeVault::default();
        open_app(&s, &v);
        assert!(moved_marker(&s.open_base).is_none());
        move_in(&s, &v, &who(), &not_failing()).unwrap();
        let m = moved_marker(&s.open_base).unwrap();
        assert_eq!(m["scheme"], "smartjelly");
        assert!(open_data(&s.open_base).is_none());
        // A second open app folder is not created by asking again.
        assert!(matches!(move_in(&s, &v, &who(), &not_failing()), Err(Failure::Failed(_))));
        assert_eq!(pro_scheme(Some("staging")), "smartjelly-staging");
        let _ = std::fs::remove_dir_all(s.pro_base.parent().unwrap());
    }

    /// Smart Jelly Pro after board 344's move: its marker, and its AI choice.
    fn pro_moved(s: &Sides) {
        std::fs::write(s.pro_base.join(crate::carry_from_pro::MARKER), r#"{"scheme":"smartjelly-open"}"#).unwrap();
        std::fs::write(s.pro_base.join(crate::carry_from_pro::OWN_AI_FILE), "claude").unwrap();
    }

    #[test]
    fn bring_it_back_here_needs_the_open_apps_data_and_the_open_app_quit() {
        let s = sides();
        let v = FakeVault::default();
        let marker = s.pro_base.join(crate::carry_from_pro::MARKER);
        let own_ai = s.pro_base.join(crate::carry_from_pro::OWN_AI_FILE);
        // Nothing moved from here: nothing to bring back.
        assert!(matches!(bring_back_at(&s, &not_failing()), Err(Failure::Failed(_))));
        pro_moved(&s);
        // No open app data on this computer.
        assert!(matches!(bring_back_at(&s, &not_failing()), Err(Failure::Failed(_))));
        let from = open_app(&s, &v);
        // The open app is running: refused, and nothing changes.
        assert_eq!(bring_back_at(&s, &|_: &Path| true), Err(Failure::Running));
        assert!(marker.exists() && own_ai.exists() && !s.pro_base.join(BRING_BACK).exists());

        // Smart Jelly Pro opens as itself, asking for the sign-in first.
        bring_back_at(&s, &not_failing()).unwrap();
        assert!(!marker.exists(), "Smart Jelly Pro opens as itself");
        assert!(!own_ai.exists(), "no AI of its own until the sign-in, so the sign-in comes first");
        assert!(from.join(DB_FILE).is_file(), "the data moves only with the carry-on");

        // Signed in, the carry-on is the same journaled move.
        let slug = move_in(&s, &v, &who(), &not_failing()).unwrap();
        assert!(s.pro_base.join("accounts").join(&slug).join(DB_FILE).is_file());
        assert!(moved_marker(&s.open_base).is_some(), "the open app steps aside");
        // The AI choice is theirs again at the sign-in, once.
        assert!(put_back_ai_at(&s.pro_base));
        assert_eq!(std::fs::read_to_string(&own_ai).unwrap(), "claude");
        assert!(!s.pro_base.join(BRING_BACK).exists());
        assert!(!put_back_ai_at(&s.pro_base));
        let _ = std::fs::remove_dir_all(s.pro_base.parent().unwrap());
    }

    #[test]
    fn an_ai_chosen_since_bring_it_back_here_is_kept() {
        let s = sides();
        let v = FakeVault::default();
        open_app(&s, &v);
        pro_moved(&s);
        bring_back_at(&s, &not_failing()).unwrap();
        let own_ai = s.pro_base.join(crate::carry_from_pro::OWN_AI_FILE);
        std::fs::write(&own_ai, "codex").unwrap();
        assert!(!put_back_ai_at(&s.pro_base));
        assert_eq!(std::fs::read_to_string(&own_ai).unwrap(), "codex");
        assert!(!s.pro_base.join(BRING_BACK).exists());
        // With no AI of its own before, nothing is put aside or back.
        let t = sides();
        open_app(&t, &v);
        std::fs::write(t.pro_base.join(crate::carry_from_pro::MARKER), "{}").unwrap();
        bring_back_at(&t, &not_failing()).unwrap();
        assert!(!t.pro_base.join(BRING_BACK).exists());
        assert!(!put_back_ai_at(&t.pro_base));
        assert!(!t.pro_base.join(crate::carry_from_pro::OWN_AI_FILE).exists());
        let _ = std::fs::remove_dir_all(s.pro_base.parent().unwrap());
        let _ = std::fs::remove_dir_all(t.pro_base.parent().unwrap());
    }

    #[test]
    fn vault_names_follow_the_build_and_one_build_keys_stay_put() {
        assert_eq!(pro_name("calendly-tokens.open", None).as_deref(), Some("calendly-tokens"));
        assert_eq!(pro_name("calendly-tokens.open", Some("staging")).as_deref(), Some("calendly-tokens.staging"));
        assert_eq!(pro_name("connector-notion", None).as_deref(), Some("connector-notion"));
        for own in ["db-encryption-key-local", "db-encryption-key", "line-data-key", "phone-mac-key"] {
            assert_eq!(pro_name(own, None), None, "{own}");
        }
    }

    #[test]
    fn agent_ids_change_everywhere_so_assignments_chats_and_jobs_stay_with_their_agent() {
        let s = sides();
        let v = FakeVault::default();
        let from = open_app(&s, &v);
        let st = Storage::open_file_for_tests(&from.join(DB_FILE), &OPEN_KEY);
        let local = crate::local_agents::kept(&st);
        let jelly = local.iter().find(|a| a.id == "old-jelly").unwrap().clone();
        let none = HashSet::new();
        let steps = agent_steps(&local, Some("old-jelly"), Some("srv-jelly"), &none, &BTreeMap::new());
        assert_eq!(steps, vec![AgentStep::Default { old: "old-jelly".into(), new: "srv-jelly".into(), patch: false }, AgentStep::Create { old: "old-writer".into() }]);
        // A changed Jelly is made to read as they left it.
        let mine = Agent { brief: "Runs my launch.".into(), ..jelly };
        assert!(matches!(agent_steps(&[mine], Some("old-jelly"), Some("srv-jelly"), &none, &BTreeMap::new())[0], AgentStep::Default { patch: true, .. }));
        // No default on the server: Jelly is made like the others.
        assert!(agent_steps(&local, Some("old-jelly"), None, &none, &BTreeMap::new()).iter().all(|s| matches!(s, AgentStep::Create { .. })));
        // One already carried is not made twice.
        let done = BTreeMap::from([("old-writer".to_string(), "srv-writer".to_string())]);
        assert_eq!(agent_steps(&local, Some("old-jelly"), Some("srv-jelly"), &none, &done).len(), 1);
        // One the account already has (it came from there, board 344) is
        // kept, never made twice.
        let theirs = HashSet::from(["old-writer".to_string()]);
        assert_eq!(agent_steps(&local, Some("old-jelly"), Some("srv-jelly"), &theirs, &BTreeMap::new())[1], AgentStep::Keep { id: "old-writer".into() });

        let task = st.list_tasks().into_iter().find(|t| t.description == "Send Sindhu the deck").unwrap();
        remap_agent(&st, &from, "old-writer", "srv-writer").unwrap();
        remap_agent(&st, &from, "old-jelly", "srv-jelly").unwrap();
        let owners = crate::loop_owner::owners(&st);
        assert_eq!(owners.get(&task.id).map(|o| o.agent_id.as_str()), Some("srv-writer"), "the to-do stays with its agent");
        assert!(crate::agents::kept_turns(&st, "srv-writer").iter().any(|t| t.text == "Here is the draft."), "its chat comes along");
        assert!(crate::agents::kept_turns(&st, "old-writer").is_empty());
        assert_eq!(st.pickup_get("p1").unwrap().agent_id.as_deref(), Some("srv-writer"), "Dream's row");
        assert_eq!(crate::local_agents::default_id(&st).as_deref(), Some("srv-jelly"));
        assert!(std::fs::read_to_string(from.join("coding").join("j1.json")).unwrap().contains("srv-writer"), "the coding job");
        drop(st);
        let _ = std::fs::remove_dir_all(s.pro_base.parent().unwrap());
    }

    /// The encrypted vector index moves with the folder and opens at the
    /// other end with the key the move carried, every row in place.
    #[test]
    fn the_encrypted_vector_index_moves_and_still_searches() {
        use crate::vector_store::VectorStore;
        let s = sides();
        let v = FakeVault::default();
        let from = open_app(&s, &v);
        let dim = 16;
        let rows: Vec<(i64, Vec<f32>)> = (0..20).map(|i| (i, (0..dim).map(|j| ((i * 31 + j as i64) % 7) as f32 - 3.0).collect())).collect();
        let index = crate::rt::block_on(VectorStore::open_in(&from, dim, &OPEN_KEY));
        crate::rt::block_on(index.upsert_many(&rows)).unwrap();
        crate::rt::block_on(index.replace_questions("note", "n1", &[("pick up the keys".into(), rows[4].1.clone())])).unwrap();
        let before = crate::rt::block_on(index.search(&rows[3].1, 5));
        drop(index);

        let slug = move_in(&s, &v, &who(), &not_failing()).unwrap();
        let to = s.pro_base.join("accounts").join(&slug);
        let key = v.get(PRO_SVC, &format!("db-encryption-key-{slug}")).unwrap().unwrap();
        let index = crate::rt::block_on(VectorStore::open_in(&to, dim, &key));
        assert_eq!(crate::rt::block_on(index.row_count()), 20);
        assert_eq!(crate::rt::block_on(index.search(&rows[3].1, 5)), before);
        assert_eq!(crate::rt::block_on(index.search_questions_of(&rows[4].1, &["note"], 1))[0].1, "n1");
        drop(index);
        let _ = std::fs::remove_dir_all(s.pro_base.parent().unwrap());
    }

    #[test]
    fn the_summary_counts_in_plain_words() {
        assert_eq!(summary_words(41, 3, 2), "41 to-dos, 3 agents and your memory are here. 2 are waiting for your approval, as they were.");
        assert_eq!(summary_words(1, 1, 1), "1 to-do, 1 agent and your memory are here. 1 is waiting for your approval, as it was.");
        assert_eq!(summary_words(5, 0, 0), "5 to-dos and your memory are here.");
        assert_eq!(summary_words(0, 0, 0), "Your memory is here.");
        for s in [summary_words(41, 3, 2), QUIT_FIRST.to_string(), QUIT_FIRST_BACK.to_string(), DIDNT_WORK.to_string()] {
            assert!(!s.contains('\u{2014}') && !s.contains('\u{2013}'), "{s}");
        }
    }
}
