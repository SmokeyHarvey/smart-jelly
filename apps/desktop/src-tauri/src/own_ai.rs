//! Running on the person's own AI, with no Smart Jelly account.
//!
//! The choice is a small file beside the accounts pointer (`own-ai`), not
//! a setting: settings live in each account's database, and this has to
//! be known before a database is chosen and opened. The file holds one
//! word, what thinks. While it is there nothing asks for a sign-in, and
//! nothing reaches Smart Jelly's server by itself.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU8, Ordering};

use tauri::State;

use crate::storage::Storage;

const FILE: &str = "own-ai";

/// What a server-only feature says in this mode, in one place.
pub const NEEDS_ACCOUNT: &str = "This needs a Smart Jelly account. You can add one in Settings.";
/// What a place that needs thinking says while no AI is added yet.
pub const ADD_YOUR_AI: &str = "Add your AI in Settings \u{203a} How Jelly thinks.";

/// What thinks in this mode: the person's own key, or an AI app they
/// have signed in on this computer (`own_engine.rs`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ThinksWith {
    Key,
    Claude,
    Codex,
}

impl ThinksWith {
    /// The word the screens get and the file keeps: the account's id
    /// (`own_engine::Account`), or "key".
    pub fn as_str(self) -> &'static str {
        match self {
            ThinksWith::Key => "key",
            ThinksWith::Claude => "claude",
            ThinksWith::Codex => "chatgpt",
        }
    }

    /// A word this copy does not know reads as the key, so a file written
    /// by a newer copy still means "no account". "codex" is what an
    /// earlier copy wrote for the ChatGPT account.
    fn parse(word: &str) -> Self {
        match word {
            "claude" => ThinksWith::Claude,
            "chatgpt" | "codex" => ThinksWith::Codex,
            _ => ThinksWith::Key,
        }
    }

    fn code(self) -> u8 {
        match self {
            ThinksWith::Key => 0,
            ThinksWith::Claude => 1,
            ThinksWith::Codex => 2,
        }
    }
}

const UNREAD: u8 = 0;
const OFF: u8 = 1;
const ON: u8 = 2;
static STATE: AtomicU8 = AtomicU8::new(UNREAD);
/// What thinks while the mode is on (`ThinksWith::code`).
static WITH: AtomicU8 = AtomicU8::new(0);

fn file() -> PathBuf {
    crate::app_paths::base_dir().join(FILE)
}

fn read(path: &Path) -> Option<ThinksWith> {
    std::fs::read_to_string(path).ok().map(|s| ThinksWith::parse(s.trim()))
}

fn write(path: &Path, with: ThinksWith) -> Result<(), String> {
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    std::fs::write(path, with.as_str()).map_err(|e| format!("could not save the choice: {e}"))
}

fn remove(path: &Path) {
    let _ = std::fs::remove_file(path);
}

#[cfg(test)]
thread_local! {
    /// A test's own mode, on its thread only: Some(None) is off.
    static TEST_WITH: std::cell::Cell<Option<Option<ThinksWith>>> = const { std::cell::Cell::new(None) };
}

#[cfg(test)]
pub(crate) fn test_mode(with: Option<Option<ThinksWith>>) {
    TEST_WITH.with(|t| t.set(with));
}

/// A build that is neither the production one nor the company's test
/// one: it starts with no account, on the person's own AI.
pub fn open_build() -> bool {
    open_flavour(crate::storage::build_env())
}

fn open_flavour(env: Option<&str>) -> bool {
    env.is_some_and(|e| e != "staging")
}

const OPEN_STARTED: &str = "open-started";

/// Whether this is the first launch in a folder nobody used: no mode
/// chosen and no account ever signed in. Asked once per folder, so a
/// person who later signs in is never put back in this mode.
fn first_launch(dir: &Path) -> bool {
    let marker = dir.join(OPEN_STARTED);
    if marker.exists() {
        return false;
    }
    let _ = std::fs::create_dir_all(dir);
    let _ = std::fs::write(&marker, "1");
    ![FILE, "account", "accounts.json"].iter().any(|f| dir.join(f).exists())
}

/// An open build's first launch starts in this mode by itself, in the
/// mode's own data folder. Run before anything opens a data folder, so
/// no restart is needed. Every other build: nothing.
pub fn open_first_launch() {
    if cfg!(test) || !open_build() {
        return;
    }
    if first_launch(&crate::app_paths::base_dir()) && crate::accounts::start_local() {
        let _ = write(&file(), ThinksWith::Key);
        println!("[own-ai] an open build's first launch: no account, its own data folder");
    }
}

/// Reads the choice. Called at startup before the database opens; any
/// later ask reads it once if that did not happen.
pub fn load() {
    // A test never reads the real folder: off unless a test says so.
    let with = if cfg!(test) { None } else { read(&file()) };
    WITH.store(with.unwrap_or(ThinksWith::Key).code(), Ordering::SeqCst);
    STATE.store(if with.is_some() { ON } else { OFF }, Ordering::SeqCst);
}

