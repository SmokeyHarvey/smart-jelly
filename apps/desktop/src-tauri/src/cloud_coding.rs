//! Coding jobs in the cloud: the work comes back as a pull request on
//! GitHub, and the Mac can sleep.
//!
//! An agent hands a coding job to a cloud service the person connected with
//! their own plan: Claude Code in the cloud (`claude --cloud`), Codex cloud
//! (`codex cloud exec`), GitHub Copilot's coding agent, or Cursor's cloud
//! agents. Only the repositories the person picked in the setup are used.
//! Progress goes to the agent through the same door as a job on this Mac
//! (`coding::post`, the same event kinds). Smart Jelly never merges and
//! never pushes from the app: the service works on its own branch and the
//! person reviews the pull request on GitHub.
//!
//! Secrets (a GitHub token, a Cursor key) live in the Keychain only; the
//! setting `coding_cloud` keeps what is safe to show (the GitHub login, the
//! repository names, the Codex environment id).

use std::collections::HashSet;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tauri::{AppHandle, Manager, State};

use crate::storage::Storage;

// ---- where this file talks to ------------------------------------------------------------------
//
// Pinned here, one per line, for the URL guard in jobs.rs: GitHub's API
// (Copilot's tasks, the person's repositories), GitHub's device sign-in,
// Cursor's API, and GitHub's own pages (a pull request address).

const GITHUB_API: &str = "https://api.github.com";
const GITHUB_DEVICE_CODE: &str = "https://github.com/login/device/code";
const GITHUB_DEVICE_TOKEN: &str = "https://github.com/login/oauth/access_token";
const CURSOR_API: &str = "https://api.cursor.com";
const GITHUB_WEB: &str = "https://github.com/";
const HTTPS: &str = "https://";

const SAVED_KEY: &str = "coding_cloud";
const GITHUB_TOKEN_ACCOUNT: &str = "coding-github-token";
const CURSOR_KEY_ACCOUNT: &str = "coding-cursor-key";
/// GitHub's refresh token for the device sign-in (its user tokens last 8 h).
const GITHUB_REFRESH_ACCOUNT: &str = "coding-github-refresh";
/// Smart Jelly's GitHub App (github.com/apps/smart-jelly),
/// with device sign-in on and only Contents, Issues and Pull requests. A
/// client id is public; no client secret is ever needed for device sign-in,
/// its refresh included.
const GITHUB_APP_CLIENT_ID: &str = "Iv23liH4ekdtgupKAwBy";
const GITHUB_APP_SLUG: &str = "smart-jelly";

/// A job is followed this long, like a job on this Mac, which stops by
/// itself after 45 minutes. The service keeps working
/// after that; Jelly only stops watching.
const FOLLOW_FOR: Duration = Duration::from_secs(45 * 60);
const POLL_EVERY: Duration = Duration::from_secs(30);

pub const SERVICES: [&str; 4] = ["claude-cloud", "codex-cloud", "copilot", "cursor"];

/// One cloud service as the setup shows it (`CodingStatus.cloud[]`).
#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct CloudOption {
    pub id: &'static str,
    pub name: &'static str,
    pub needs: &'static str,
    pub how: &'static str,
    pub connected: bool,
    /// The account it is connected as: the GitHub login for Copilot, the
    /// Cursor account's email. None for the tools signed in on this Mac.
    pub account: Option<String>,
    /// The plan a tool on this Mac is signed in with ("Claude Max", "ChatGPT").
    pub plan: Option<String>,
    /// The repositories it can work on, for the person to pick from.
    pub repos: Vec<String>,
    /// The one thing the person must still do, in a plain sentence.
    pub setup: Option<String>,
}

fn name_of(id: &str) -> &'static str {
    match id {
        "claude-cloud" => "Claude Code in the cloud",
        "codex-cloud" => "Codex cloud",
        "copilot" => "GitHub Copilot",
        "cursor" => "Cursor",
        _ => "The cloud service",
    }
}

fn needs_of(id: &str) -> &'static str {
    match id {
        "claude-cloud" => "Claude Pro or Max, and your repository connected to Claude on GitHub.",
        "codex-cloud" => "A ChatGPT plan, and a Codex cloud environment set up once at chatgpt.com/codex.",
        "copilot" => "A paid Copilot plan. You sign in with GitHub.",
        "cursor" => "A Cursor plan with cloud agents. You paste an API key from Cursor's dashboard.",
        _ => "",
    }
}

fn how_of(id: &str) -> &'static str {
    match id {
        "claude-cloud" => "Jelly starts the job with Claude Code on this Mac, which hands it to Claude's cloud. It works on a new branch of your repository on GitHub and you follow it at claude.ai/code. Changes on this Mac that aren't pushed to GitHub are not in it.",
        "codex-cloud" => "Jelly starts the job with Codex on this Mac, in your Codex cloud environment. Codex works in its own copy of the repository; when it is done you look over the change on chatgpt.com/codex and open the pull request from there.",
        "copilot" => "Jelly gives the job to Copilot's coding agent on GitHub. It works on a new branch and opens a pull request in the repository for you to review.",
        "cursor" => "Jelly gives the job to a Cursor cloud agent. It works on a new branch and opens a pull request in the repository for you to review.",
        _ => "",
    }
}

/// What this Mac keeps about cloud coding, none of it secret.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
struct Saved {
    #[serde(default)]
    codex_env: Option<String>,
    #[serde(default)]
    github_login: Option<String>,
    #[serde(default)]
    github_repos: Vec<String>,
    /// GitHub's list with when each was pushed, for Coding.
    #[serde(default)]
    github_list: Vec<crate::coding_place::GhRepo>,
    /// When the device sign-in's token runs out (ms); None for a pasted token.
    #[serde(default)]
    github_expires_at: Option<i64>,
    #[serde(default)]
    cursor_account: Option<String>,
    #[serde(default)]
    cursor_repos: Vec<String>,
}

fn saved(storage: &Storage) -> Saved {
    serde_json::from_str(&storage.get_string_setting(SAVED_KEY, "")).unwrap_or_default()
}

fn save(storage: &Storage, s: &Saved) {
    storage.set_string_setting(SAVED_KEY, &serde_json::to_string(s).unwrap_or_default());
}

// ---- tools on this Mac (the same places coding.rs looks) ---------------------------------------

#[cfg(not(windows))]
fn home() -> PathBuf {
    std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("/"))
}

// On Windows the same places coding.rs looks, from coding.rs itself.
#[cfg(windows)]
use crate::coding::{find, home, tool_path};
use crate::coding::command;

/// An app started from the Dock has a bare PATH, without Homebrew or npm.
#[cfg(not(windows))]
fn bin_dirs() -> Vec<PathBuf> {
    let h = home();
    vec![
        h.join(".local/bin"),
        h.join(".claude/local"),
        PathBuf::from("/opt/homebrew/bin"),
        PathBuf::from("/usr/local/bin"),
        h.join(".npm-global/bin"),
        h.join(".bun/bin"),
        h.join(".cargo/bin"),
        h.join(".volta/bin"),
        // Codex as the ChatGPT app ships it.
        PathBuf::from("/Applications/ChatGPT.app/Contents/Resources/codex-cli/bin"),
        h.join("Applications/ChatGPT.app/Contents/Resources/codex-cli/bin"),
        PathBuf::from("/usr/bin"),
        PathBuf::from("/bin"),
    ]
}

#[cfg(not(windows))]
fn find(name: &str) -> Option<PathBuf> {
    bin_dirs().into_iter().map(|d| d.join(name)).find(|p| p.is_file())
}

#[cfg(not(windows))]
fn tool_path() -> String {
    let mut dirs: Vec<String> = bin_dirs().iter().map(|d| d.display().to_string()).collect();
    if let Ok(cur) = std::env::var("PATH") {
        dirs.push(cur);
    }
    dirs.join(":")
}

fn git(dir: &Path, args: &[&str]) -> Option<String> {
    let out = command(crate::coding::git_bin()).arg("-C").arg(dir).args(args).env("PATH", tool_path()).stdin(Stdio::null()).output().ok()?;
    out.status.success().then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// A command with a time limit: (exit ok, stdout, stderr), or None when it
/// hung and was stopped.
fn run_capped(mut cmd: Command, limit: Duration) -> Option<(bool, String, String)> {
    let child = cmd.env("PATH", tool_path()).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().ok()?;
    let pid = child.id();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(child.wait_with_output());
    });
    match rx.recv_timeout(limit) {
        Ok(Ok(out)) => Some((out.status.success(), String::from_utf8_lossy(&out.stdout).to_string(), String::from_utf8_lossy(&out.stderr).to_string())),
        _ => {
            #[cfg(not(windows))]
            unsafe {
                libc::kill(pid as i32, libc::SIGKILL);
            }
            #[cfg(windows)]
            crate::win_shell::end_process(pid, true);
            None
        }
    }
}

/// The person's project folders on this Mac whose origin is on GitHub, as
/// ("owner/name", folder path): the ones they added and the ones Jelly
/// already follows (nobody adds folders by hand for this).
fn local_repos(storage: &Storage) -> Vec<(String, String)> {
    crate::coding_place::local_map(storage)
}

/// Whether GitHub is connected (its sign-in is in the Keychain).
pub fn github_connected() -> bool {
    crate::keychain::get_item(GITHUB_TOKEN_ACCOUNT).is_some()
}

/// The GitHub account it is connected as.
pub fn github_account(storage: &Storage) -> Option<String> {
    github_connected().then(|| saved(storage).github_login).flatten()
}

/// GitHub's list of the person's repositories as last read, newest pushed
/// first; empty when GitHub isn't connected.
pub fn github_list(storage: &Storage) -> Vec<crate::coding_place::GhRepo> {
    if !github_connected() {
        return Vec::new();
    }
    let s = saved(storage);
    if !s.github_list.is_empty() {
        return crate::coding_place::newest_first(s.github_list);
    }
    s.github_repos.into_iter().map(|name| crate::coding_place::GhRepo { name, pushed_at: None }).collect()
}

/// Reads GitHub's list again (Coding opened). Nothing when not connected.
pub async fn refresh_github_list(storage: &Storage) -> Result<(), String> {
    let Some(token) = github_token(storage).await else { return Ok(()) };
    let list = github_repos(&token).await?;
    let mut s = saved(storage);
    s.github_repos = list.iter().map(|g| g.name.clone()).collect();
    s.github_list = list;
    save(storage, &s);
    Ok(())
}

/// "owner/name", as GitHub allows them.
pub fn valid_repo(r: &str) -> bool {
    let ok = |p: &str| !p.is_empty() && p.len() <= 100 && p != "." && p != ".." && p.chars().all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c));
    matches!(r.split_once('/'), Some((o, n)) if ok(o) && ok(n) && !n.contains('/'))
}

// ---- the option list ----------------------------------------------------------------------------

