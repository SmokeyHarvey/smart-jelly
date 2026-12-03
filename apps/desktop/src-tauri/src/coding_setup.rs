//! Connect a coding tool, step by step: everything is asked of
//! the person and they are told how it is done. What the person chose (on this Mac or in the cloud, which tool,
//! which repositories), whether each tool on this Mac is installed and
//! signed in by them, and whether coding is ready. When an agent, Ask, Talk
//! or Dream needs coding and it is not ready, the setup is opened for the
//! person rather than the job failing quietly.

use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, State};

use crate::storage::Storage;

const SETUP_KEY: &str = "coding_setup";
/// A sign-in check is cached this long: the Coding tab and every job ask.
const CHECK_TTL: Duration = Duration::from_secs(60);
/// A check that hangs is taken as "couldn't tell".
const CHECK_TIMEOUT: Duration = Duration::from_secs(5);

/// What the person chose in the setup.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct Setup {
    /// They finished the steps at least once.
    pub done: bool,
    /// "mac" or "cloud".
    #[serde(rename = "where")]
    pub place: String,
    /// The tool on this Mac ("claude", "codex").
    pub tool: Option<String>,
    /// The cloud service ("claude-cloud", "codex-cloud", "copilot", "cursor").
    pub cloud: Option<String>,
    /// The repositories Jelly may work on ("owner/name"), as ticked.
    #[serde(default)]
    pub repos: Vec<String>,
    /// The person changed the ticks at least once; before that, the ones
    /// Jelly already knows are ticked.
    #[serde(default)]
    pub repos_set: bool,
    /// The coding tool picked with Change ("claude", "codex", "copilot",
    /// "cursor"); None: the one signed in on this Mac.
    #[serde(default)]
    pub coder: Option<String>,
    /// The repositories the person ticked or unticked themselves, in order.
    /// Every other one follows Jelly's own pick, so an old project is not
    /// kept ticked just because it was shown once.
    #[serde(default)]
    pub choices: Vec<(String, bool)>,
}

pub fn setup(storage: &Storage) -> Setup {
    serde_json::from_str(&storage.get_string_setting(SETUP_KEY, "")).unwrap_or_default()
}

pub fn save(storage: &Storage, s: &Setup) {
    storage.set_string_setting(SETUP_KEY, &serde_json::to_string(s).unwrap_or_default());
}

/// Whether a tool on this Mac is signed in to its own account, its plan in
/// words, from the tool itself and without spending anything: `claude auth
/// status`, `codex login status`. None when it couldn't be told.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SignIn {
    pub signed_in: Option<bool>,
    pub plan: Option<String>,
    /// The account's email, else its name, as the tool printed it.
    pub who: Option<String>,
    /// Signed in with a key, not a plan.
    pub key_only: bool,
}

static CHECKS: Mutex<Vec<(String, Instant, SignIn)>> = Mutex::new(Vec::new());

/// Runs a check with a time limit: (exit ok, stdout + stderr).
fn run_limited(bin: &Path, args: &[&str], path: &str) -> Option<(bool, String)> {
    let mut child = crate::coding::command(bin).args(args).env("PATH", path).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().ok()?;
    let started = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                let out = child.wait_with_output().ok()?;
                let text = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
                return Some((status.success(), text));
            }
            Ok(None) if started.elapsed() < CHECK_TIMEOUT => std::thread::sleep(Duration::from_millis(50)),
            _ => {
                let _ = child.kill();
                return None;
            }
        }
    }
}

/// Reads a tool's own sign-in report.
pub fn read_sign_in(tool: &str, ok: bool, text: &str) -> SignIn {
    match tool {
        "claude" => {
            // "Login method: Claude Max account", "Organization: ...",
            // "Email: ...". Nothing else of the report is kept.
            let line = |head: &str| text.lines().find_map(|l| l.trim().strip_prefix(head)).map(|m| m.trim().to_string()).filter(|m| !m.is_empty());
            let plan = line("Login method:").map(|m| m.trim_end_matches(" account").to_string());
            let who = line("Email:").or_else(|| line("Organization:"));
            SignIn { signed_in: Some(ok), plan: if ok { plan } else { None }, who: if ok { who } else { None }, key_only: false }
        }
        "codex" => {
            // Its documentation: the active sign-in is printed, and it
            // leaves with 0 when signed in. A key is not their plan.
            let chatgpt = ok && text.contains("ChatGPT");
            let key_only = ok && !chatgpt && text.to_lowercase().contains("api key");
            SignIn { signed_in: Some(ok), plan: chatgpt.then(|| "ChatGPT".to_string()), who: None, key_only }
        }
        "agy" => {
            // Antigravity has no status command (its CLI reference, read
            // 2026-12-03). `agy models` lists the models the signed-in
            // account may use, and asks none of them: it answering with a
            // list is the sign-in. NOT RUN against a real Antigravity.
            let low = text.to_lowercase();
            let refused = ["authentication required", "not signed in", "sign in", "log in", "login"].iter().any(|w| low.contains(w));
            SignIn { signed_in: Some(ok && !text.trim().is_empty() && !refused), plan: None, who: None, key_only: false }
        }
        _ => SignIn::default(),
    }
}