pub fn is_on() -> bool {
    #[cfg(test)]
    if let Some(with) = TEST_WITH.with(|t| t.get()) {
        return with.is_some();
    }
    if STATE.load(Ordering::SeqCst) == UNREAD {
        load();
    }
    STATE.load(Ordering::SeqCst) == ON
}

/// Turns the mode on. What already thinks is kept; new, it is the key.
pub fn turn_on() -> Result<(), String> {
    set_engine(thinks_with().unwrap_or(ThinksWith::Key))
}

/// Chooses what thinks, turning the mode on if it was off.
pub fn set_engine(with: ThinksWith) -> Result<(), String> {
    // A test never writes the real folder: its own thread's mode changes.
    #[cfg(test)]
    {
        test_mode(Some(Some(with)));
        Ok(())
    }
    #[cfg(not(test))]
    {
        write(&file(), with)?;
        WITH.store(with.code(), Ordering::SeqCst);
        STATE.store(ON, Ordering::SeqCst);
        Ok(())
    }
}

pub fn turn_off() {
    #[cfg(test)]
    test_mode(Some(None));
    #[cfg(not(test))]
    {
        remove(&file());
        STATE.store(OFF, Ordering::SeqCst);
    }
}

/// What thinks, while the mode is on.
pub fn thinks_with() -> Option<ThinksWith> {
    #[cfg(test)]
    if let Some(with) = TEST_WITH.with(|t| t.get()) {
        return with;
    }
    is_on().then(|| match WITH.load(Ordering::SeqCst) {
        1 => ThinksWith::Claude,
        2 => ThinksWith::Codex,
        _ => ThinksWith::Key,
    })
}

/// The mode is on and no account is signed in: nothing may reach Smart
/// Jelly's server by itself.
pub fn server_off() -> bool {
    is_on() && !crate::backend::is_hosted()
}