/// What the option list is built from, gathered cheaply.
#[derive(Default, Clone, Debug)]
struct Facts {
    claude_installed: bool,
    /// The plan Claude Code is signed in with ("Claude Max"); None when not
    /// signed in or it couldn't be told.
    claude_plan: Option<String>,
    claude_signed_in: Option<bool>,
    codex_installed: bool,
    codex_signed_in: Option<bool>,
    codex_chatgpt: bool,
    codex_env: Option<String>,
    github_token: bool,
    github_login: Option<String>,
    github_repos: Vec<String>,
    cursor_key: bool,
    cursor_account: Option<String>,
    cursor_repos: Vec<String>,
    local_repos: Vec<String>,
}

/// A Claude sign-in that can run cloud sessions: a Claude plan, not an API key.
fn claude_plan_ok(plan: Option<&str>) -> bool {
    plan.is_some_and(|p| p.to_lowercase().starts_with("claude"))
}

fn build_options(f: &Facts) -> Vec<CloudOption> {
    let opt = |id: &'static str, connected: bool, account: Option<String>, plan: Option<String>, repos: Vec<String>, setup: Option<&str>| CloudOption {
        id,
        name: name_of(id),
        needs: needs_of(id),
        how: how_of(id),
        connected,
        account,
        plan,
        repos,
        setup: setup.map(str::to_string),
    };
    let claude_ok = f.claude_installed && claude_plan_ok(f.claude_plan.as_deref());
    let claude_setup = if !f.claude_installed {
        Some("Install Claude Code on this Mac and sign in with your Claude account.")
    } else if f.claude_signed_in == Some(true) && !claude_ok {
        Some("Sign in to Claude Code with your Claude Pro or Max account instead of an API key.")
    } else if !claude_ok {
        Some("Sign in to Claude Code with your Claude account.")
    } else if f.local_repos.is_empty() {
        Some("Add a project folder whose code is on GitHub (On this Mac, Add a folder).")
    } else {
        Some("Install the Claude GitHub app on your repository, if you haven't yet.")
    };
    let codex_ok = f.codex_installed && f.codex_chatgpt && f.codex_env.is_some();
    let codex_setup = if !f.codex_installed {
        Some("Install Codex on this Mac and sign in with your ChatGPT account.")
    } else if !f.codex_chatgpt {
        Some("Sign in to Codex with your ChatGPT account.")
    } else if f.codex_env.is_none() {
        Some("Set up a Codex cloud environment at chatgpt.com/codex and paste its id here.")
    } else {
        None
    };
    let cursor_repos = if f.cursor_repos.is_empty() { f.github_repos.clone() } else { f.cursor_repos.clone() };
    vec![
        opt("claude-cloud", claude_ok, None, f.claude_plan.clone().filter(|_| claude_ok), f.local_repos.clone(), claude_setup),
        opt("codex-cloud", codex_ok, None, f.codex_chatgpt.then(|| "ChatGPT".to_string()), f.local_repos.clone(), codex_setup),
        opt(
            "copilot",
            f.github_token,
            f.github_token.then(|| f.github_login.clone()).flatten(),
            None,
            f.github_repos.clone(),
            (!f.github_token).then_some("Sign in with GitHub."),
        ),
        opt("cursor", f.cursor_key, f.cursor_key.then(|| f.cursor_account.clone()).flatten(), None, cursor_repos, (!f.cursor_key).then_some("Paste an API key from Cursor's dashboard.")),
    ]
}

/// The cloud services for the Coding tab. Cheap and safe when the tab
/// opens: the tools' own sign-in reports on this Mac (cached, with a time
/// limit), the Keychain, and what the last connect saved. Nothing is sent
/// anywhere and no one's usage is spent.
pub fn options(storage: &Storage) -> Vec<CloudOption> {
    let s = saved(storage);
    let path = tool_path();
    let claude = find("claude");
    let codex = find("codex");
    let (claude_in, codex_in) = std::thread::scope(|sc| {
        let a = sc.spawn(|| claude.as_deref().map(|b| crate::coding_setup::sign_in("claude", b, &path)));
        let b = sc.spawn(|| codex.as_deref().map(|b| crate::coding_setup::sign_in("codex", b, &path)));
        (a.join().ok().flatten(), b.join().ok().flatten())
    });
    let facts = Facts {
        claude_installed: claude.is_some(),
        claude_signed_in: claude_in.as_ref().and_then(|s| s.signed_in),
        claude_plan: claude_in.and_then(|s| s.plan),
        codex_installed: codex.is_some(),
        codex_signed_in: codex_in.as_ref().and_then(|s| s.signed_in),
        codex_chatgpt: codex_in.and_then(|s| s.plan).as_deref() == Some("ChatGPT"),
        codex_env: s.codex_env.clone(),
        github_token: crate::keychain::get_item(GITHUB_TOKEN_ACCOUNT).is_some(),
        github_login: s.github_login.clone(),
        github_repos: s.github_repos.clone(),
        cursor_key: crate::keychain::get_item(CURSOR_KEY_ACCOUNT).is_some(),
        cursor_account: s.cursor_account.clone(),
        cursor_repos: s.cursor_repos.clone(),
        local_repos: local_repos(storage).into_iter().map(|(r, _)| r).collect(),
    };
    build_options(&facts)
}

/// The repositories a cloud job may use: the ones the person ticked.
/// Nothing else is ever handed to a service.
fn allowed(storage: &Storage, _service: &str) -> Vec<String> {
    crate::coding_place::ticked(storage)
}

// ---- the web ------------------------------------------------------------------------------------

fn client() -> reqwest::Client {
    reqwest::Client::builder().timeout(Duration::from_secs(20)).user_agent("SmartJelly").build().unwrap_or_default()
}

/// A request's answer as (status, body), or None when it never arrived.
async fn send(req: reqwest::RequestBuilder) -> Option<(u16, Value)> {
    let res = req.send().await.ok()?;
    let status = res.status().as_u16();
    let text = res.text().await.unwrap_or_default();
    Some((status, serde_json::from_str(&text).unwrap_or(Value::Null)))
}

fn github(req: reqwest::RequestBuilder, token: &str) -> reqwest::RequestBuilder {
    req.bearer_auth(token).header("Accept", "application/vnd.github+json").header("X-GitHub-Api-Version", "2022-11-28")
}

fn cursor(req: reqwest::RequestBuilder, key: &str) -> reqwest::RequestBuilder {
    req.bearer_auth(key).header("Accept", "application/json")
}

const OFFLINE: &str = "Couldn't reach it just now. Check the internet connection and try again.";

/// The GitHub login a token belongs to (one harmless read).
async fn github_login(token: &str) -> Result<String, String> {
    match send(github(client().get(format!("{GITHUB_API}/user")), token)).await {
        Some((200, v)) => v.get("login").and_then(|l| l.as_str()).map(str::to_string).ok_or_else(|| "GitHub answered in a way Jelly didn't expect. Try again in a moment.".to_string()),
        Some((401, _)) => Err("GitHub didn't accept that token. Check it and try again.".into()),
        Some((403, _)) => Err("GitHub said that token may not read your account. Give it access and try again.".into()),
        Some(_) => Err("GitHub didn't answer just now. Try again in a moment.".into()),
        None => Err(OFFLINE.into()),
    }
}

/// "owner/name" of each repository in GitHub's list.
pub fn repos_from_github(v: &Value) -> Vec<crate::coding_place::GhRepo> {
    v.as_array()
        .into_iter()
        .flatten()
        .filter_map(|r| {
            let name = r.get("full_name").and_then(|n| n.as_str()).filter(|n| valid_repo(n))?;
            Some(crate::coding_place::GhRepo { name: name.to_string(), pushed_at: r.get("pushed_at").and_then(|p| p.as_str()).map(str::to_string) })
        })
        .collect()
}

/// "owner/name" of each repository in Cursor's list (owner + name, or the
/// repository's GitHub address).
pub fn repos_from_cursor(v: &Value) -> Vec<String> {
    let list = v.get("repositories").or_else(|| v.get("repos")).unwrap_or(v);
    let mut out: Vec<String> = Vec::new();
    for r in list.as_array().into_iter().flatten() {
        let s = |k: &str| r.get(k).and_then(|x| x.as_str()).unwrap_or("").to_string();
        let full = match (s("owner"), s("name")) {
            (o, n) if !o.is_empty() && !n.is_empty() => Some(format!("{o}/{n}")),
            _ => [s("repository"), s("url")].iter().find_map(|u| crate::coding::github_repo(u)),
        };
        if let Some(f) = full.filter(|f| valid_repo(f) && !out.contains(f)) {
            out.push(f);
        }
    }
    out
}

async fn github_repos(token: &str) -> Result<Vec<crate::coding_place::GhRepo>, String> {
    match send(github(client().get(format!("{GITHUB_API}/user/repos?per_page=100&sort=pushed")), token)).await {
        Some((200, v)) => Ok(crate::coding_place::newest_first(repos_from_github(&v))),
        Some((401, _)) => Err("GitHub didn't accept the saved sign-in. Connect GitHub again in Settings, Connected apps.".into()),
        Some(_) => Err("GitHub didn't answer just now. Try again in a moment.".into()),
        None => Err(OFFLINE.into()),
    }
}

/// The Cursor account a key belongs to (one harmless read).
async fn cursor_me(key: &str) -> Result<Option<String>, String> {
    for path in ["/v1/me", "/v0/me"] {
        match send(cursor(client().get(format!("{CURSOR_API}{path}")), key)).await {
            Some((200, v)) => return Ok(["userEmail", "email", "apiKeyName"].iter().find_map(|k| v.get(*k).and_then(|e| e.as_str()).map(str::to_string))),
            Some((404, _)) => continue,
            Some((401 | 403, _)) => return Err("Cursor didn't accept that key. Check it and try again.".into()),
            Some(_) => return Err("Cursor didn't answer just now. Try again in a moment.".into()),
            None => return Err(OFFLINE.into()),
        }
    }
    Err("Cursor didn't answer just now. Try again in a moment.".into())
}

async fn cursor_repos(key: &str) -> Result<Vec<String>, String> {
    for path in ["/v1/repositories", "/v0/repositories"] {
        match send(cursor(client().get(format!("{CURSOR_API}{path}")), key)).await {
            Some((200, v)) => return Ok(repos_from_cursor(&v)),
            Some((404, _)) => continue,
            Some((401 | 403, _)) => return Err("Cursor didn't accept the saved key. Paste it again.".into()),
            Some((429, _)) => return Err("Cursor lets Jelly read the list only now and then. Try again in a minute.".into()),
            Some(_) => return Err("Cursor didn't answer just now. Try again in a moment.".into()),
            None => return Err(OFFLINE.into()),
        }
    }
    Err("Cursor didn't answer just now. Try again in a moment.".into())
}

// ---- connecting ---------------------------------------------------------------------------------

/// Where a connect stands, for the setup to show.
#[derive(Serialize, Clone, Debug, Default, PartialEq)]
pub struct Connect {
    /// "code": show `user_code` and open `verification_uri`, then poll.
    /// "waiting": poll again in a few seconds. "connected": done.
    /// "paste": show a box for a token or key (`text` says which).
    /// "terminal": the person runs `command` in Terminal, then checks again.
    /// "env": a box for the Codex environment id. "expired" / "denied": start again.
    pub state: &'static str,
    pub user_code: Option<String>,
    pub verification_uri: Option<String>,
    pub account: Option<String>,
    pub command: Option<String>,
    pub text: Option<String>,
}