/// Where Grok Build keeps its sign-in: `$GROK_HOME`, else `~/.grok` (its
/// authentication guide).
fn grok_auth_file() -> Option<std::path::PathBuf> {
    #[cfg(test)]
    if let Some(f) = TEST_GROK_AUTH.with(|t| t.borrow().clone()) {
        return Some(f);
    }
    let home = std::env::var_os("GROK_HOME").map(std::path::PathBuf::from).or_else(|| dirs::home_dir().map(|h| h.join(".grok")))?;
    Some(home.join("auth.json"))
}

#[cfg(test)]
thread_local! {
    static TEST_GROK_AUTH: std::cell::RefCell<Option<std::path::PathBuf>> = const { std::cell::RefCell::new(None) };
}

/// A test's own place for Grok Build's sign-in, on its thread.
#[cfg(test)]
pub(crate) fn test_grok_auth(file: Option<std::path::PathBuf>) {
    TEST_GROK_AUTH.with(|t| *t.borrow_mut() = file);
}

/// Asks the tool itself, now. No model is asked and nothing is spent.
pub fn ask_sign_in(tool: &str, bin: &Path, path: &str) -> SignIn {
    let args: &[&str] = match tool {
        "claude" => &["auth", "status", "--text"],
        "codex" => &["login", "status"],
        "agy" => &["models"],
        // Grok Build has no status command, and a command that needs a
        // sign-in may open one in the browser by itself. Its guide says a
        // sign-in is kept in one file, removed on `grok logout`: whether
        // the file is there is the answer. It is never opened. A key set
        // up in its settings is not seen here, and is not their plan.
        "grok" => {
            let there = grok_auth_file().is_some_and(|f| f.is_file());
            return SignIn { signed_in: Some(there), plan: None, who: None, key_only: false };
        }
        _ => return SignIn::default(),
    };
    match run_limited(bin, args, path) {
        Some((ok, text)) => read_sign_in(tool, ok, &text),
        None => SignIn::default(),
    }
}

pub fn sign_in(tool: &str, bin: &Path, path: &str) -> SignIn {
    if let Some((_, at, s)) = CHECKS.lock().unwrap().iter().find(|(t, _, _)| t == tool) {
        if at.elapsed() < CHECK_TTL {
            return s.clone();
        }
    }
    let s = ask_sign_in(tool, bin, path);
    let mut cache = CHECKS.lock().unwrap();
    cache.retain(|(t, _, _)| t != tool);
    cache.push((tool.to_string(), Instant::now(), s.clone()));
    s
}

/// Forgets what each tool last said, so the next ask is a new one.
pub fn forget_sign_ins() {
    CHECKS.lock().unwrap().clear();
}

/// The official commands to install and to sign in, shown to copy.
pub fn commands_for(tool: &str) -> (Option<&'static str>, Option<&'static str>) {
    match tool {
        "claude" => (Some("curl -fsSL https://claude.ai/install.sh | bash"), Some("claude auth login")),
        "codex" => (Some("brew install --cask codex"), Some("codex login")),
        // Antigravity signs in the first time it opens.
        "agy" => (Some("curl -fsSL https://antigravity.google/cli/install.sh | bash"), Some("agy")),
        "grok" => (Some("curl -fsSL https://x.ai/cli/install.sh | bash"), Some("grok login")),
        _ => (None, None),
    }
}

/// Why coding can't run now, in the person's words; None when it can:
/// GitHub with a ticked repository, or a coding tool signed in here with a
/// folder to work in (there is no "where" to choose any more).
pub fn not_ready(storage: &Storage) -> Option<String> {
    let tools = crate::coding::tools();
    let mac = tools.iter().any(|t| t.found && t.signed_in != Some(false)) && !crate::coding_place::work_folders(storage).is_empty();
    let cloud = crate::cloud_coding::github_connected() && !crate::coding_place::ticked(storage).is_empty();
    if mac || cloud {
        return None;
    }
    if !crate::cloud_coding::github_connected() {
        return Some("GitHub isn't connected yet.".into());
    }
    Some("No repository is ticked for Jelly yet.".into())
}