/// What a server-only feature answers: the account sentence in this mode,
/// else the words it always used.
pub fn or_account(usual: &'static str) -> &'static str {
    if is_on() { NEEDS_ACCOUNT } else { usual }
}

/// The same for a place that needs thinking.
pub fn or_add_ai(usual: &'static str) -> &'static str {
    if is_on() { ADD_YOUR_AI } else { usual }
}

/// How this copy runs, for the window to gate on.
#[derive(serde::Serialize, Debug)]
pub struct AccountMode {
    /// "cloud" (signed in), "own_ai" (no account, by choice) or "none".
    pub mode: &'static str,
    pub signed_in_as: Option<String>,
    /// Whether anything can think right now: the account, a key, or an
    /// AI app on this computer.
    pub can_think: bool,
    /// What thinks in own-AI mode: "key", "claude" or "chatgpt".
    pub thinks_with: Option<&'static str>,
    /// A build that starts with no account (`open_build`).
    pub open_build: bool,
}

fn mode_of(with: Option<ThinksWith>, signed_in_as: Option<String>, can_think: bool) -> AccountMode {
    let mode = if with.is_some() { "own_ai" } else if signed_in_as.is_some() { "cloud" } else { "none" };
    AccountMode { mode, signed_in_as, can_think, thinks_with: with.map(ThinksWith::as_str), open_build: open_build() }
}

pub fn mode_now(storage: &Storage) -> AccountMode {
    mode_of(thinks_with(), crate::signin::signed_in_email(storage), crate::openai::is_available())
}

#[tauri::command(async)]
pub fn account_mode(storage: State<Storage>) -> AccountMode {
    mode_now(&storage)
}

/// "Use the AI you already have instead": turns the mode on. With no
/// account signed in the data folder becomes this mode's own, so a
/// signed-out account's memory is never opened; that restarts the app.
/// Signed in, the folder in use is kept.
#[tauri::command(async)]
pub fn use_own_ai(app: tauri::AppHandle, storage: State<Storage>) -> Result<AccountMode, String> {
    turn_on().map_err(|e| {
        println!("[own-ai] {e}");
        "That didn't save. Try again.".to_string()
    })?;
    if !crate::backend::is_hosted() && crate::accounts::place_local() == crate::accounts::Switch::Restart {
        println!("[own-ai] switching to this mode's own data folder");
        app.restart();
    }
    start_here(&app, &storage);
    Ok(mode_now(&storage))
}

/// What the mode needs running: the keys, and the socket other apps on
/// this computer use to read the memory.
pub fn start_here(app: &tauri::AppHandle, storage: &Storage) {
    load_keys(storage);
    if let Err(e) = crate::mcp_socket::start(app.clone()) {
        println!("[own-ai] the memory socket could not start: {e}");
    }
}

/// The person's own keys, from the vault. In this mode they are read even
/// when this database never saved one: the vault is shared by every data
/// folder on this computer.
pub fn load_keys(storage: &Storage) {
    crate::backend::set_own_openai_key(crate::keychain::get_item(crate::keychain::OPENAI_KEY_ACCOUNT));
    crate::backend::set_own_deepgram_key(crate::keychain::get_item(crate::keychain::DEEPGRAM_KEY_ACCOUNT));
    crate::backend::set_own_model(Some(storage.get_string_setting("own_model", "")));
    crate::own_engine::load_picked(storage);
    // The relay cannot be preferred where there is none.
    crate::backend::set_prefer_relay(storage.get_bool_setting("prefer_relay", false) && !server_off());
    println!(
        "[keys] own keys loaded: openai={} deepgram={}",
        crate::backend::own_openai_key().is_some(),
        crate::backend::own_deepgram_key().is_some()
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_choice_is_a_file_that_can_be_written_read_and_removed() {
        let dir = std::env::temp_dir().join(format!("jelly-own-ai-{}", uuid::Uuid::new_v4()));
        let path = dir.join(FILE);
        assert_eq!(read(&path), None, "no file is off");
        write(&path, ThinksWith::Key).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "key");
        assert_eq!(read(&path), Some(ThinksWith::Key));
        // A word from a newer copy still means the mode is on.
        std::fs::write(&path, "something-newer\n").unwrap();
        assert_eq!(read(&path), Some(ThinksWith::Key));
        // An AI app on this computer is its own word.
        for with in [ThinksWith::Claude, ThinksWith::Codex] {
            write(&path, with).unwrap();
            assert_eq!(read(&path), Some(with));
        }
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "chatgpt", "the account's id is what is kept");
        // What an earlier copy wrote still reads.
        for (old, with) in [("codex", ThinksWith::Codex), ("claude\n", ThinksWith::Claude), ("key", ThinksWith::Key)] {
            std::fs::write(&path, old).unwrap();
            assert_eq!(read(&path), Some(with), "{old}");
        }
        remove(&path);
        assert_eq!(read(&path), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_mode_names_itself_and_never_invents_an_account() {
        let m = mode_of(Some(ThinksWith::Key), None, false);
        assert_eq!((m.mode, m.signed_in_as.as_deref(), m.can_think, m.thinks_with), ("own_ai", None, false, Some("key")));
        let m = mode_of(None, Some("a@b.co".into()), true);
        assert_eq!((m.mode, m.thinks_with), ("cloud", None));
        assert_eq!(mode_of(None, None, false).mode, "none");
        let m = mode_of(Some(ThinksWith::Claude), None, true);
        assert_eq!((m.mode, m.thinks_with), ("own_ai", Some("claude")));
        // The account's name for it, never its tool's.
        assert_eq!(mode_of(Some(ThinksWith::Codex), None, true).thinks_with, Some("chatgpt"));
    }

    /// The flag is never flipped in a test: it is one for the whole
    /// process, and other tests read it.
    #[test]
    fn a_test_never_reads_the_real_folder() {
        assert!(!is_on());
        assert_eq!(or_account("Sign in first."), "Sign in first.");
        assert_eq!(thinks_with(), None);
    }

    #[test]
    fn only_a_build_that_is_neither_ours_starts_with_no_account() {
        assert!(!open_flavour(None), "production");
        assert!(!open_flavour(Some("staging")));
        assert!(open_flavour(Some("open")));
        // The tests are built as production: nothing starts by itself.
        assert!(!open_build() && !mode_of(None, None, false).open_build);
    }

    #[test]
    fn an_open_builds_first_launch_is_asked_once_and_only_in_an_unused_folder() {
        let dir = std::env::temp_dir().join(format!("jelly-open-{}", uuid::Uuid::new_v4()));
        assert!(first_launch(&dir), "a folder nobody used");
        write(&dir.join(FILE), ThinksWith::Key).unwrap();
        assert_eq!(read(&dir.join(FILE)), Some(ThinksWith::Key));
        // The person signed in later, which removes the choice: the next
        // launch does not put them back, so there is no loop.
        remove(&dir.join(FILE));
        assert!(!first_launch(&dir) && !first_launch(&dir));
        let _ = std::fs::remove_dir_all(&dir);
        // A folder an account already used is left as it is.
        for used in ["account", "accounts.json", FILE] {
            let dir = std::env::temp_dir().join(format!("jelly-open-{}", uuid::Uuid::new_v4()));
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join(used), "x").unwrap();
            assert!(!first_launch(&dir), "{used}");
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    #[test]
    fn the_sentences_hold_no_dash() {
        for s in [NEEDS_ACCOUNT, ADD_YOUR_AI] {
            assert!(!s.contains('\u{2014}') && !s.contains('\u{2013}'), "{s}");
        }
    }
}