fn connect(state: &'static str, text: &str) -> Connect {
    Connect { state, text: Some(text.to_string()), ..Default::default() }
}

/// The GitHub sign-in waiting for the person to enter its code.
struct Device {
    code: String,
    every: Duration,
    next: Instant,
    until: Instant,
}

static DEVICE: Mutex<Option<Device>> = Mutex::new(None);

/// The GitHub OAuth app Copilot's sign-in uses: built in, set in the
/// environment, or set on this Mac (`github_oauth_client_id`).
fn github_client_id(storage: &Storage) -> Option<String> {
    option_env!("GITHUB_OAUTH_CLIENT_ID")
        .map(str::to_string)
        .or_else(|| std::env::var("GITHUB_OAUTH_CLIENT_ID").ok())
        .filter(|s| !s.trim().is_empty())
        .or_else(|| Some(storage.get_string_setting("github_oauth_client_id", "")).filter(|s| !s.trim().is_empty()))
        .or_else(|| Some(GITHUB_APP_CLIENT_ID.to_string()))
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '_'))
}

const COPILOT_PASTE: &str = "Make a fine-grained personal access token on GitHub (Settings, Developer settings, Personal access tokens) for the repositories Copilot may work on, with read and write access to contents, issues and pull requests, and paste it here.";
const CURSOR_PASTE: &str = "In Cursor's dashboard, make an API key and paste it here. It is kept in this Mac's Keychain.";

fn form(pairs: &[(&str, &str)]) -> String {
    let enc = |s: &str| s.bytes().map(|b| if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect::<String>();
    pairs.iter().map(|(k, v)| format!("{}={}", enc(k), enc(v))).collect::<Vec<_>>().join("&")
}

/// The tools on this Mac: connected when signed in with the right plan, or
/// the one thing to do (in Terminal, or the Codex environment id).
fn cli_connect(storage: &Storage, service: &str) -> Connect {
    let o = options(storage).into_iter().find(|o| o.id == service).unwrap_or_else(|| build_options(&Facts::default()).remove(0));
    if o.connected {
        return Connect { state: "connected", account: o.account, text: o.setup, ..Default::default() };
    }
    let (bin, login) = if service == "claude-cloud" { ("claude", "claude auth login") } else { ("codex", "codex login") };
    let text = o.setup.unwrap_or_default();
    if find(bin).is_none() {
        return connect("terminal", &text);
    }
    if service == "codex-cloud" && o.plan.as_deref() == Some("ChatGPT") {
        return connect("env", &text);
    }
    Connect { state: "terminal", command: Some(login.into()), text: Some(format!("{text} Open Terminal, run this, then press Check again.")), ..Default::default() }
}

/// Starts connecting a service. Copilot: GitHub's device sign-in when the
/// app has its OAuth app, else the paste box for a token.
#[tauri::command]
pub async fn coding_cloud_connect_start(storage: State<'_, Storage>, service: String) -> Result<Connect, String> {
    match service.as_str() {
        // GitHub itself and Copilot share one sign-in.
        "copilot" | "github" => {
            // Already signed in: only whether the app is installed on a
            // repository is left (Check again after installing it).
            if let Some(token) = github_token(&storage).await {
                return Ok(if github_installed(&token).await { Connect { state: "connected", account: saved(&storage).github_login, ..Default::default() } } else { install_needed() });
            }
            let Some(id) = github_client_id(&storage) else { return Ok(connect("paste", COPILOT_PASTE)) };
            let req = client().post(GITHUB_DEVICE_CODE).header("Accept", "application/json").header("Content-Type", "application/x-www-form-urlencoded").body(form(&[("client_id", &id)]));
            let v = match send(req).await {
                Some((200, v)) => v,
                Some(_) => return Ok(connect("paste", COPILOT_PASTE)),
                None => return Err(OFFLINE.into()),
            };
            let s = |k: &str| v.get(k).and_then(|x| x.as_str()).map(str::to_string);
            let (Some(code), Some(user_code), Some(uri)) = (s("device_code"), s("user_code"), s("verification_uri")) else {
                return Ok(connect("paste", COPILOT_PASTE));
            };
            let every = Duration::from_secs(v.get("interval").and_then(|i| i.as_u64()).unwrap_or(5).max(5));
            let until = Instant::now() + Duration::from_secs(v.get("expires_in").and_then(|i| i.as_u64()).unwrap_or(900));
            *DEVICE.lock().unwrap() = Some(Device { code, every, next: Instant::now() + every, until });
            Ok(Connect {
                state: "code",
                user_code: Some(user_code),
                verification_uri: Some(uri),
                text: Some("Open GitHub, enter this code and allow Smart Jelly. Jelly then sees your repositories and works only on the ones you tick.".into()),
                ..Default::default()
            })
        }
        "cursor" => Ok(connect("paste", CURSOR_PASTE)),
        "claude-cloud" | "codex-cloud" => Ok(cli_connect(&storage, &service)),
        _ => Err("That isn't a cloud coding service Jelly knows.".into()),
    }
}

/// Checks a connect once: Copilot's device sign-in, or the tools on this
/// Mac again. Call it every few seconds while it says "waiting".
#[tauri::command]
pub async fn coding_cloud_connect_poll(storage: State<'_, Storage>, service: String) -> Result<Connect, String> {
    if service != "copilot" && service != "github" {
        return match service.as_str() {
            "cursor" => Ok(if crate::keychain::get_item(CURSOR_KEY_ACCOUNT).is_some() { Connect { state: "connected", account: saved(&storage).cursor_account, ..Default::default() } } else { connect("paste", CURSOR_PASTE) }),
            "claude-cloud" | "codex-cloud" => Ok(cli_connect(&storage, &service)),
            _ => Err("That isn't a cloud coding service Jelly knows.".into()),
        };
    }
    let (code, wait) = {
        let mut d = DEVICE.lock().unwrap();
        let Some(dev) = d.as_mut() else {
            return Ok(if crate::keychain::get_item(GITHUB_TOKEN_ACCOUNT).is_some() { Connect { state: "connected", account: saved(&storage).github_login, ..Default::default() } } else { connect("expired", "Start the GitHub sign-in again.") });
        };
        if Instant::now() > dev.until {
            *d = None;
            return Ok(connect("expired", "The code ran out of time. Start the GitHub sign-in again."));
        }
        if Instant::now() < dev.next {
            return Ok(Connect { state: "waiting", ..Default::default() });
        }
        dev.next = Instant::now() + dev.every;
        (dev.code.clone(), dev.every)
    };
    let Some(id) = github_client_id(&storage) else { return Ok(connect("paste", COPILOT_PASTE)) };
    let req = client()
        .post(GITHUB_DEVICE_TOKEN)
        .header("Accept", "application/json")
        .header("Content-Type", "application/x-www-form-urlencoded")
        .body(form(&[("client_id", &id), ("device_code", &code), ("grant_type", "urn:ietf:params:oauth:grant-type:device_code")]));
    let Some((_, v)) = send(req).await else { return Ok(Connect { state: "waiting", ..Default::default() }) };
    if let Some(token) = v.get("access_token").and_then(|t| t.as_str()).filter(|t| !t.is_empty()) {
        *DEVICE.lock().unwrap() = None;
        let token = token.to_string();
        let out = finish_github(&storage, &token).await?;
        keep_github_refresh(&storage, &v);
        if out.state == "connected" && !github_installed(&token).await {
            return Ok(install_needed());
        }
        return Ok(out);
    }
    match v.get("error").and_then(|e| e.as_str()).unwrap_or("") {
        "authorization_pending" => Ok(Connect { state: "waiting", ..Default::default() }),
        "slow_down" => {
            if let Some(d) = DEVICE.lock().unwrap().as_mut() {
                d.every = wait + Duration::from_secs(5);
                d.next = Instant::now() + d.every;
            }
            Ok(Connect { state: "waiting", ..Default::default() })
        }
        "access_denied" => {
            *DEVICE.lock().unwrap() = None;
            Ok(connect("denied", "GitHub sign-in was cancelled. Nothing was connected."))
        }
        "expired_token" => {
            *DEVICE.lock().unwrap() = None;
            Ok(connect("expired", "The code ran out of time. Start the GitHub sign-in again."))
        }
        _ => {
            *DEVICE.lock().unwrap() = None;
            Ok(connect("paste", COPILOT_PASTE))
        }
    }
}

/// The refresh token and when the token runs out, from a device sign-in or
/// a refresh; a pasted token has neither.
fn keep_github_refresh(storage: &Storage, v: &Value) {
    let mut s = saved(storage);
    match v.get("refresh_token").and_then(|t| t.as_str()).filter(|t| !t.is_empty()) {
        Some(r) => {
            let _ = crate::keychain::set_item(GITHUB_REFRESH_ACCOUNT, r);
            s.github_expires_at = v.get("expires_in").and_then(|e| e.as_i64()).map(|e| now_ms() + e * 1000);
        }
        None => {
            crate::keychain::delete_item(GITHUB_REFRESH_ACCOUNT);
            s.github_expires_at = None;
        }
    }
    save(storage, &s);
}

/// Whether Smart Jelly's GitHub App is installed on at least one of the
/// person's repositories: signed in is not enough, the person also picks
/// the repositories it may touch, on GitHub.
async fn github_installed(token: &str) -> bool {
    match send(github(client().get(format!("{GITHUB_API}/user/installations")), token)).await {
        Some((200..=299, v)) => v.get("total_count").and_then(|n| n.as_u64()).unwrap_or(0) > 0,
        // Couldn't tell: not held up on it; the repository list says more.
        _ => true,
    }
}

fn install_needed() -> Connect {
    Connect {
        state: "install",
        verification_uri: Some(format!("{GITHUB_WEB}apps/{GITHUB_APP_SLUG}/installations/new")),
        text: Some("Signed in. Now install Smart Jelly on GitHub and pick the repositories it may work on. Only those are ever touched. Then press Check again.".into()),
        ..Default::default()
    }
}

/// The saved GitHub token, refreshed first when it is about to run out
/// (device sign-in tokens last 8 hours; the refresh needs no secret).
async fn github_token(storage: &Storage) -> Option<String> {
    let token = crate::keychain::get_item(GITHUB_TOKEN_ACCOUNT)?;
    let soon = saved(storage).github_expires_at.is_some_and(|at| at - now_ms() < 5 * 60_000);
    let Some(refresh) = soon.then(|| crate::keychain::get_item(GITHUB_REFRESH_ACCOUNT)).flatten() else { return Some(token) };
    let id = github_client_id(storage)?;
    let req = client()
        .post(GITHUB_DEVICE_TOKEN)
        .header("Accept", "application/json")
        .header("Content-Type", "application/x-www-form-urlencoded")
        .body(form(&[("client_id", &id), ("grant_type", "refresh_token"), ("refresh_token", &refresh)]));
    match send(req).await {
        Some((200..=299, v)) => match v.get("access_token").and_then(|t| t.as_str()).filter(|t| !t.is_empty()) {
            Some(fresh) => {
                let fresh = fresh.to_string();
                let _ = crate::keychain::set_item(GITHUB_TOKEN_ACCOUNT, &fresh);
                keep_github_refresh(storage, &v);
                println!("[cloud-coding] GitHub sign-in refreshed");
                Some(fresh)
            }
            None => Some(token),
        },
        _ => Some(token),
    }
}

/// The same, for a job's own thread.
fn github_token_now() -> Option<String> {
    let app = crate::agents::app()?;
    let storage = app.state::<Storage>();
    crate::rt::block_on(github_token(&storage))
}

/// A GitHub token that works: kept in the Keychain, its login and the
/// repositories it can see saved for the setup.
async fn finish_github(storage: &Storage, token: &str) -> Result<Connect, String> {
    let login = github_login(token).await?;
    let repos = github_repos(token).await.unwrap_or_default();
    crate::keychain::set_item(GITHUB_TOKEN_ACCOUNT, token)?;
    let mut s = saved(storage);
    s.github_login = Some(login.clone());
    s.github_repos = repos.iter().map(|g| g.name.clone()).collect();
    s.github_list = repos;
    save(storage, &s);
    println!("[cloud-coding] GitHub connected ({} repositories)", s.github_repos.len());
    Ok(Connect { state: "connected", account: Some(login), ..Default::default() })
}

/// A pasted Copilot token or Cursor key: checked with one read, then kept
/// in the Keychain (never a setting, never a log).
#[tauri::command]
pub async fn coding_cloud_save_key(storage: State<'_, Storage>, service: String, key: String) -> Result<Connect, String> {
    let key = key.trim().to_string();
    if key.is_empty() {
        return Err("Paste it first.".into());
    }
    if key.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err("That doesn't look like a key. Copy it again and paste only the key.".into());
    }
    match service.as_str() {
        "copilot" => {
            let out = finish_github(&storage, &key).await?;
            keep_github_refresh(&storage, &serde_json::json!({}));
            Ok(out)
        }
        "cursor" => {
            let account = cursor_me(&key).await?;
            crate::keychain::set_item(CURSOR_KEY_ACCOUNT, &key)?;
            let repos = cursor_repos(&key).await.unwrap_or_default();
            let mut s = saved(&storage);
            s.cursor_account = account.clone();
            if !repos.is_empty() {
                s.cursor_repos = repos;
            }
            save(&storage, &s);
            println!("[cloud-coding] Cursor connected ({} repositories)", s.cursor_repos.len());
            Ok(Connect { state: "connected", account, ..Default::default() })
        }
        _ => Err("Only GitHub Copilot and Cursor take a pasted key.".into()),
    }
}