/// Opens Settings › Connected apps, where Coding is, for the person (they
/// asked about coding agents).
pub fn open_for(app: &AppHandle, why: &str) {
    crate::commands::reveal_main_view(app, "settings:apps");
    println!("[coding] Connected apps opened: {why}");
}

#[tauri::command(async)]
pub fn coding_setup_get(storage: State<'_, Storage>) -> Setup {
    setup(&storage)
}

/// What Ask and Talk do when the person asks about coding agents or how to
/// connect one (`show_coding_setup`).
pub fn show_for_question(app: &AppHandle) -> String {
    open_for(app, "You asked about coding agents.");
    "Coding is on their screen now, in Settings, Connected apps: connect GitHub once and tick the repositories Jelly may work on; the coding tool is the one signed in on their computer, and Jelly picks where each job runs. Say in one short sentence that it is open and nothing is connected until they do it; do not list the steps.".to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tools_own_report_says_whether_it_is_signed_in() {
        let s = read_sign_in("claude", true, "Login method: Claude Max account\nOrganization: x\nEmail: y");
        assert_eq!(s, SignIn { signed_in: Some(true), plan: Some("Claude Max".into()), who: Some("y".into()), key_only: false });
        assert_eq!(read_sign_in("claude", true, "Login method: Claude Max account\nOrganization: Acme").who.as_deref(), Some("Acme"));
        assert_eq!(read_sign_in("claude", false, "Email: y").who, None, "signed out names nobody");
        assert_eq!(read_sign_in("claude", false, "Not logged in").signed_in, Some(false));
        let c = read_sign_in("codex", true, "Logged in using ChatGPT");
        assert_eq!(c, SignIn { signed_in: Some(true), plan: Some("ChatGPT".into()), who: None, key_only: false });
        let k = read_sign_in("codex", true, "Logged in using an API key");
        assert!(k.signed_in == Some(true) && k.key_only && k.plan.is_none());
        assert_eq!(read_sign_in("codex", false, "Not logged in").signed_in, Some(false));
        // Antigravity: a list of models is signed in; anything else is not.
        assert_eq!(read_sign_in("agy", true, "Gemini 4 Neon\nGemini 4 Hydrogen\n").signed_in, Some(true));
        assert_eq!(read_sign_in("agy", false, "error: authentication required").signed_in, Some(false));
        assert_eq!(read_sign_in("agy", true, "Please sign in first").signed_in, Some(false));
        assert_eq!(read_sign_in("agy", true, "").signed_in, Some(false));
    }

    #[test]
    fn grok_builds_sign_in_is_its_file_being_there_never_its_contents() {
        let dir = std::env::temp_dir().join(format!("jelly-grok-auth-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("auth.json");
        test_grok_auth(Some(file.clone()));
        // No program is started for it.
        let none = std::path::Path::new("/nonexistent/grok");
        assert_eq!(ask_sign_in("grok", none, "").signed_in, Some(false));
        // Unreadable contents still count: it is never opened.
        std::fs::write(&file, [0xFF, 0xFE]).unwrap();
        assert_eq!(ask_sign_in("grok", none, ""), SignIn { signed_in: Some(true), plan: None, who: None, key_only: false });
        test_grok_auth(None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_setup_is_kept_as_chosen() {
        let st = Storage::in_memory_for_tests();
        assert_eq!(setup(&st), Setup::default());
        st.set_string_setting(SETUP_KEY, r#"{"done":true,"where":"cloud","tool":null,"cloud":"copilot","repos":["example/app"]}"#);
        let s = setup(&st);
        assert!(s.done && s.place == "cloud" && s.cloud.as_deref() == Some("copilot"));
        assert_eq!(s.repos, vec!["example/app".to_string()], "a setup saved earlier keeps its repositories");
        assert!(!s.repos_set && s.coder.is_none());
    }

    #[test]
    fn install_and_sign_in_commands_are_the_official_ones() {
        assert_eq!(commands_for("claude").1, Some("claude auth login"));
        assert!(commands_for("codex").0.unwrap().contains("codex"));
        assert_eq!(commands_for("agy"), (Some("curl -fsSL https://antigravity.google/cli/install.sh | bash"), Some("agy")));
        assert_eq!(commands_for("grok").1, Some("grok login"));
        assert_eq!(commands_for("other"), (None, None));
    }
}