/// The Codex cloud environment jobs run in (its id from chatgpt.com/codex).
#[tauri::command(async)]
pub fn coding_cloud_set_env(storage: State<'_, Storage>, env_id: String) -> Result<Vec<CloudOption>, String> {
    let id = env_id.trim();
    if id.is_empty() || id.len() > 100 || !id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
        return Err("That doesn't look like an environment id. Copy it from the environment's page on chatgpt.com/codex.".into());
    }
    let mut s = saved(&storage);
    s.codex_env = Some(id.to_string());
    save(&storage, &s);
    Ok(options(&storage))
}

/// Forgets a service: its token or key leaves the Keychain. The tools on
/// this Mac stay signed in to their own accounts (that is theirs to change).
#[tauri::command(async)]
pub fn coding_cloud_disconnect(storage: State<'_, Storage>, service: String) -> Vec<CloudOption> {
    let mut s = saved(&storage);
    match service.as_str() {
        "copilot" | "github" => {
            crate::keychain::delete_item(GITHUB_TOKEN_ACCOUNT);
            crate::keychain::delete_item(GITHUB_REFRESH_ACCOUNT);
            *DEVICE.lock().unwrap() = None;
            s.github_expires_at = None;
            s.github_login = None;
            s.github_repos.clear();
            s.github_list.clear();
        }
        "cursor" => {
            crate::keychain::delete_item(CURSOR_KEY_ACCOUNT);
            s.cursor_account = None;
            s.cursor_repos.clear();
        }
        "codex-cloud" => s.codex_env = None,
        _ => {}
    }
    save(&storage, &s);
    options(&storage)
}

/// The repositories a service can work on, fresh: from GitHub or Cursor
/// with the saved sign-in, or from the allowed folders on this Mac.
#[tauri::command]
pub async fn coding_cloud_repos(storage: State<'_, Storage>, service: String) -> Result<Vec<String>, String> {
    match service.as_str() {
        "copilot" | "github" => {
            let token = github_token(&storage).await.ok_or("Sign in with GitHub first.")?;
            let list = github_repos(&token).await?;
            let names: Vec<String> = list.iter().map(|g| g.name.clone()).collect();
            let mut s = saved(&storage);
            s.github_repos = names.clone();
            s.github_list = list;
            save(&storage, &s);
            Ok(names)
        }
        "cursor" => {
            let key = crate::keychain::get_item(CURSOR_KEY_ACCOUNT).ok_or("Paste a Cursor API key first.")?;
            match cursor_repos(&key).await {
                Ok(repos) if !repos.is_empty() => {
                    let mut s = saved(&storage);
                    s.cursor_repos = repos.clone();
                    save(&storage, &s);
                    Ok(repos)
                }
                // Cursor allows this list only now and then: the last one stands.
                other => {
                    let s = saved(&storage);
                    if !s.cursor_repos.is_empty() {
                        Ok(s.cursor_repos)
                    } else {
                        other
                    }
                }
            }
        }
        "claude-cloud" | "codex-cloud" => Ok(local_repos(&storage).into_iter().map(|(r, _)| r).collect()),
        _ => Err("That isn't a cloud coding service Jelly knows.".into()),
    }
}

// ---- reading what the services say -------------------------------------------------------------

fn strip_ansi(s: &str) -> String {
    static RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    RE.get_or_init(|| regex::Regex::new(r"\x1b\][^\x07\x1b]*(\x07|\x1b\\)|\x1b\[[0-9;?]*[A-Za-z]").unwrap()).replace_all(s, "").to_string()
}

/// Every web address in a piece of text.
pub fn urls_in(text: &str) -> Vec<String> {
    let text = strip_ansi(text);
    let mut out = Vec::new();
    let mut rest = text.as_str();
    while let Some(i) = rest.find(HTTPS) {
        let tail = &rest[i..];
        let end = tail.find(|c: char| c.is_whitespace() || "\"'<>()[]{}`".contains(c)).unwrap_or(tail.len());
        let url = tail[..end].trim_end_matches(['.', ',', ';', ':', '!', '?']);
        if url.len() > HTTPS.len() && !out.iter().any(|u: &String| u == url) {
            out.push(url.to_string());
        }
        rest = &tail[end..];
    }
    out
}

fn is_pr_url(u: &str) -> bool {
    u.strip_prefix(GITHUB_WEB).is_some_and(|rest| {
        let parts: Vec<&str> = rest.split(['?', '#']).next().unwrap_or("").split('/').collect();
        parts.len() >= 4 && valid_repo(&format!("{}/{}", parts[0], parts[1])) && parts[2] == "pull" && !parts[3].is_empty() && parts[3].chars().all(|c| c.is_ascii_digit())
    })
}

/// A pull request's address anywhere in a service's answer. The field it is
/// in is not documented for every service, so every string is looked at,
/// and a `pull_request` with only a number is turned into its address.
pub fn find_pr_url(v: &Value, repo: &str) -> Option<String> {
    match v {
        Value::String(s) => urls_in(s).into_iter().find(|u| is_pr_url(u)),
        Value::Array(a) => a.iter().find_map(|x| find_pr_url(x, repo)),
        Value::Object(m) => {
            for (k, x) in m {
                if let Some(u) = find_pr_url(x, repo) {
                    return Some(u);
                }
                let num = |x: &Value| x.as_u64().or_else(|| x.get("number").and_then(|n| n.as_u64()));
                if (k == "pull_request" || k == "pull_request_number" || k == "pr_number") && valid_repo(repo) {
                    if let Some(n) = num(x) {
                        return Some(format!("{GITHUB_WEB}{repo}/pull/{n}"));
                    }
                }
            }
            None
        }
        _ => None,
    }
}

/// A page of the service's own where the job can be followed: the first
/// address on one of its hosts.
pub fn find_url_on(v: &Value, hosts: &[&str]) -> Option<String> {
    let on = |u: &str| u.strip_prefix(HTTPS).is_some_and(|r| hosts.iter().any(|h| r.starts_with(h)));
    match v {
        Value::String(s) => urls_in(s).into_iter().find(|u| on(u)),
        Value::Array(a) => a.iter().find_map(|x| find_url_on(x, hosts)),
        Value::Object(m) => m.values().find_map(|x| find_url_on(x, hosts)),
        _ => None,
    }
}

/// A job's id in a service's answer: `id`, or one level in (`task.id`, `agent.id`).
pub fn find_id(v: &Value) -> Option<String> {
    let as_id = |x: &Value| x.as_str().map(str::to_string).or_else(|| x.as_u64().map(|n| n.to_string())).filter(|s| !s.is_empty() && s.len() <= 200);
    v.get("id").and_then(as_id).or_else(|| ["task", "agent", "data"].iter().find_map(|k| v.get(*k).and_then(|o| o.get("id")).and_then(as_id)))
}

/// Where a cloud job stands.
#[derive(Debug, Clone, PartialEq)]
pub enum Phase {
    /// Still at work, in a few words.
    Running(String),
    /// Stopped and waiting for the person on the service's own page.
    Waiting(String),
    Done,
    Failed(String),
}

pub fn copilot_phase(state: &str) -> Phase {
    match state {
        "queued" => Phase::Running("Copilot has the job and is about to start.".into()),
        "in_progress" => Phase::Running("Copilot is working on it.".into()),
        "completed" => Phase::Done,
        "waiting_for_user" => Phase::Waiting("Copilot is waiting for you on GitHub.".into()),
        "idle" => Phase::Waiting("Copilot has stopped and is waiting on GitHub.".into()),
        "failed" => Phase::Failed("Copilot couldn't finish the job.".into()),
        "timed_out" => Phase::Failed("Copilot ran out of time on the job.".into()),
        "cancelled" => Phase::Failed("The job was cancelled on GitHub.".into()),
        _ => Phase::Running("Copilot is working on it.".into()),
    }
}

pub fn cursor_phase(status: &str) -> Phase {
    match status.to_ascii_uppercase().as_str() {
        "CREATING" | "PENDING" | "QUEUED" => Phase::Running("Cursor is starting its cloud agent.".into()),
        "RUNNING" => Phase::Running("Cursor's cloud agent is working on it.".into()),
        "FINISHED" | "COMPLETED" => Phase::Done,
        "ERROR" | "FAILED" => Phase::Failed("Cursor's cloud agent couldn't finish the job.".into()),
        "CANCELLED" => Phase::Failed("The job was cancelled in Cursor.".into()),
        "EXPIRED" => Phase::Failed("Cursor's cloud agent ran out of time on the job.".into()),
        _ => Phase::Running("Cursor's cloud agent is working on it.".into()),
    }
}

/// `codex cloud status` prints "[PENDING] title"; None when there is no
/// status in what it printed.
pub fn codex_phase(out: &str) -> Option<Phase> {
    let out = strip_ansi(out);
    let word = out.split('[').skip(1).find_map(|p| p.split_once(']').map(|(w, _)| w.trim().to_ascii_uppercase()).filter(|w| !w.is_empty() && w.chars().all(|c| c.is_ascii_alphabetic() || c == '_')))?;
    Some(match word.as_str() {
        "PENDING" | "RUNNING" | "QUEUED" => Phase::Running("Codex is working on it.".into()),
        "READY" | "APPLIED" => Phase::Done,
        "ERROR" | "FAILED" => Phase::Failed("Codex couldn't finish the job.".into()),
        _ => Phase::Running("Codex is working on it.".into()),
    })
}

/// The Codex task a `codex cloud exec` started: its page and its id.
pub fn codex_task(out: &str) -> (Option<String>, Option<String>) {
    let urls = urls_in(out);
    let url = urls.iter().find(|u| u.contains("chatgpt.com/codex")).cloned();
    let id = url
        .as_deref()
        .and_then(|u| u.split(['?', '#']).next().unwrap_or("").rsplit('/').next().map(str::to_string))
        .filter(|s| s.starts_with("task_"))
        .or_else(|| strip_ansi(out).split(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '-')).find(|w| w.starts_with("task_") && w.len() > 6).map(str::to_string));
    (url, id)
}

/// The session `claude --cloud` made: its page ("View: ...") and its id
/// ("Resume with: claude --teleport <id>").
pub fn claude_session(out: &str) -> (Option<String>, Option<String>) {
    let clean = strip_ansi(out);
    let url = urls_in(&clean).into_iter().find(|u| u.contains("claude.ai/code"));
    let id = clean.lines().find_map(|l| l.split_once("--teleport").map(|(_, r)| r.trim().to_string())).filter(|s| !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-'));
    (url, id)
}

/// The files a unified diff changes, with lines added and removed.
pub fn diff_files(diff: &str) -> Vec<Value> {
    let mut out: Vec<(String, u32, u32)> = Vec::new();
    for l in diff.lines() {
        if let Some(rest) = l.strip_prefix("diff --git ") {
            let path = rest.split_once(" b/").map(|(_, b)| b.to_string()).unwrap_or_else(|| rest.trim_start_matches("a/").to_string());
            out.push((path, 0, 0));
        } else if let Some(last) = out.last_mut() {
            if l.starts_with('+') && !l.starts_with("+++") {
                last.1 += 1;
            } else if l.starts_with('-') && !l.starts_with("---") {
                last.2 += 1;
            }
        }
    }
    out.into_iter().map(|(path, plus, minus)| json!({ "path": path, "plus": plus, "minus": minus })).collect()
}

/// The job for a cloud service, with the same limits as a job on this Mac:
/// its own branch, the project's checks, and never a merge.
fn prompt_for(task: &str, service: &str) -> String {
    if service == "codex-cloud" {
        return format!(
            "{task}\n\nAfter the change, run the project's build or tests if it has any. Do not merge or push anything, and leave repository settings alone: the person reviews the change and opens the pull request themselves. Finish with a short plain summary of what changed and how the checks went."
        );
    }
    format!(
        "{task}\n\nCreate a new branch for this job and stay off the default branch. After the change, run the project's build or tests if it has any, then push only that branch and open a pull request so the person can review it. Do not merge it, push anywhere else or alter repository settings: merging is the person's decision. Finish with a short plain summary of what changed and how the checks went."
    )
}

// ---- running a job ------------------------------------------------------------------------------

/// What this Mac keeps about a cloud job while it is followed, so a
/// restart picks it up again.
#[derive(Serialize, Deserialize, Clone, Debug)]
struct CloudJob {
    agent_id: String,
    job_id: String,
    service: String,
    repo: String,
    task: String,
    remote_id: String,
    url: Option<String>,
    started_ms: i64,
    /// How long Jelly has actually followed it, across relaunches: time the
    /// Mac slept or the app was closed doesn't count (continuity research,
    /// 2026-11-27: a job that finished while the Mac slept was reported as
    /// "still at work after 45 minutes" and its pull request never told).
    #[serde(default)]
    followed_ms: u64,
}

/// Whether following has run its time, counting only time actually
/// followed (pure, for the tests).
fn followed_enough(before_ms: u64, this_run: Duration) -> bool {
    Duration::from_millis(before_ms) + this_run > FOLLOW_FOR
}

fn jobs_dir() -> PathBuf {
    crate::app_paths::db_dir().join("coding").join("cloud")
}

fn job_path(job_id: &str) -> PathBuf {
    jobs_dir().join(format!("{job_id}.json"))
}

fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

/// Jobs the person stopped: following ends at the next look.
static STOPPED: Mutex<Option<HashSet<String>>> = Mutex::new(None);

fn stopped(job_id: &str) -> bool {
    STOPPED.lock().unwrap().as_ref().is_some_and(|s| s.contains(job_id))
}

/// Stops following a cloud job (the agent's Stop). The service may keep
/// going on its own page; Jelly says so.
pub fn stop(job_id: &str) {
    STOPPED.lock().unwrap().get_or_insert_with(HashSet::new).insert(job_id.to_string());
}

/// Whether a job id is a cloud job this Mac is following.
pub fn is_cloud_job(job_id: &str) -> bool {
    job_path(job_id).is_file()
}

fn fail(agent_id: &str, job_id: &str, why: &str) {
    crate::coding::post(agent_id, job_id, vec![json!({ "kind": "failed", "text": why })]);
}

fn say(agent_id: &str, job_id: &str, text: &str) {
    crate::coding::post(agent_id, job_id, vec![json!({ "kind": "say", "text": text })]);
}

/// Starts a cloud job in its own thread. Progress goes to the agent as
/// "started", "say", then "done" or "failed".
pub fn start(app: &AppHandle, agent_id: &str, job_id: &str, service: &str, repo: &str, task: &str) {
    let (app, agent_id, job_id, service, repo, task) = (app.clone(), agent_id.to_string(), job_id.to_string(), service.to_string(), repo.trim().to_string(), task.to_string());
    std::thread::spawn(move || run(&app, &agent_id, &job_id, &service, &repo, &task));
}

fn run(app: &AppHandle, agent_id: &str, job_id: &str, service: &str, repo: &str, task: &str) {
    let storage = app.state::<Storage>();
    if !SERVICES.contains(&service) {
        return fail(agent_id, job_id, "That isn't a cloud coding service Jelly knows.");
    }
    // Only a repository the person picked for this service (case as GitHub keeps it).
    let Some(repo) = allowed(&storage, service).into_iter().find(|r| r.eq_ignore_ascii_case(repo)) else {
        return fail(agent_id, job_id, &format!("\"{repo}\" isn't one of the repositories {} may work on (Settings, Connected apps).", name_of(service)));
    };
    let started = Instant::now();
    println!("[cloud-coding] job {} starting: {service} on {repo}", &job_id[..8.min(job_id.len())]);
    // The same context a job on this Mac starts with, smaller for a request
    // body, so it has the shared memory too.
    // One shared memory per project: the folder it is checked out in here
    // when there is one, so local and cloud jobs on it read the same.
    let dir = local_repos(&storage).into_iter().find(|(r, _)| r.eq_ignore_ascii_case(&repo)).map(|(_, d)| d);
    let project = crate::job_context::project_of(dir.as_deref().unwrap_or(&repo));
    PROJECTS.lock().unwrap().get_or_insert_with(Default::default).insert(repo.to_lowercase(), project.clone());
    let context = crate::job_context::for_job(app, agent_id, job_id, task, None, &project, dir.as_deref().map(Path::new), crate::job_context::CAP_CLOUD);
    let asked = task;
    let task = format!("{task}{context}");
    let task = task.as_str();
    match service {
        "claude-cloud" => match run_claude(&storage, agent_id, job_id, &repo, task, started) {
            ClaudeEnd::Handed => {}
            ClaudeEnd::NotStarted(why) if stopped(job_id) => fail(agent_id, job_id, &why),
            ClaudeEnd::NotStarted(why) => {
                // The cloud couldn't take it: its jobs run on this Mac until
                // the person gives Claude access, starting with
                // this one when the project is here.
                crate::coding_place::mark_unreachable(&storage, &repo);
                if !crate::coding_place::mac_instead(app, agent_id, job_id, &repo, asked, crate::os_words::by_os!("Claude couldn't start this in the cloud, so it runs on this Mac.", "Claude couldn't start this in the cloud, so it runs on this PC.")) {
                    fail(agent_id, job_id, &why);
                }
            }
        },
        "codex-cloud" => run_codex(&storage, agent_id, job_id, &repo, task),
        "copilot" => run_copilot(agent_id, job_id, &repo, task),
        _ => run_cursor(agent_id, job_id, &repo, task),
    }
}

/// The project each cloud repository's jobs share memory with (its folder
/// here), as found when its job started; the repository's own name after a
/// restart.
static PROJECTS: std::sync::Mutex<Option<std::collections::HashMap<String, String>>> = std::sync::Mutex::new(None);

/// A cloud job's end in its project's shared memory:
/// what was asked and where its work is, for the next job.
fn remember_end(repo: &str, job_id: &str, task: &str, text: &str, outcome: &str) {
    let project = PROJECTS.lock().unwrap().as_ref().and_then(|m| m.get(&repo.to_lowercase()).cloned()).unwrap_or_else(|| crate::job_context::project_of(repo));
    crate::job_context::remember_job(
        &project,
        crate::job_context::Learned {
            job_id: job_id.to_string(),
            at: now_ms(),
            asked: task.chars().take(300).collect(),
            did: text.chars().take(700).collect(),
            check: Vec::new(),
            outcome: outcome.to_string(),
            lesson: crate::job_context::lesson_in(text),
            task_id: None,
        },
    );
}

fn started_event(service: &str, repo: &str, url: Option<&str>, extra: Value) -> Value {
    let mut ev = json!({ "kind": "started", "tool": service, "folder": repo, "cloud": true, "url": url });
    if let (Some(m), Value::Object(x)) = (ev.as_object_mut(), extra) {
        m.extend(x);
    }
    ev
}

fn done_event(ok: bool, text: &str, url: Option<&str>, diff: &str, seconds: u64, following: bool) -> Value {
    json!({ "kind": "done", "ok": ok, "text": text, "url": url, "files": diff_files(diff), "diff": diff.chars().take(24_000).collect::<String>(), "seconds": seconds, "cloud": true, "following": following })
}

/// How handing a job to Claude's cloud went.
enum ClaudeEnd {
    Handed,
    /// It didn't start there, and why in the person's words.
    NotStarted(String),
}

/// Claude Code in the cloud: `claude --cloud` in the person's own folder
/// for the repository (it starts from what GitHub has of the current
/// branch). There is no status to read afterwards, so the job is handed
/// over with its address and Jelly says where to follow it.
fn run_claude(storage: &Storage, agent_id: &str, job_id: &str, repo: &str, task: &str, started: Instant) -> ClaudeEnd {
    let Some((_, folder)) = local_repos(storage).into_iter().find(|(r, _)| r.eq_ignore_ascii_case(repo)) else {
        return ClaudeEnd::NotStarted(format!("Claude Code in the cloud starts from the project's folder on {here}, and {repo} isn't on {here}.", here = crate::os_words::here()));
    };
    let Some(bin) = find("claude") else { return ClaudeEnd::NotStarted(crate::os_words::by_os!("Claude Code isn't on this Mac.", "Claude Code isn't on this PC.").into()) };
    let dir = Path::new(&folder);
    let branch = git(dir, &["rev-parse", "--abbrev-ref", "HEAD"]).unwrap_or_default();
    // Unpushed commits aren't in the cloud copy: say so first.
    match git(dir, &["rev-list", "--count", "@{u}..HEAD"]).and_then(|n| n.parse::<u32>().ok()) {
        Some(0) => {}
        Some(n) => say(agent_id, job_id, &format!("{n} commit(s) on {branch} aren't pushed to GitHub yet, so Claude's cloud copy won't have them.")),
        None => say(agent_id, job_id, &format!("The branch {branch} isn't on GitHub, so Claude's cloud copy starts from what GitHub has.")),
    }
    let uncommitted = crate::coding::uncommitted_count(dir);
    if uncommitted > 0 {
        say(agent_id, job_id, &format!("{uncommitted} file(s) changed on this Mac and not committed aren't in the cloud copy."));
    }
    let child = command(&bin)
        .arg("--cloud")
        .arg(prompt_for(task, "claude-cloud"))
        .current_dir(dir)
        .env("PATH", tool_path())
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn();
    let mut child = match child {
        Ok(c) => c,
        Err(_) => return ClaudeEnd::NotStarted(crate::os_words::by_os!("Claude Code didn't start on this Mac.", "Claude Code didn't start on this PC.").into()),
    };
    let out = Arc::new(Mutex::new(String::new()));
    for pipe in [child.stdout.take().map(|p| Box::new(p) as Box<dyn std::io::Read + Send>), child.stderr.take().map(|p| Box::new(p) as Box<dyn std::io::Read + Send>)].into_iter().flatten() {
        let out = out.clone();
        std::thread::spawn(move || {
            for line in BufReader::new(pipe).lines().map_while(Result::ok) {
                out.lock().unwrap().push_str(&format!("{line}\n"));
            }
        });
    }
    // It prints the session and exits; when it stays attached instead, the
    // session is already in Claude's cloud and this Mac's side is let go.
    let mut seen_at: Option<Instant> = None;
    let exited = loop {
        let text = out.lock().unwrap().clone();
        if seen_at.is_none() && claude_session(&text).0.is_some() {
            seen_at = Some(Instant::now());
        }
        match child.try_wait() {
            Ok(Some(status)) => break Some(status.success()),
            Ok(None) if stopped(job_id) || started.elapsed() > Duration::from_secs(180) || seen_at.is_some_and(|t| t.elapsed() > Duration::from_secs(15)) => {
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(250)),
            Err(_) => break None,
        }
    };
    std::thread::sleep(Duration::from_millis(200));
    let text = out.lock().unwrap().clone();
    let (url, session) = claude_session(&text);
    let Some(url) = url else {
        let said: String = strip_ansi(&text).lines().map(str::trim).filter(|l| l.starts_with("Error")).map(|l| l.trim_start_matches("Error:").trim()).collect::<Vec<_>>().join(" ").chars().take(300).collect();
        println!("[cloud-coding] job {}: claude --cloud gave no session ({})", &job_id[..8.min(job_id.len())], if exited == Some(true) { "exit ok" } else { "not ok" });
        let why = if stopped(job_id) {
            "Stopped before it started.".to_string()
        } else if said.is_empty() {
            "Claude Code couldn't start a cloud session. Check that Claude Code is signed in with your Claude plan and that the repository is connected to Claude on GitHub.".to_string()
        } else {
            format!("Claude Code couldn't start a cloud session: {said}")
        };
        return ClaudeEnd::NotStarted(why);
    };
    let base = crate::coding::base_of(dir);
    crate::coding::post(agent_id, job_id, vec![started_event("claude-cloud", repo, Some(&url), json!({ "branch": branch, "base": base, "session": session }))]);
    println!("[cloud-coding] job {} handed to Claude's cloud", &job_id[..8.min(job_id.len())]);
    let text = format!("Claude Code is working on it in Claude's cloud, on a new branch of {repo}. Follow it at {url}, where you can also open the pull request when it is ready. Jelly doesn't merge it.");
    crate::coding::post(agent_id, job_id, vec![done_event(true, &text, Some(&url), "", started.elapsed().as_secs(), false)]);
    remember_end(repo, job_id, task, &text, "handed to Claude Code in the cloud; its work and pull request are on GitHub");
    ClaudeEnd::Handed
}

/// Codex cloud: `codex cloud exec` in the person's environment, then
/// `codex cloud status` until it is ready, and the change with `codex cloud
/// diff`. Codex never opens a pull request: the person does, on its page.
fn run_codex(storage: &Storage, agent_id: &str, job_id: &str, repo: &str, task: &str) {
    let Some(bin) = find("codex") else { return fail(agent_id, job_id, crate::os_words::by_os!("Codex isn't on this Mac. Install it and sign in with your ChatGPT account (Settings, Connected apps).", "Codex isn't on this PC. Install it and sign in with your ChatGPT account (Settings, Connected apps).")) };
    let Some(env) = saved(storage).codex_env else { return fail(agent_id, job_id, "No Codex cloud environment is set yet. Set one up at chatgpt.com/codex and paste its id in Settings, Connected apps.") };
    let dir = local_repos(storage).into_iter().find(|(r, _)| r.eq_ignore_ascii_case(repo)).map(|(_, p)| PathBuf::from(p)).unwrap_or_else(home);
    let mut cmd = command(&bin);
    cmd.args(["cloud", "exec", "--env", &env]).arg(prompt_for(task, "codex-cloud")).current_dir(&dir);
    let Some((ok, out, err)) = run_capped(cmd, Duration::from_secs(120)) else { return fail(agent_id, job_id, "Codex didn't answer in time when starting the job.") };
    let (url, id) = codex_task(&format!("{out}\n{err}"));
    let Some(id) = id else {
        let said: String = strip_ansi(&err).lines().map(str::trim).filter(|l| !l.is_empty()).last().unwrap_or("").chars().take(300).collect();
        println!("[cloud-coding] job {}: codex cloud exec gave no task ({})", &job_id[..8.min(job_id.len())], if ok { "exit ok" } else { "not ok" });
        return fail(agent_id, job_id, &if said.is_empty() { "Codex couldn't start the job in the cloud. Check its sign-in and the environment id.".to_string() } else { format!("Codex couldn't start the job in the cloud: {said}") });
    };
    let job = CloudJob { agent_id: agent_id.into(), job_id: job_id.into(), service: "codex-cloud".into(), repo: repo.into(), task: task.chars().take(400).collect(), remote_id: id, url: url.clone(), started_ms: now_ms(), followed_ms: 0 };
    crate::coding::post(agent_id, job_id, vec![started_event("codex-cloud", repo, url.as_deref(), json!({}))]);
    follow(job);
}

/// Copilot's coding agent takes the job, on GitHub with the person's own
/// GitHub sign-in and nothing else: (its task id, a page to follow it).
/// `api` is GitHub's API (a stand-in in the tests). Err is the card's words.
async fn copilot_start(api: &str, token: &str, repo: &str, task: &str) -> Result<(String, Option<String>), String> {
    let body = json!({ "prompt": prompt_for(task, "copilot"), "create_pull_request": true });
    let v = match send(github(client().post(format!("{api}/agents/repos/{repo}/tasks")), token).json(&body)).await {
        Some((200..=299, v)) => v,
        Some((401, _)) => return Err("GitHub didn't accept the saved sign-in. Connect GitHub Copilot again in Settings, Connected apps.".into()),
        Some((403, _)) => return Err(format!("GitHub didn't let Copilot take the job. Check that your Copilot plan includes the coding agent and that it is on for {repo}.")),
        Some((404, _)) => return Err(format!("GitHub couldn't find {repo} for Copilot, or the coding agent isn't available there.")),
        Some((422, _)) => return Err("GitHub didn't accept the job as written. Try saying it another way.".into()),
        Some(_) => return Err("GitHub didn't answer just now. Try again in a moment.".into()),
        None => return Err(OFFLINE.into()),
    };
    let id = find_id(&v).ok_or("GitHub took the job but didn't say how to follow it. Look for it in the repository's pull requests.")?;
    let url = find_pr_url(&v, repo).or_else(|| find_url_on(&v, &["github.com/"])).or_else(|| Some(format!("{GITHUB_WEB}{repo}/pulls")));
    Ok((id, url))
}

/// A Cursor cloud agent takes the job, with the person's own Cursor key
/// and nothing else: (its id, its page). `api` is Cursor's API.
async fn cursor_start(api: &str, key: &str, repo: &str, task: &str) -> Result<(String, Option<String>), String> {
    let body = json!({ "prompt": { "text": prompt_for(task, "cursor") }, "repos": [{ "url": format!("{GITHUB_WEB}{repo}") }], "autoCreatePR": true });
    let v = match send(cursor(client().post(format!("{api}/v1/agents")), key).json(&body)).await {
        Some((200..=299, v)) => v,
        Some((401 | 403, _)) => return Err("Cursor didn't accept the saved key. Paste it again in Settings, Connected apps.".into()),
        Some((404, _)) => return Err(format!("Cursor couldn't find {repo}. Check that Cursor's GitHub app can see it.")),
        Some((402, _)) => return Err("Cursor said your plan doesn't include cloud agents.".into()),
        Some((429, _)) => return Err("Cursor is busy with other jobs of yours. Try again in a little while.".into()),
        Some(_) => return Err("Cursor didn't answer just now. Try again in a moment.".into()),
        None => return Err(OFFLINE.into()),
    };
    let id = find_id(&v).ok_or("Cursor took the job but didn't say how to follow it. Look for it in Cursor's agents.")?;
    Ok((id, find_url_on(&v, &["cursor.com/"])))
}

fn run_copilot(agent_id: &str, job_id: &str, repo: &str, task: &str) {
    let Some(token) = github_token_now() else { return fail(agent_id, job_id, "Connect GitHub Copilot first (Settings, Connected apps).") };
    let (id, url) = match crate::rt::block_on(copilot_start(GITHUB_API, &token, repo, task)) {
        Ok(started) => started,
        Err(why) => return fail(agent_id, job_id, &why),
    };
    let job = CloudJob { agent_id: agent_id.into(), job_id: job_id.into(), service: "copilot".into(), repo: repo.into(), task: task.chars().take(400).collect(), remote_id: id, url: url.clone(), started_ms: now_ms(), followed_ms: 0 };
    crate::coding::post(agent_id, job_id, vec![started_event("copilot", repo, url.as_deref(), json!({}))]);
    follow(job);
}

fn run_cursor(agent_id: &str, job_id: &str, repo: &str, task: &str) {
    let Some(key) = crate::keychain::get_item(CURSOR_KEY_ACCOUNT) else { return fail(agent_id, job_id, "Connect Cursor first (Settings, Connected apps).") };
    let (id, url) = match crate::rt::block_on(cursor_start(CURSOR_API, &key, repo, task)) {
        Ok(started) => started,
        Err(why) => return fail(agent_id, job_id, &why),
    };
    let job = CloudJob { agent_id: agent_id.into(), job_id: job_id.into(), service: "cursor".into(), repo: repo.into(), task: task.chars().take(400).collect(), remote_id: id, url: url.clone(), started_ms: now_ms(), followed_ms: 0 };
    crate::coding::post(agent_id, job_id, vec![started_event("cursor", repo, url.as_deref(), json!({}))]);
    follow(job);
}

/// One look at a job: where it stands, its pull request (or page) when
/// known, and for Codex the change itself once ready. None when the look
/// didn't get through (tried again at the next one).
fn look(job: &CloudJob) -> Option<(Phase, Option<String>, String)> {
    match job.service.as_str() {
        "copilot" => {
            let token = github_token_now()?;
            let (status, v) = crate::rt::block_on(send(github(client().get(format!("{GITHUB_API}/agents/repos/{}/tasks/{}", job.repo, job.remote_id)), &token)))?;
            if status == 401 {
                return Some((Phase::Failed("GitHub stopped accepting the saved sign-in. Connect GitHub Copilot again.".into()), None, String::new()));
            }
            if !(200..300).contains(&status) {
                return None;
            }
            let state = v.get("state").or_else(|| v.pointer("/task/state")).and_then(|s| s.as_str()).unwrap_or("");
            Some((copilot_phase(state), find_pr_url(&v, &job.repo), String::new()))
        }
        "cursor" => {
            let key = crate::keychain::get_item(CURSOR_KEY_ACCOUNT)?;
            let (status, v) = crate::rt::block_on(send(cursor(client().get(format!("{CURSOR_API}/v1/agents/{}", job.remote_id)), &key)))?;
            if status == 401 || status == 403 {
                return Some((Phase::Failed("Cursor stopped accepting the saved key. Paste it again.".into()), None, String::new()));
            }
            if !(200..300).contains(&status) {
                return None;
            }
            let st = v.get("status").or_else(|| v.pointer("/agent/status")).and_then(|s| s.as_str()).unwrap_or("");
            Some((cursor_phase(st), find_pr_url(&v, &job.repo).or_else(|| find_url_on(&v, &["cursor.com/"])), String::new()))
        }
        _ => {
            let bin = find("codex")?;
            let mut cmd = command(&bin);
            cmd.args(["cloud", "status", &job.remote_id]);
            let (_, out, err) = run_capped(cmd, Duration::from_secs(30))?;
            let phase = codex_phase(&format!("{out}\n{err}"))?;
            let diff = if phase == Phase::Done {
                let mut d = command(&bin);
                d.args(["cloud", "diff", &job.remote_id]);
                run_capped(d, Duration::from_secs(60)).filter(|(ok, _, _)| *ok).map(|(_, o, _)| o).unwrap_or_default()
            } else {
                String::new()
            };
            Some((phase, None, diff))
        }
    }
}

/// Follows a job until it ends, is stopped, or 45 minutes pass. The job is
/// kept on disk meanwhile so a restart follows it again (`resume`).
fn follow(job: CloudJob) {
    let _ = std::fs::create_dir_all(jobs_dir());
    let _ = std::fs::write(job_path(&job.job_id), serde_json::to_string(&job).unwrap_or_default());
    let (agent_id, job_id) = (job.agent_id.as_str(), job.job_id.as_str());
    let name = name_of(&job.service);
    let since = |ms: i64| Duration::from_millis((now_ms() - ms).max(0) as u64);
    let mut last_said = String::new();
    let mut url = job.url.clone();
    // A relaunch looks at once: the job may have finished meanwhile.
    let mut next = Instant::now() + if job.followed_ms > 0 { Duration::ZERO } else { Duration::from_secs(10) };
    // `Instant` doesn't advance while the Mac sleeps, so this counts only
    // time actually followed.
    let run = Instant::now();
    let mut kept = job.clone();
    let mut last_chance = false;
    let end = loop {
        if stopped(job_id) {
            break done_event(false, &format!("Jelly stopped following the job. {name} may still finish it{}.", url.as_deref().map(|u| format!(": see {u}")).unwrap_or_default()), url.as_deref(), "", since(job.started_ms).as_secs(), false);
        }
        if last_chance {
            break done_event(true, &format!("{name} is still at work after 45 minutes, so Jelly stopped following it. The pull request will be there when it finishes{}.", url.as_deref().map(|u| format!(": {u}")).unwrap_or_default()), url.as_deref(), "", since(job.started_ms).as_secs(), false);
        }
        // Its time is up: one last look before giving up, so a job that
        // finished is reported as finished.
        let out_of_time = followed_enough(job.followed_ms, run.elapsed());
        if !out_of_time && Instant::now() < next {
            std::thread::sleep(Duration::from_secs(2));
            continue;
        }
        last_chance = out_of_time;
        next = Instant::now() + POLL_EVERY;
        kept.followed_ms = job.followed_ms + run.elapsed().as_millis() as u64;
        kept.url = url.clone();
        let _ = std::fs::write(job_path(job_id), serde_json::to_string(&kept).unwrap_or_default());
        let Some((phase, found, diff)) = look(&job) else { continue };
        if found.is_some() {
            url = found;
        }
        match phase {
            // Stopped with its pull request open: the pull request is the answer.
            Phase::Waiting(_) if url.as_deref().is_some_and(is_pr_url) => {
                break done_event(true, &format!("{name} opened a pull request in {}: {}. Review it on GitHub and merge it yourself, or close it.", job.repo, url.as_deref().unwrap_or("")), url.as_deref(), "", since(job.started_ms).as_secs(), true);
            }
            Phase::Running(text) | Phase::Waiting(text) => {
                if text != last_said {
                    say(agent_id, job_id, &text);
                    last_said = text;
                }
            }
            Phase::Done => {
                let text = match (job.service.as_str(), url.as_deref()) {
                    ("codex-cloud", u) => format!("Codex finished. Look over the change{} and open the pull request from there when it looks right.", u.map(|u| format!(" at {u}")).unwrap_or_default()),
                    (_, Some(u)) if is_pr_url(u) => format!("{name} opened a pull request in {}: {u}. Review it on GitHub and merge it yourself, or close it.", job.repo),
                    (_, u) => format!("{name} finished the job.{}", u.map(|u| format!(" See it at {u}.")).unwrap_or_default()),
                };
                break done_event(true, &text, url.as_deref(), &diff, since(job.started_ms).as_secs(), true);
            }
            Phase::Failed(why) => {
                let _ = std::fs::remove_file(job_path(job_id));
                println!("[cloud-coding] job {} ended: not ok", &job_id[..8.min(job_id.len())]);
                let why = match url.as_deref() {
                    Some(u) => format!("{why} See {u}."),
                    None => why,
                };
                return fail(agent_id, job_id, &why);
            }
        }
    };
    let _ = std::fs::remove_file(job_path(job_id));
    if let Some(s) = STOPPED.lock().unwrap().as_mut() {
        s.remove(job_id);
    }
    println!("[cloud-coding] job {} ended after {} s", &job_id[..8.min(job_id.len())], since(job.started_ms).as_secs());
    let said = end.get("text").and_then(|t| t.as_str()).unwrap_or("").to_string();
    let outcome = if end.get("url").and_then(|u| u.as_str()).is_some_and(is_pr_url) { "pull request opened for the person's review" } else { "finished in the cloud" };
    remember_end(&job.repo, job_id, &job.task, &said, outcome);
    crate::coding::post(agent_id, job_id, vec![end]);
}

/// Follows again the cloud jobs that were being followed when the app
/// closed (each in its own thread). Called once at launch.
pub fn resume() {
    let Ok(entries) = std::fs::read_dir(jobs_dir()) else { return };
    for e in entries.flatten() {
        let Some(job) = std::fs::read_to_string(e.path()).ok().and_then(|t| serde_json::from_str::<CloudJob>(&t).ok()) else {
            let _ = std::fs::remove_file(e.path());
            continue;
        };
        std::thread::spawn(move || follow(job));
    }
}

#[cfg(test)]
mod tests {
    /// Only time actually followed counts toward the 45 minutes, across a
    /// relaunch; a job file from before this reads as followed for none.
    #[test]
    fn following_counts_time_followed_not_time_asleep() {
        use std::time::Duration;
        assert!(!super::followed_enough(0, Duration::from_secs(44 * 60)));
        assert!(super::followed_enough(0, Duration::from_secs(46 * 60)));
        assert!(super::followed_enough(40 * 60_000, Duration::from_secs(6 * 60)));
        assert!(!super::followed_enough(40 * 60_000, Duration::from_secs(4 * 60)));
        let old = r#"{"agent_id":"a","job_id":"j","service":"cursor","repo":"o/r","task":"t","remote_id":"x","url":null,"started_ms":1}"#;
        let job: super::CloudJob = serde_json::from_str(old).unwrap();
        assert_eq!(job.followed_ms, 0);
    }

    use super::*;

    fn all_text(o: &CloudOption) -> String {
        format!("{} {} {} {} {}", o.name, o.needs, o.how, o.setup.clone().unwrap_or_default(), o.account.clone().unwrap_or_default())
    }

    #[test]
    fn the_four_services_are_offered_in_plain_words() {
        let none = build_options(&Facts::default());
        assert_eq!(none.iter().map(|o| o.id).collect::<Vec<_>>(), SERVICES.to_vec());
        assert!(none.iter().all(|o| !o.connected && o.setup.is_some()), "nothing set up: each says what to do");
        assert_eq!(none[0].needs, "Claude Pro or Max, and your repository connected to Claude on GitHub.");
        assert_eq!(none[2].needs, "A paid Copilot plan. You sign in with GitHub.");
        let all = Facts {
            claude_installed: true,
            claude_signed_in: Some(true),
            claude_plan: Some("Claude Max".into()),
            codex_installed: true,
            codex_signed_in: Some(true),
            codex_chatgpt: true,
            codex_env: Some("env_1".into()),
            github_token: true,
            github_login: Some("example-user".into()),
            github_repos: vec!["example-user/JellySync".into()],
            cursor_key: true,
            local_repos: vec!["example-user/JellySync".into()],
            ..Default::default()
        };
        let on = build_options(&all);
        assert!(on.iter().all(|o| o.connected));
        assert_eq!(on[2].account.as_deref(), Some("example-user"));
        assert_eq!(on[3].repos, vec!["example-user/JellySync".to_string()], "Cursor falls back to the GitHub list");
        assert!(on[0].setup.as_deref().unwrap().contains("Claude GitHub app"));
        assert_eq!(on[1].setup, None);
        for o in none.iter().chain(on.iter()) {
            let t = all_text(o);
            assert!(!t.contains('\u{2014}') && !t.contains('\u{2013}'), "no dashes in {}: {t}", o.id);
        }
        // The shape the screen reads (CodingStatus.cloud[]).
        let v = serde_json::to_value(&on[2]).unwrap();
        for k in ["id", "name", "needs", "how", "connected", "account", "repos", "setup"] {
            assert!(v.get(k).is_some(), "missing {k}");
        }
    }

    #[test]
    fn an_api_key_sign_in_is_not_a_claude_plan() {
        let f = Facts { claude_installed: true, claude_signed_in: Some(true), claude_plan: Some("API key".into()), ..Default::default() };
        let o = &build_options(&f)[0];
        assert!(!o.connected);
        assert!(o.setup.as_deref().unwrap().contains("instead of an API key"));
        let codex = Facts { codex_installed: true, codex_signed_in: Some(true), codex_chatgpt: true, ..Default::default() };
        assert!(build_options(&codex)[1].setup.as_deref().unwrap().contains("environment"));
    }

    #[test]
    fn prompts_never_ask_for_a_merge() {
        for s in SERVICES {
            let p = prompt_for("Fix the notch", s);
            assert!(p.starts_with("Fix the notch") && p.contains("Do not merge"), "{s}");
            assert!(!p.contains('\u{2014}'));
        }
        assert!(prompt_for("x", "copilot").contains("open a pull request"));
        assert!(!prompt_for("x", "codex-cloud").contains("open a pull request for"));
    }

    /// A cloud job gets the same context as a job on the Mac, inside its task.
    #[test]
    fn a_cloud_prompt_carries_the_context_it_was_handed() {
        let task = "Fix the notch\n\nCONTEXT FROM SMART JELLY: they said keep the sky blue";
        for s in SERVICES {
            assert!(prompt_for(task, s).contains("keep the sky blue"), "{s}");
        }
    }

    #[test]
    fn a_pull_request_is_found_in_each_services_answer() {
        let copilot = json!({ "id": "t_1", "state": "completed", "artifacts": [{ "type": "pull_request", "data": { "html_url": "https://github.com/example-user/JellySync/pull/42" } }] });
        assert_eq!(find_pr_url(&copilot, "example-user/JellySync").as_deref(), Some("https://github.com/example-user/JellySync/pull/42"));
        let only_number = json!({ "id": 7, "state": "completed", "pull_request": { "number": 12 } });
        assert_eq!(find_pr_url(&only_number, "o/r").as_deref(), Some("https://github.com/o/r/pull/12"));
        assert_eq!(find_id(&only_number).as_deref(), Some("7"));
        let cursor = json!({ "agent": { "id": "bc_abc", "status": "FINISHED", "target": { "url": "https://cursor.com/agents?id=bc_abc", "prUrl": "https://github.com/o/r/pull/3" } } });
        assert_eq!(find_pr_url(&cursor, "o/r").as_deref(), Some("https://github.com/o/r/pull/3"));
        assert_eq!(find_url_on(&cursor, &["cursor.com/"]).as_deref(), Some("https://cursor.com/agents?id=bc_abc"));
        assert_eq!(find_id(&cursor).as_deref(), Some("bc_abc"));
        assert_eq!(find_pr_url(&json!({ "html_url": "https://github.com/o/r/issues/3" }), "o/r"), None, "an issue is not a pull request");
        let codex = "Started task: \x1b[1mhttps://chatgpt.com/codex/tasks/task_e_68ab12cd\x1b[0m\n";
        assert_eq!(codex_task(codex), (Some("https://chatgpt.com/codex/tasks/task_e_68ab12cd".into()), Some("task_e_68ab12cd".into())));
        assert_eq!(codex_task("Created task_e_99zz (no link)").1.as_deref(), Some("task_e_99zz"));
    }

    #[test]
    fn claude_cloud_prints_its_session() {
        let out = "Created cloud session: Fix the notch\nView: https://claude.ai/code/session_01ABCdef?m=0\nResume with: claude --teleport session_01ABCdef\n";
        assert_eq!(claude_session(out), (Some("https://claude.ai/code/session_01ABCdef?m=0".into()), Some("session_01ABCdef".into())));
        assert_eq!(claude_session("Error: Unable to create cloud session\n"), (None, None));
    }

    #[test]
    fn each_status_means_what_it_says() {
        assert_eq!(copilot_phase("completed"), Phase::Done);
        assert!(matches!(copilot_phase("queued"), Phase::Running(_)));
        assert!(matches!(copilot_phase("in_progress"), Phase::Running(_)));
        assert!(matches!(copilot_phase("waiting_for_user"), Phase::Waiting(_)));
        assert!(matches!(copilot_phase("timed_out"), Phase::Failed(_)));
        assert!(matches!(copilot_phase("cancelled"), Phase::Failed(_)));
        assert_eq!(cursor_phase("FINISHED"), Phase::Done);
        assert!(matches!(cursor_phase("CREATING"), Phase::Running(_)));
        assert!(matches!(cursor_phase("EXPIRED"), Phase::Failed(_)));
        assert!(matches!(cursor_phase("ERROR"), Phase::Failed(_)));
        assert_eq!(codex_phase("[READY] Fix the notch"), Some(Phase::Done));
        assert_eq!(codex_phase("[APPLIED] Fix the notch"), Some(Phase::Done));
        assert!(matches!(codex_phase("\x1b[33m[PENDING]\x1b[0m Fix the notch"), Some(Phase::Running(_))));
        assert!(matches!(codex_phase("[ERROR] Fix"), Some(Phase::Failed(_))));
        assert_eq!(codex_phase("no status here"), None);
    }

    #[test]
    fn repositories_are_read_from_each_list() {
        let gh = json!([{ "full_name": "example-user/JellySync", "pushed_at": "2026-11-27T08:00:00Z" }, { "full_name": "SmartJellyAi/other" }, { "name": "no-owner" }]);
        let list = repos_from_github(&gh);
        assert_eq!(list.iter().map(|g| g.name.as_str()).collect::<Vec<_>>(), vec!["example-user/JellySync", "SmartJellyAi/other"]);
        assert_eq!(list[0].pushed_at.as_deref(), Some("2026-11-27T08:00:00Z"), "when it was pushed is kept for Coding");
        assert_eq!(list[1].pushed_at, None);
        let cur = json!({ "repositories": [{ "owner": "o", "name": "r", "repository": "https://github.com/o/r" }, { "repository": "https://github.com/a/b.git" }, { "repository": "https://gitlab.com/x/y" }] });
        assert_eq!(repos_from_cursor(&cur), vec!["o/r".to_string(), "a/b".to_string()]);
        assert!(valid_repo("example-user/JellySync") && valid_repo("a.b/c-d_e"));
        assert!(!valid_repo("a/b/c") && !valid_repo("a") && !valid_repo("../x") && !valid_repo("a b/c") && !valid_repo("o/.."));
    }

    /// A stand-in for a service's API on this computer: answers one request
    /// with `status` and `body`, and hands back the request as it came.
    fn stand_in(status: u16, body: &'static str) -> (String, std::thread::JoinHandle<String>) {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let seen = std::thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            let mut got: Vec<u8> = Vec::new();
            let mut buf = [0u8; 4096];
            loop {
                let n = s.read(&mut buf).unwrap_or(0);
                got.extend_from_slice(&buf[..n]);
                let text = String::from_utf8_lossy(&got).to_string();
                if let Some(end) = text.find("\r\n\r\n") {
                    let len = text.lines().find_map(|l| l.to_lowercase().strip_prefix("content-length:").map(|v| v.trim().parse::<usize>().unwrap_or(0))).unwrap_or(0);
                    if got.len() >= end + 4 + len {
                        break;
                    }
                }
                if n == 0 {
                    break;
                }
            }
            let _ = write!(s, "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
            String::from_utf8_lossy(&got).to_string()
        });
        (base, seen)
    }

    /// Copilot and Cursor take a job with the person's own sign-in, sent to
    /// that service only: nothing goes through Smart Jelly's own server, so
    /// they work with no account.
    #[test]
    fn copilot_and_cursor_start_with_only_the_persons_own_sign_in() {
        let (base, seen) = stand_in(201, r#"{"id":"t_1","state":"queued","artifacts":[{"type":"pull_request","data":{"html_url":"https://github.com/o/r/pull/5"}}]}"#);
        let got = crate::rt::block_on(copilot_start(&base, "ghu_person", "o/r", "Fix the notch"));
        assert_eq!(got, Ok(("t_1".to_string(), Some("https://github.com/o/r/pull/5".to_string()))));
        let req = seen.join().unwrap();
        assert!(req.starts_with("POST /agents/repos/o/r/tasks "), "{req}");
        assert!(req.to_lowercase().contains("authorization: bearer ghu_person"), "{req}");
        assert!(req.contains("create_pull_request") && req.contains("Fix the notch") && req.contains("Do not merge"), "{req}");
        let (base, _seen) = stand_in(401, "{}");
        assert!(crate::rt::block_on(copilot_start(&base, "old", "o/r", "x")).unwrap_err().contains("Connect GitHub Copilot again"));
        let (base, seen) = stand_in(200, r#"{"id":"bc_1","status":"CREATING","target":{"url":"https://cursor.com/agents?id=bc_1"}}"#);
        let got = crate::rt::block_on(cursor_start(&base, "key_person", "o/r", "Fix the notch"));
        assert_eq!(got, Ok(("bc_1".to_string(), Some("https://cursor.com/agents?id=bc_1".to_string()))));
        let req = seen.join().unwrap();
        assert!(req.starts_with("POST /v1/agents ") && req.to_lowercase().contains("authorization: bearer key_person"), "{req}");
        assert!(req.contains("autoCreatePR") && req.contains("https://github.com/o/r"), "{req}");
        let (base, _seen) = stand_in(402, "{}");
        assert!(crate::rt::block_on(cursor_start(&base, "k", "o/r", "x")).unwrap_err().contains("doesn't include cloud agents"));
        // Nothing reachable: said plainly, no address or code.
        let err = crate::rt::block_on(copilot_start("http://127.0.0.1:9", "t", "o/r", "x")).unwrap_err();
        assert_eq!(err, OFFLINE);
    }

    #[test]
    fn a_diff_says_which_files_changed() {
        let diff = "diff --git a/src/a.rs b/src/a.rs\n--- a/src/a.rs\n+++ b/src/a.rs\n@@ -1,2 +1,2 @@\n-old\n+new\n+more\ndiff --git a/README.md b/README.md\n+++ b/README.md\n+x\n";
        let f = diff_files(diff);
        assert_eq!(f.len(), 2);
        assert_eq!(f[0], json!({ "path": "src/a.rs", "plus": 2, "minus": 1 }));
        assert_eq!(f[1]["path"], "README.md");
    }

    #[test]
    fn addresses_are_read_out_of_text() {
        assert_eq!(urls_in("see (https://x.com/a), then https://y.org/b."), vec!["https://x.com/a".to_string(), "https://y.org/b".to_string()]);
        assert!(is_pr_url("https://github.com/o/r/pull/9#discussion"));
        assert!(!is_pr_url("https://github.com/o/r/pulls"));
        assert_eq!(form(&[("a", "b c"), ("grant_type", "urn:x:y")]), "a=b%20c&grant_type=urn%3Ax%3Ay");
    }
}
