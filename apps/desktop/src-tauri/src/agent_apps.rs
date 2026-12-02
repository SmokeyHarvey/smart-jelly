//! Settings › Agents, AI & apps, and "Who does it" on a task.
//!
//! The agents, AI apps, IDEs and apps that work with Smart Jelly, each as it
//! stands on this computer: ready, found, not here, or one that connects
//! through its maker's cloud. Connecting one adds Smart Jelly to that app's
//! own settings, named with `--as` so what it hands back shows under its own
//! name. What each may do (see tasks, search memory, hand work back) is kept
//! here and enforced where its requests are answered (`mcp_socket.rs`).
//!
//! Nothing here is a fixed list of what is installed: each row is read
//! from this computer. Any other agent connects through Jelly's cloud
//! link: its Set up gives the link and the steps, and what it may do is
//! kept with the person's account on the Worker (cloud_link.ts there), so
//! Manage and Disconnect go there.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Manager, State};

use crate::storage::Storage;

const PERMS_KEY: &str = "agent_app_perms";
const ASSIGN_KEY: &str = "task_assignees";
const SERVER: &str = crate::mcp_clients::SERVER;

#[derive(Clone, Copy, PartialEq)]
enum How {
    /// Smart Jelly goes into the app's own settings on this computer.
    Local,
    /// Edits' automation server, driven by the person's own agents.
    Edits,
}

struct Def {
    id: &'static str,
    name: &'static str,
    /// "agents" | "ai" | "ide" | "apps".
    group: &'static str,
    how: How,
}

const CATALOG: &[Def] = &[
    Def { id: "claude", name: "Claude", group: "ai", how: How::Local },
    Def { id: "chatgpt", name: "ChatGPT", group: "ai", how: How::Local },
    Def { id: "claude_code", name: "Claude Code", group: "ide", how: How::Local },
    Def { id: "cursor", name: "Cursor", group: "ide", how: How::Local },
    Def { id: "vscode", name: "Visual Studio Code", group: "ide", how: How::Local },
    Def { id: "codex", name: "Codex", group: "ide", how: How::Local },
    Def { id: "edits", name: "Edits", group: "apps", how: How::Edits },
];

fn def(id: &str) -> Option<&'static Def> {
    CATALOG.iter().find(|d| d.id == id)
}

/// The computer, as people say it.
fn here() -> &'static str {
    crate::os_words::here()
}

fn home() -> PathBuf {
    dirs::home_dir().unwrap_or_else(|| PathBuf::from("/"))
}

// ---- where each app keeps its settings, and whether it is installed ----------------------------------

/// ChatGPT on the desktop and Codex read their tools from Codex's settings
/// (the ChatGPT app keeps its own desktop settings in the same file).
fn codex_config() -> PathBuf {
    std::env::var_os("CODEX_HOME").map(PathBuf::from).unwrap_or_else(|| home().join(".codex")).join("config.toml")
}

#[cfg(not(windows))]
fn vscode_config() -> PathBuf {
    home().join("Library/Application Support/Code/User/mcp.json")
}

#[cfg(windows)]
fn vscode_config() -> PathBuf {
    dirs::config_dir().unwrap_or_else(home).join("Code").join("User").join("mcp.json")
}

#[cfg(not(windows))]
fn app_installed(id: &str) -> bool {
    let bundle = match id {
        "chatgpt" => "ChatGPT",
        "vscode" => "Visual Studio Code",
        "codex" => "Codex",
        "edits" => "Edits",
        _ => return false,
    };
    [PathBuf::from("/Applications"), home().join("Applications")].iter().any(|d| d.join(format!("{bundle}.app")).exists())
}

#[cfg(windows)]
fn app_installed(id: &str) -> bool {
    let local = dirs::data_local_dir().unwrap_or_else(home);
    let programs = local.join("Programs");
    let found = |paths: Vec<PathBuf>| paths.iter().any(|p| p.exists());
    // A Store app lives where only Windows can list it; its data folder is there.
    let packaged = |prefix: &str| std::fs::read_dir(local.join("Packages")).map(|d| d.flatten().any(|e| e.file_name().to_string_lossy().starts_with(prefix))).unwrap_or(false);
    match id {
        "chatgpt" => packaged("OpenAI.ChatGPT") || found(vec![programs.join("ChatGPT").join("ChatGPT.exe")]),
        "vscode" => found(vec![programs.join("Microsoft VS Code").join("Code.exe"), PathBuf::from(r"C:\Program Files\Microsoft VS Code\Code.exe")]),
        "codex" => false,
        "edits" => false,
        _ => false,
    }
}

// ---- reading and writing another app's settings ------------------------------------------------------

fn read_json(path: &Path) -> Result<serde_json::Value, String> {
    match std::fs::read_to_string(path) {
        Ok(text) if text.trim().is_empty() => Ok(serde_json::json!({})),
        Ok(text) => serde_json::from_str(&text).map_err(|_| "That app's settings file could not be read, so Smart Jelly left it alone.".to_string()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(serde_json::json!({})),
        Err(_) => Err("That app's settings file could not be read.".into()),
    }
}

/// Written through a temporary file and a rename, so the app never reads
/// half of it, keeping the file's own permissions (some apps keep it
/// private to the person). One backup of the file as it was before Smart Jelly ever
/// changed it.
fn write_text(path: &Path, text: &str) -> Result<(), String> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|_| "Smart Jelly could not make that app's settings folder.".to_string())?;
    }
    let backup = PathBuf::from(format!("{}.before-smart-jelly", path.display()));
    if path.exists() && !backup.exists() {
        let _ = std::fs::copy(path, &backup);
    }
    let perms = std::fs::metadata(path).ok().map(|m| m.permissions());
    let tmp = PathBuf::from(format!("{}.smartjelly-tmp", path.display()));
    std::fs::write(&tmp, text).map_err(|_| "Smart Jelly could not save that app's settings.".to_string())?;
    if let Some(p) = perms {
        let _ = std::fs::set_permissions(&tmp, p);
    }
    std::fs::rename(&tmp, path).map_err(|_| "Smart Jelly could not save that app's settings.".to_string())
}

/// Smart Jelly's entry under `key` ("mcpServers", or "servers" for VS Code).
fn json_entry(path: &Path, key: &str) -> Option<serde_json::Value> {
    read_json(path).ok()?.get(key)?.get(SERVER).cloned()
}

fn json_put(path: &Path, key: &str, entry: serde_json::Value) -> Result<(), String> {
    let mut v = read_json(path)?;
    let Some(obj) = v.as_object_mut() else { return Err("That app's settings file is not the shape Smart Jelly expects, so it was left alone.".into()) };
    let servers = obj.entry(key).or_insert_with(|| serde_json::json!({}));
    if !servers.is_object() {
        *servers = serde_json::json!({});
    }
    servers.as_object_mut().unwrap().insert(SERVER.to_string(), entry);
    write_text(path, &(serde_json::to_string_pretty(&v).map_err(|e| e.to_string())? + "\n"))
}

fn json_remove(path: &Path, key: &str) -> Result<(), String> {
    if !path.exists() {
        return Ok(());
    }
    let mut v = read_json(path)?;
    if v.get_mut(key).and_then(|s| s.as_object_mut()).and_then(|s| s.remove(SERVER)).is_some() {
        write_text(path, &(serde_json::to_string_pretty(&v).map_err(|e| e.to_string())? + "\n"))?;
    }
    Ok(())
}

/// A TOML header line that opens Smart Jelly's table or one under it.
fn toml_ours(line: &str) -> bool {
    let t = line.trim();
    [format!("[mcp_servers.{SERVER}"), format!("[mcp_servers.\"{SERVER}\"")].iter().any(|h| t.starts_with(h.as_str()) && (t[h.len()..].starts_with(']') || t[h.len()..].starts_with('.')))
}

fn toml_has(text: &str) -> bool {
    text.lines().any(toml_ours)
}

/// The file without Smart Jelly's table: every other line kept as it was.
fn toml_without(text: &str) -> String {
    let mut out = Vec::new();
    let mut inside = false;
    for line in text.lines() {
        let t = line.trim_start();
        if t.starts_with('[') {
            inside = toml_ours(line);
        }
        if !inside {
            out.push(line);
        }
    }
    let mut s = out.join("\n");
    while s.ends_with("\n\n") {
        s.pop();
    }
    s
}

fn toml_str(s: &str) -> String {
    format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""))
}

fn toml_with(text: &str, relay: &str, name: &str) -> String {
    let mut s = toml_without(text).trim_end().to_string();
    if !s.is_empty() {
        s.push_str("\n\n");
    }
    s.push_str(&format!("[mcp_servers.{SERVER}]\ncommand = {}\nargs = [\"--as\", {}]\n", toml_str(relay), toml_str(name)));
    s
}

#[cfg(test)]
thread_local! {
    /// A test stands in for the other apps' settings files, on its own thread.
    static TEST_IN_SETTINGS: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

/// Every app's settings say this, for a test on this thread.
#[cfg(test)]
pub(crate) fn test_in_settings(says: Option<bool>) {
    TEST_IN_SETTINGS.with(|t| t.set(says));
}

/// Whether Smart Jelly is in that app's settings now. That file belongs to
/// the whole computer, so by itself it is never the person's yes here
/// (`connected_here`).
fn in_settings(id: &str, clients: &[crate::mcp_clients::Client]) -> bool {
    #[cfg(test)]
    if let Some(says) = TEST_IN_SETTINGS.with(|t| t.get()) {
        return says;
    }
    match id {
        "claude" | "cursor" | "claude_code" => clients.iter().any(|c| c.id == id && c.connected),
        "vscode" => json_entry(&vscode_config(), "servers").is_some(),
        "chatgpt" | "codex" => std::fs::read_to_string(codex_config()).is_ok_and(|t| toml_has(&t)),
        _ => false,
    }
}

fn connect_file(id: &str, relay: &str) -> Result<(), String> {
    let name = def(id).map(|d| d.name).unwrap_or("Another app");
    match id {
        "vscode" => json_put(&vscode_config(), "servers", serde_json::json!({ "type": "stdio", "command": relay, "args": ["--as", name] })),
        "chatgpt" | "codex" => {
            let path = codex_config();
            let text = match std::fs::read_to_string(&path) {
                Ok(t) => t,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
                Err(_) => return Err("That app's settings file could not be read.".into()),
            };
            write_text(&path, &toml_with(&text, relay, name))
        }
        _ => Err("Smart Jelly can't connect to that one from here.".into()),
    }
}

fn disconnect_file(id: &str) -> Result<(), String> {
    match id {
        "vscode" => json_remove(&vscode_config(), "servers"),
        "chatgpt" | "codex" => {
            let path = codex_config();
            match std::fs::read_to_string(&path) {
                Ok(t) if toml_has(&t) => write_text(&path, &(toml_without(&t) + "\n")),
                _ => Ok(()),
            }
        }
        _ => Ok(()),
    }
}

// ---- the list ----------------------------------------------------------------------------------------

#[derive(Serialize, Clone, Debug)]
pub struct AgentApp {
    pub id: String,
    pub name: String,
    /// "agents" | "ai" | "ide" | "apps", or "account" for any other agent
    /// that connected through the plain cloud link.
    pub group: &'static str,
    /// "ready" | "added" | "found" | "missing" | "cloud".
    pub state: &'static str,
    /// The line under the name, in the person's words.
    pub status: String,
    /// "manage" | "connect" | "setup".
    pub action: &'static str,
    /// Installed on this computer (a cloud agent with a desktop app counts).
    pub installed: bool,
    /// Has a window that can be reopened so it reads its settings.
    pub can_reopen: bool,
    /// "this Mac" or "this PC".
    pub here: &'static str,
    /// A cloud agent's link to paste, and its maker's steps (none when it
    /// cannot add one; `status` then says so).
    pub link: Option<String>,
    pub steps: Vec<String>,
}

fn setting_ms(storage: &Storage, key: &str) -> Option<i64> {
    storage.get_string_setting(key, "").parse::<i64>().ok().filter(|v| *v > 0)
}

/// ChatGPT and Codex share one entry in one file, so either one talking to
/// Smart Jelly counts for both.
fn seen_and_added(storage: &Storage, id: &str) -> (Option<i64>, Option<i64>) {
    let ids: &[&str] = if id == "chatgpt" || id == "codex" { &["chatgpt", "codex"] } else { std::slice::from_ref(&id) };
    let max = |kind: &str| ids.iter().filter_map(|i| setting_ms(storage, &format!("mcp_{kind}_{i}"))).max();
    (max("added"), max("seen"))
}

pub fn list(storage: &Storage) -> Vec<AgentApp> {
    let clients = crate::mcp_clients::list(storage);
    let on = here();
    let cloud_on = crate::features::enabled(storage, "cloud_link");
    let grants = if cloud_on { cloud_grants(storage) } else { Vec::new() };
    let base = crate::backend::proxy_base_public();
    let mut rows: Vec<AgentApp> = CATALOG
        .iter()
        .map(|d| {
            let installed = match d.id {
                "claude" | "cursor" | "claude_code" => clients.iter().any(|c| c.id == d.id && c.installed),
                "codex" => app_installed("codex") || crate::coding::has_tool("codex"),
                other => app_installed(other),
            };
            let (state, status) = match d.how {
                How::Edits => match (crate::edits::connected(), installed) {
                    (true, _) => ("ready", format!("Ready · On {on}")),
                    (false, true) => ("found", format!("Found on {on} · Your agents cut videos in it")),
                    (false, false) => ("missing", format!("Not set up · Not on {on}")),
                },
                How::Local => {
                    // An entry another copy of Smart Jelly wrote is not a
                    // connection made here: the row offers Connect.
                    if connected_here(storage, d.id) && in_settings(d.id, &clients) {
                        let (added, seen) = seen_and_added(storage, d.id);
                        match crate::mcp_clients::state_of(true, added, seen) {
                            "connected" => ("ready", format!("Ready · On {on}")),
                            _ => ("added", format!("Added · Waiting for {} to open it", d.name)),
                        }
                    } else if installed {
                        ("found", format!("Found on {on}"))
                    } else {
                        ("missing", format!("Not set up · Not on {on}"))
                    }
                }
            };
            let action = match state {
                "ready" | "added" => "manage",
                "found" => "connect",
                _ => "setup",
            };
            let can_reopen = state == "added" && clients.iter().any(|c| c.id == d.id && c.can_reopen);
            AgentApp { id: d.id.into(), name: d.name.into(), group: d.group, state, status, action, installed, can_reopen, here: on, link: None, steps: Vec::new() }
        })
        .collect();
    // Any other agent that connected through the plain link, by the name it
    // gave ("Connected through your account"), after the
    // row that gives that link.
    if cloud_on {
        rows.push(AgentApp {
            id: "other_agent".into(),
            name: "Another agent".into(),
            group: "account",
            state: "cloud",
            status: "Any agent that can add a connector by its link".into(),
            action: "setup",
            installed: false,
            can_reopen: false,
            here: on,
            link: Some(format!("{base}/mcp")),
            steps: OTHER_STEPS.iter().map(|s| s.to_string()).collect(),
        });
    }
    for g in grants.iter().filter(|g| g.app.as_deref().map_or(true, |a| def(a).is_none())) {
        rows.push(AgentApp {
            id: format!("{CLOUD_ROW}{}", g.id),
            name: g.name.clone(),
            group: "account",
            state: "ready",
            status: "Ready · Through your account".into(),
            action: "manage",
            installed: false,
            can_reopen: false,
            here: on,
            link: None,
            steps: Vec::new(),
        });
    }
    rows
}

// ---- Jelly's cloud link ------------------------------------------------------------------------------

/// A row for an agent connected by the plain link: "cloud:<its grant>".
const CLOUD_ROW: &str = "cloud:";
/// The Worker's last list of agents let in through the person's account.
const CLOUD_KEY: &str = "cloud_link_grants";

/// One agent the person let in through their account (cloud_link_store.ts).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct CloudGrant {
    pub id: String,
    pub name: String,
    pub app: Option<String>,
    #[serde(default)]
    pub host: String,
    pub perms: Perms,
    #[serde(default)]
    pub created_at: i64,
    #[serde(default)]
    pub last_used: i64,
}

fn cloud_grants(storage: &Storage) -> Vec<CloudGrant> {
    serde_json::from_str(&storage.get_string_setting(CLOUD_KEY, "[]")).unwrap_or_default()
}

/// Grants disconnected on this Mac: refused here whatever the line says
/// later.
const CLOUD_REVOKED: &str = "cloud_link_revoked";

fn revoked(storage: &Storage) -> Vec<String> {
    serde_json::from_str(&storage.get_string_setting(CLOUD_REVOKED, "[]")).unwrap_or_default()
}

fn note_revoked(storage: &Storage, ids: &[String]) {
    let mut all = revoked(storage);
    for id in ids {
        if !all.contains(id) {
            all.push(id.clone());
        }
    }
    let start = all.len().saturating_sub(200);
    storage.set_string_setting(CLOUD_REVOKED, &serde_json::to_string(&all[start..]).unwrap_or_else(|_| "[]".into()));
}

/// The switches a cloud agent works under on this Mac. This Mac's own
/// record is the authority, not the switches the request came with: the
/// line can't widen what an agent may do here or bring back one
/// disconnected here. An agent this Mac has not yet read (it was let in a
/// moment ago) works under the switches the person chose on the consent
/// page, and the list is read again.
pub enum CloudSwitches {
    Known(Perms),
    New,
    Revoked,
}

pub fn cloud_switches(storage: &Storage, grant_id: &str) -> CloudSwitches {
    if revoked(storage).iter().any(|g| g == grant_id) {
        return CloudSwitches::Revoked;
    }
    match cloud_grants(storage).into_iter().find(|g| g.id == grant_id) {
        Some(g) => CloudSwitches::Known(g.perms),
        None => CloudSwitches::New,
    }
}

/// The line's list, kept with this Mac's own switches for the agents it
/// already knows, and none it disconnected.
fn merged(local: &[CloudGrant], from_line: Vec<CloudGrant>, gone: &[String]) -> Vec<CloudGrant> {
    from_line
        .into_iter()
        .filter(|g| !gone.contains(&g.id))
        .map(|mut g| {
            if let Some(mine) = local.iter().find(|l| l.id == g.id) {
                g.perms = mine.perms;
            }
            g
        })
        .collect()
}

const OTHER_STEPS: &[&str] = &[
    "In that agent, find where it adds a connector or a custom server.",
    "Paste the link there and name it Smart Jelly.",
    "Sign in with your Smart Jelly account and choose what it can do. It shows here under the name it gives.",
];

fn cloud_client() -> reqwest::Client {
    reqwest::Client::builder().timeout(std::time::Duration::from_secs(10)).build().unwrap_or_default()
}

/// The agents let in through the person's account, fresh from the Worker
/// and kept for the list. None when it could not be asked.
pub async fn refresh_cloud_grants(app: &AppHandle) -> Option<Vec<CloudGrant>> {
    let token = crate::backend::session_token()?;
    let res = cloud_client().get(format!("{}/v1/cloud-link/clients", crate::backend::proxy_base_public())).bearer_auth(token).send().await.ok()?;
    if !res.status().is_success() {
        return None;
    }
    #[derive(Deserialize)]
    struct Body {
        grants: Vec<CloudGrant>,
    }
    let from_line = res.json::<Body>().await.ok()?.grants;
    let a = app.clone();
    let (changed, grants) = tauri::async_runtime::spawn_blocking(move || {
        let storage = a.state::<Storage>();
        let local = cloud_grants(&storage);
        let keep = merged(&local, from_line, &revoked(&storage));
        let changed = local != keep;
        storage.set_string_setting(CLOUD_KEY, &serde_json::to_string(&keep).unwrap_or_default());
        (changed, keep)
    })
    .await
    .unwrap_or((false, Vec::new()));
    // The list on screen reads again (SettingsAgents listens for this).
    if changed {
        let _ = app.emit("mcp-client-seen", "cloud_link");
    }
    Some(grants)
}

/// The grant behind a row, by its id.
fn grant_for(grants: &[CloudGrant], id: &str) -> Option<CloudGrant> {
    let g = id.strip_prefix(CLOUD_ROW)?;
    grants.iter().find(|x| x.id == g).cloned()
}

fn is_cloud_row(id: &str) -> bool {
    id.starts_with(CLOUD_ROW)
}

async fn cloud_post(path: &str, body: serde_json::Value) -> Result<serde_json::Value, String> {
    let token = crate::backend::session_token().ok_or(crate::own_ai::or_account("Sign in to Smart Jelly first."))?;
    let res = cloud_client()
        .post(format!("{}/v1/cloud-link/{path}", crate::backend::proxy_base_public()))
        .bearer_auth(token)
        .json(&body)
        .send()
        .await
        .map_err(|e| {
            println!("[agent-apps] cloud link: {e}");
            "Smart Jelly couldn't reach your account. Check the internet and try again.".to_string()
        })?;
    if !res.status().is_success() {
        println!("[agent-apps] cloud link {path}: {}", res.status());
        return Err("That didn't work. Try again in a moment.".into());
    }
    res.json().await.map_err(|_| "That didn't work. Try again in a moment.".to_string())
}

#[tauri::command]
pub async fn agent_apps_list(app: AppHandle) -> Result<Vec<AgentApp>, String> {
    let a = app.clone();
    let cloud_on = tauri::async_runtime::spawn_blocking(move || crate::features::enabled(&a.state::<Storage>(), "cloud_link")).await.unwrap_or(false);
    if cloud_on {
        // The Mac takes the cloud link's requests over the line's socket,
        // which opens once its sealing key is with the Worker. The list
        // shows what was last heard and reads again when the account
        // answers: never waiting on the network.
        let k = app.clone();
        tauri::async_runtime::spawn(async move {
            if let Err(e) = crate::agents::ensure_key(&k).await {
                println!("[agent-apps] cloud link key: {e}");
            }
            let _ = refresh_cloud_grants(&k).await;
        });
    }
    tauri::async_runtime::spawn_blocking(move || {
        // Entries written before `--as` get their app's name.
        crate::mcp_clients::repair(&crate::commands::relay_path());
        list(&app.state::<Storage>())
    })
    .await
    .map_err(|e| e.to_string())
}

/// Connect: Smart Jelly goes into that app's own settings, named `--as` it.
#[tauri::command]
pub async fn agent_app_connect(app: AppHandle, id: String) -> Result<(), String> {
    if !crate::features::enabled(&app.state::<Storage>(), "mcp") {
        return Err("Connecting other apps is switched off for your account.".into());
    }
    if matches!(id.as_str(), "claude" | "cursor" | "claude_code") {
        return crate::commands::connect_mcp_client(app, id).await;
    }
    tauri::async_runtime::spawn_blocking(move || {
        if def(&id).map(|d| d.how) != Some(How::Local) {
            return Err("Smart Jelly can't connect to that one from here.".to_string());
        }
        let relay = crate::commands::relay_path();
        if !Path::new(&relay).exists() {
            return Err("This copy of Smart Jelly is missing a part other apps use. Install Smart Jelly again from smartjelly.ai.".into());
        }
        crate::commands::set_mcp_enabled(app.clone(), app.state::<Storage>(), true)?;
        connect_file(&id, &relay)?;
        note_connected(&app.state::<Storage>(), &id, crate::jobs::now_ms());
        println!("[agent-apps] added to {id}'s settings");
        Ok(())
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn agent_app_disconnect(app: AppHandle, id: String) -> Result<(), String> {
    if is_cloud_row(&id) {
        // Ends that agent's sign-in on the person's account at once.
        let body = match id.strip_prefix(CLOUD_ROW) {
            Some(g) => serde_json::json!({ "id": g }),
            None => serde_json::json!({ "app": id }),
        };
        cloud_post("revoke", body).await?;
        // Refused here from now on, whatever the line says later.
        let (a, row) = (app.clone(), id.clone());
        let _ = tauri::async_runtime::spawn_blocking(move || {
            let storage = a.state::<Storage>();
            let ids: Vec<String> = cloud_grants(&storage).into_iter().filter(|g| Some(g.id.as_str()) == row.strip_prefix(CLOUD_ROW) || g.app.as_deref() == Some(row.as_str())).map(|g| g.id).collect();
            note_revoked(&storage, &ids);
        })
        .await;
        let _ = refresh_cloud_grants(&app).await;
        println!("[agent-apps] disconnected {id} from the cloud link");
        return Ok(());
    }
    tauri::async_runtime::spawn_blocking(move || disconnect_local(&app.state::<Storage>(), &id)).await.map_err(|e| e.to_string())?
}

fn disconnect_local(storage: &Storage, id: &str) -> Result<(), String> {
    let id = id.to_string();
    // First, so nothing of that app's is read from here on even when its
    // own settings could not be changed.
    note_disconnected(storage, &id);
    match id.as_str() {
        "claude" | "cursor" | "claude_code" => crate::mcp_clients::disconnect(&id),
        other => disconnect_file(other),
    }?;
    println!("[agent-apps] disconnected {id}");
    Ok(())
}

/// Quits and opens the app again so it reads its settings (Claude, Cursor).
#[tauri::command]
pub async fn agent_app_reopen(id: String) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || crate::mcp_clients::reopen(&id)).await.map_err(|e| e.to_string())?
}

// ---- what each may do --------------------------------------------------------------------------------

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
pub struct Perms {
    pub tasks: bool,
    pub memory: bool,
    pub handback: bool,
}

impl Default for Perms {
    fn default() -> Self {
        Perms { tasks: true, memory: true, handback: true }
    }
}

fn all_perms(storage: &Storage) -> HashMap<String, Perms> {
    serde_json::from_str(&storage.get_string_setting(PERMS_KEY, "{}")).unwrap_or_default()
}

pub fn perms(storage: &Storage, id: &str) -> Perms {
    all_perms(storage).get(id).copied().unwrap_or_default()
}

/// When the person connected this app in this copy of Smart Jelly, from
/// this copy's own storage. The connect action writes it and Disconnect
/// here clears it. A new data folder has none, whatever the other app's
/// settings file says: that file is shared by every copy on the computer,
/// and an entry in it may be another copy's or a removed one's.
pub fn connected_at(storage: &Storage, id: &str) -> Option<i64> {
    crate::mcp_clients::added_at(storage, id)
}

/// Whether the person connected this app here. Anything Jelly reads of
/// another app's on its own initiative asks this first.
pub fn connected_here(storage: &Storage, id: &str) -> bool {
    connected_at(storage, id).is_some()
}

/// The connect action worked: the person's yes, given here.
pub fn note_connected(storage: &Storage, id: &str, now: i64) {
    crate::mcp_clients::note_added(storage, id, now);
}

pub fn note_disconnected(storage: &Storage, id: &str) {
    crate::mcp_clients::note_removed(storage, id);
}

/// Whether the person connected this app here and lets it read their
/// memory. For Claude Code and Codex that is also the yes to Jelly reading
/// what was decided in them (connecting the app counts
/// as the yes; no new screen). Their yes here is asked first, so a copy
/// they connected nothing in opens none of the other app's files.
pub fn shares_memory(storage: &Storage, id: &str) -> bool {
    connected_here(storage, id) && perms(storage, id).memory && in_settings_now(storage, id)
}

fn in_settings_now(storage: &Storage, id: &str) -> bool {
    #[cfg(test)]
    if let Some(says) = TEST_IN_SETTINGS.with(|t| t.get()) {
        return says;
    }
    in_settings(id, &crate::mcp_clients::list(storage))
}

/// Why a connected app's request is refused, when the person switched that
/// off for it in its Manage dialog. Said to the other app, not the person.
pub fn refused(storage: &Storage, client: Option<&str>, method: &str) -> Option<String> {
    let id = crate::mcp_clients::client_id_for(client?)?;
    refused_by(perms(storage, id), method)
}

/// The same, under switches given with the request (Jelly's cloud link).
pub fn refused_by(p: Perms, method: &str) -> Option<String> {
    let (ok, what) = match method {
        "tasks" => (p.tasks, "see their tasks"),
        "start_task" | "hand_in_result" => (p.handback, "hand work back"),
        "tool" | "people" | "mail" => (p.memory, "search their memory"),
        "tell_jelly" => (p.memory, "add what was decided to their memory"),
        _ => return None,
    };
    (!ok).then(|| format!("The person has not allowed this app to {what} in Smart Jelly. They can change it in Smart Jelly's Settings, under Agents, AI & apps."))
}

// ---- the Manage dialog -------------------------------------------------------------------------------

#[derive(Serialize, Debug)]
pub struct Recent {
    pub task_id: String,
    pub title: String,
    pub contact: Option<String>,
    /// "review" | "working" | "done" | "closed".
    pub state: &'static str,
    pub handed_back: bool,
    pub at: i64,
}

#[derive(Serialize, Debug)]
pub struct Detail {
    pub perms: Perms,
    pub shows_as: String,
    pub recent: Vec<Recent>,
}

fn recent(storage: &Storage, name: &str) -> Vec<Recent> {
    storage
        .pickups_for_app(name, 5)
        .into_iter()
        .map(|p| {
            let state = match p.status.as_str() {
                "ready" => "review",
                "picked_up" | "in_progress" | "needs_input" => "working",
                "done" => "done",
                _ => "closed",
            };
            Recent {
                contact: storage.get_task(&p.task_id).and_then(|t| t.contact),
                handed_back: p.result_at.is_some(),
                at: p.result_at.or(p.picked_at).unwrap_or(p.updated_at),
                task_id: p.task_id,
                title: p.title,
                state,
            }
        })
        .collect()
}

#[tauri::command(async)]
pub fn agent_app_detail(storage: State<'_, Storage>, id: String) -> Result<Detail, String> {
    if is_cloud_row(&id) {
        let g = grant_for(&cloud_grants(&storage), &id).ok_or("That one isn't connected any more.")?;
        return Ok(Detail { perms: g.perms, recent: recent(&storage, &g.name), shows_as: g.name });
    }
    let d = def(&id).ok_or("That one isn't on the list.")?;
    Ok(Detail { perms: perms(&storage, &id), shows_as: d.name.to_string(), recent: recent(&storage, d.name) })
}

#[tauri::command]
pub async fn agent_app_set_perm(app: AppHandle, id: String, which: String, on: bool) -> Result<Perms, String> {
    if is_cloud_row(&id) {
        let a = app.clone();
        let cached = tauri::async_runtime::spawn_blocking(move || cloud_grants(&a.state::<Storage>())).await.map_err(|e| e.to_string())?;
        let g = grant_for(&cached, &id).ok_or("That one isn't connected any more.")?;
        let mut p = g.perms;
        match which.as_str() {
            "tasks" => p.tasks = on,
            "memory" => p.memory = on,
            "handback" => p.handback = on,
            _ => return Err("That isn't a switch here.".into()),
        }
        // This Mac's record is the authority; the line is told too.
        let (a, gid) = (app.clone(), g.id.clone());
        let _ = tauri::async_runtime::spawn_blocking(move || {
            let storage = a.state::<Storage>();
            let mut all = cloud_grants(&storage);
            if let Some(x) = all.iter_mut().find(|x| x.id == gid) {
                x.perms = p;
            }
            storage.set_string_setting(CLOUD_KEY, &serde_json::to_string(&all).unwrap_or_default());
        })
        .await;
        cloud_post("perms", serde_json::json!({ "id": g.id, "perms": p })).await?;
        let _ = refresh_cloud_grants(&app).await;
        return Ok(p);
    }
    tauri::async_runtime::spawn_blocking(move || set_local_perm(&app.state::<Storage>(), id, which, on)).await.map_err(|e| e.to_string())?
}

fn set_local_perm(storage: &Storage, id: String, which: String, on: bool) -> Result<Perms, String> {
    def(&id).ok_or("That one isn't on the list.")?;
    let mut all = all_perms(&storage);
    let p = all.entry(id).or_default();
    match which.as_str() {
        "tasks" => p.tasks = on,
        "memory" => p.memory = on,
        "handback" => p.handback = on,
        _ => return Err("That isn't a switch here.".into()),
    }
    let out = *p;
    storage.set_string_setting(PERMS_KEY, &serde_json::to_string(&all).unwrap_or_default());
    Ok(out)
}

// ---- who does a task ---------------------------------------------------------------------------------

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Assignee {
    /// "agent" (one of their Jelly agents) | "app" (a row on the list).
    pub kind: String,
    pub id: String,
    pub name: String,
    pub at: i64,
}

fn assignees(storage: &Storage) -> HashMap<String, Assignee> {
    serde_json::from_str(&storage.get_string_setting(ASSIGN_KEY, "{}")).unwrap_or_default()
}

/// Kept only for loops still open.
fn save_assignee(storage: &Storage, task_id: &str, who: Option<Assignee>) {
    let mut all = assignees(storage);
    all.retain(|id, _| storage.get_task(id).is_some_and(|t| t.status == "open" || t.status == "snoozed"));
    match who {
        Some(a) => all.insert(task_id.to_string(), a),
        None => all.remove(task_id),
    };
    storage.set_string_setting(ASSIGN_KEY, &serde_json::to_string(&all).unwrap_or_default());
}

#[tauri::command(async)]
pub fn task_assignee(storage: State<'_, Storage>, task_id: String) -> Option<Assignee> {
    assignees(&storage).remove(&task_id)
}

/// What a pick does beyond being kept: an agent of theirs gets the job;
/// Claude Code and Codex run it as a coding job with that tool; Edits is a
/// video job for their agent. Any other connected app finds it in its task
/// list and reports back with start_task and hand_in_result.
fn route_for(id: &str) -> Option<crate::dream::Chosen> {
    let chosen = |kind: &str, note: Option<&str>| crate::dream::Chosen { agent: None, kind: Some(kind.into()), note: note.map(String::from) };
    match id {
        "claude_code" => Some(chosen("code", Some("Use Claude Code for the coding job."))),
        "codex" => Some(chosen("code", Some("Use Codex for the coding job."))),
        "edits" => Some(chosen("video", None)),
        _ => None,
    }
}

/// "Who does it": Jelly (kind "jelly"), one of their agents
/// ("agent", its id), or a connected app ("app", its row id). The choice is
/// kept with the task.
#[tauri::command]
pub async fn task_assign(app: AppHandle, task_id: String, kind: String, id: String) -> Result<Option<Assignee>, String> {
    let now = crate::jobs::now_ms();
    let who = match kind.as_str() {
        "jelly" => None,
        "agent" => {
            let agents = match crate::agents::last_agents() {
                Some(a) => a,
                None => crate::agents::agents_list(app.clone()).await.unwrap_or_default(),
            };
            let a = agents.into_iter().find(|a| a.id == id).ok_or("That agent isn't here any more.")?;
            // With no account, the agent does it on this computer, on the
            // person's own AI, and it comes back to the to-do for their OK.
            if crate::own_ai::server_off() {
                let (app2, t, aid) = (app.clone(), task_id.clone(), a.id.clone());
                tauri::async_runtime::spawn_blocking(move || crate::local_agents::take_task(&app2, &aid, &t)).await.map_err(|e| e.to_string())??;
                let who = Some(Assignee { kind: "agent".into(), id: a.id, name: a.name, at: now });
                save_assignee(&app.state::<Storage>(), &task_id, who.clone());
                let _ = app.emit("tasks-changed", ());
                return Ok(who);
            }
            let (app2, t, name) = (app.clone(), task_id.clone(), a.name.clone());
            tauri::async_runtime::spawn_blocking(move || crate::dream::make_agent_for(&app2, t, crate::dream::Chosen { agent: Some(name), ..Default::default() }))
                .await
                .map_err(|e| e.to_string())??;
            Some(Assignee { kind: "agent".into(), id: a.id, name: a.name, at: now })
        }
        "app" => {
            let row = list(&app.state::<Storage>()).into_iter().find(|r| r.id == id).ok_or("That one isn't on the list.")?;
            // With no account, their own AI app does the to-do on this
            // computer: nothing of it needs the server (local_runner.rs).
            if crate::local_runner::takes(&row.id) {
                let (app2, t, r) = (app.clone(), task_id.clone(), row.id.clone());
                tauri::async_runtime::spawn_blocking(move || crate::local_runner::start_picked(&app2, &t, &r)).await.map_err(|e| e.to_string())??;
                let who = Some(Assignee { kind: "app".into(), id: row.id, name: row.name, at: now });
                save_assignee(&app.state::<Storage>(), &task_id, who.clone());
                let _ = app.emit("tasks-changed", ());
                return Ok(who);
            }
            if !matches!(row.state, "ready" | "added") || row.group == "ai" || row.group == "account" {
                return Err(format!("{} isn't connected. Connect it in Settings first.", row.name));
            }
            if let Some(chosen) = route_for(&row.id) {
                let (app2, t) = (app.clone(), task_id.clone());
                tauri::async_runtime::spawn_blocking(move || crate::dream::make_agent_for(&app2, t, chosen)).await.map_err(|e| e.to_string())??;
            }
            Some(Assignee { kind: "app".into(), id: row.id, name: row.name, at: now })
        }
        _ => return Err("Pick who does it.".into()),
    };
    save_assignee(&app.state::<Storage>(), &task_id, who.clone());
    let _ = app.emit("tasks-changed", ());
    Ok(who)
}

/// The open tasks a connected app reads (`list_tasks`): each says who it is
/// assigned to, and the ones the person gave this app come first, marked,
/// so it picks them up.
pub fn tasks_for(storage: &Storage, client: Option<&str>, tasks: Vec<serde_json::Value>, limit: usize) -> Vec<serde_json::Value> {
    let all = assignees(storage);
    let me = client.and_then(crate::mcp_clients::client_id_for);
    let mut out: Vec<(bool, serde_json::Value)> = tasks
        .into_iter()
        .map(|mut t| {
            let a = t.get("id").and_then(|i| i.as_str()).and_then(|i| all.get(i));
            let mine = a.is_some_and(|a| a.kind == "app" && Some(a.id.as_str()) == me);
            if let (Some(a), Some(obj)) = (a, t.as_object_mut()) {
                obj.insert("assigned_to".into(), serde_json::json!(a.name));
                if mine {
                    obj.insert("assigned_to_you".into(), serde_json::json!(true));
                }
            }
            (mine, t)
        })
        .collect();
    out.sort_by_key(|(mine, _)| !*mine);
    out.into_iter().map(|(_, t)| t).take(limit).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn grant(id: &str, tasks: bool) -> CloudGrant {
        CloudGrant { id: id.into(), name: "Notes agent".into(), app: None, host: "x.example".into(), perms: Perms { tasks, memory: true, handback: true }, created_at: 0, last_used: 0 }
    }

    /// Nobody else may reach a person's data in transit or through the
    /// cloud relay. This Mac's switches win over the line's,
    /// and an agent disconnected here stays out.
    #[test]
    fn this_macs_switches_are_the_authority_for_cloud_agents() {
        let s = Storage::in_memory_for_tests();
        s.set_string_setting(CLOUD_KEY, &serde_json::to_string(&vec![grant("g1", false)]).unwrap());
        // The line says tasks are on; this Mac turned them off.
        let keep = merged(&cloud_grants(&s), vec![grant("g1", true), grant("g2", true)], &[]);
        assert!(!keep[0].perms.tasks);
        assert!(keep[1].perms.tasks);
        assert!(matches!(cloud_switches(&s, "g1"), CloudSwitches::Known(p) if !p.tasks));
        assert!(matches!(cloud_switches(&s, "g9"), CloudSwitches::New));
        note_revoked(&s, &["g1".to_string()]);
        assert!(matches!(cloud_switches(&s, "g1"), CloudSwitches::Revoked));
        // The line listing it again does not bring it back.
        assert!(merged(&cloud_grants(&s), vec![grant("g1", true)], &revoked(&s)).is_empty());
    }

    /// The other app's settings file is shared by every copy of Smart
    /// Jelly on the computer, so it naming Smart Jelly is not the person's
    /// yes in this copy: only connecting it here is.
    #[test]
    fn an_app_is_connected_only_when_the_person_connected_it_in_this_copy() {
        test_in_settings(Some(true));
        let s = Storage::in_memory_for_tests();
        let row = |s: &Storage, id: &str| list(s).into_iter().find(|r| r.id == id).unwrap();
        // A new data folder: nothing was connected here.
        for id in ["claude_code", "codex", "cursor", "vscode"] {
            assert!(!connected_here(&s, id) && !shares_memory(&s, id), "{id}");
            let r = row(&s, id);
            assert!(matches!(r.state, "found" | "missing") && matches!(r.action, "connect" | "setup"), "{id}: {} {}", r.state, r.action);
            assert!(!r.status.starts_with("Ready") && !r.status.starts_with("Added"), "{}", r.status);
        }
        // What a copy could hold without the person connecting anything:
        // the app talked to it, a switch was saved, conversations were read.
        s.set_string_setting("mcp_seen_claude_code", "1700000000000");
        s.set_string_setting(PERMS_KEY, r#"{"claude_code":{"tasks":true,"memory":true,"handback":true}}"#);
        s.set_string_setting("coding_memory_cursors", r#"{"/x/s.jsonl":{"offset":10,"cwd":"/work/acme"}}"#);
        assert!(!connected_here(&s, "claude_code") && !shares_memory(&s, "claude_code"));
        // The connect action, here.
        note_connected(&s, "claude_code", 1_800_000_000_000);
        assert!(connected_here(&s, "claude_code") && shares_memory(&s, "claude_code"));
        assert_eq!(connected_at(&s, "claude_code"), Some(1_800_000_000_000));
        assert_eq!(row(&s, "claude_code").action, "manage");
        assert!(!shares_memory(&s, "codex"), "each app has its own yes");
        // Its memory switch off: connected, not read.
        set_local_perm(&s, "claude_code".into(), "memory".into(), false).unwrap();
        assert!(connected_here(&s, "claude_code") && !shares_memory(&s, "claude_code"));
        set_local_perm(&s, "claude_code".into(), "memory".into(), true).unwrap();
        // Connected here, then gone from the app's own settings.
        test_in_settings(Some(false));
        assert!(!shares_memory(&s, "claude_code"));
        test_in_settings(Some(true));
        // Disconnected here.
        note_disconnected(&s, "claude_code");
        assert!(!connected_here(&s, "claude_code") && !shares_memory(&s, "claude_code"));
        assert_ne!(row(&s, "claude_code").action, "manage");
        test_in_settings(None);
    }

    /// A copy the person connected an app in before this rule keeps it:
    /// the connect action always wrote when it ran.
    #[test]
    fn a_connection_made_here_before_is_kept() {
        test_in_settings(Some(true));
        let s = Storage::in_memory_for_tests();
        s.set_string_setting("mcp_added_codex", "1790000000000");
        assert!(connected_here(&s, "codex") && shares_memory(&s, "codex"));
        assert!(matches!(list(&s).into_iter().find(|r| r.id == "codex").unwrap().state, "ready" | "added"));
        test_in_settings(None);
    }

    /// Choosing an AI app to think with is not connecting it: none of its
    /// conversations or project files are read for that.
    #[test]
    fn thinking_with_an_app_is_not_the_yes_to_read_it() {
        test_in_settings(Some(true));
        let s = Storage::in_memory_for_tests();
        for engine in [crate::own_engine::Engine::Claude, crate::own_engine::Engine::Codex] {
            crate::own_engine::test_use(engine, PathBuf::from("/nowhere/app"), None);
            assert_eq!(crate::own_engine::chosen(), Some(engine));
            assert!(!shares_memory(&s, "claude_code") && !shares_memory(&s, "codex"));
            assert!(crate::coding_memory::sharing(&s).is_empty());
        }
        crate::own_engine::test_clear();
        test_in_settings(None);
    }

    #[test]
    fn the_toml_entry_is_added_named_and_removed_leaving_the_rest() {
        let before = "model = \"x\"\n\n[mcp_servers.notes]\ncommand = \"notes\"\n\n[desktop]\nsansFontSize = 14\n";
        let with = toml_with(before, "/Apps/Smart Jelly.app/Contents/MacOS/jellysync-mcp", "ChatGPT");
        assert!(toml_has(&with));
        assert!(with.contains("[mcp_servers.smart-jelly]\ncommand = \"/Apps/Smart Jelly.app/Contents/MacOS/jellysync-mcp\"\nargs = [\"--as\", \"ChatGPT\"]"));
        assert!(with.contains("[mcp_servers.notes]") && with.contains("[desktop]\nsansFontSize = 14"));
        // Connecting again replaces it, never doubles it.
        let again = toml_with(&with, "/relay", "Codex");
        assert_eq!(again.matches("[mcp_servers.smart-jelly]").count(), 1);
        assert!(again.contains("args = [\"--as\", \"Codex\"]"));
        let without = toml_without(&again);
        assert!(!toml_has(&without));
        assert!(without.contains("[mcp_servers.notes]\ncommand = \"notes\"") && without.contains("[desktop]"));
        // A table under ours goes with it; a name that only starts the same stays.
        let sub = "[mcp_servers.smart-jelly]\ncommand = \"a\"\n[mcp_servers.smart-jelly.env]\nX = \"1\"\n[mcp_servers.smart-jelly-old]\ncommand = \"b\"\n";
        let left = toml_without(sub);
        assert!(!left.contains("X = \"1\"") && left.contains("[mcp_servers.smart-jelly-old]"));
        // Windows paths keep their backslashes.
        assert!(toml_with("", r"C:\Users\a\jellysync-mcp.exe", "Codex").contains(r#"command = "C:\\Users\\a\\jellysync-mcp.exe""#));
    }

    #[test]
    fn a_json_entry_keeps_everything_else_and_its_name() {
        let dir = std::env::temp_dir().join(format!("jelly_agent_apps_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("config.json");
        std::fs::write(&p, r#"{"profile":{"name":"A"},"mcpServers":{"other":{"command":"o"}}}"#).unwrap();
        json_put(&p, "mcpServers", serde_json::json!({ "command": "/relay", "args": ["--as", "Cursor"], "enabled": true })).unwrap();
        let v: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&p).unwrap()).unwrap();
        assert_eq!(v["profile"]["name"], "A");
        assert_eq!(v["mcpServers"]["other"]["command"], "o");
        assert_eq!(v["mcpServers"][SERVER]["args"], serde_json::json!(["--as", "Cursor"]));
        assert!(PathBuf::from(format!("{}.before-smart-jelly", p.display())).exists());
        json_remove(&p, "mcpServers").unwrap();
        assert!(json_entry(&p, "mcpServers").is_none());
        let bad = dir.join("bad.json");
        std::fs::write(&bad, "{ nope").unwrap();
        assert!(json_put(&bad, "servers", serde_json::json!({})).is_err());
        assert_eq!(std::fs::read_to_string(&bad).unwrap(), "{ nope", "left alone");
    }

    #[test]
    fn a_switch_turned_off_refuses_only_its_own_requests_for_that_app() {
        let s = Storage::in_memory_for_tests();
        assert_eq!(refused(&s, Some("Codex"), "tasks"), None, "all on by default");
        let mut all = HashMap::new();
        all.insert("codex".to_string(), Perms { tasks: false, memory: true, handback: false });
        s.set_string_setting(PERMS_KEY, &serde_json::to_string(&all).unwrap());
        assert!(refused(&s, Some("Codex"), "tasks").unwrap().contains("see their tasks"));
        assert!(refused(&s, Some("Codex"), "hand_in_result").is_some());
        assert!(refused(&s, Some("Codex"), "start_task").is_some());
        assert_eq!(refused(&s, Some("Codex"), "tool"), None);
        assert_eq!(refused(&s, Some("Codex"), "hello"), None);
        assert_eq!(refused(&s, Some("Cursor"), "tasks"), None, "another app keeps its own");
        assert_eq!(refused(&s, None, "tasks"), None);
    }

    #[test]
    fn tasks_given_to_an_app_come_first_for_it_and_are_named_for_others() {
        let s = Storage::in_memory_for_tests();
        let a = s.insert_task("Write the launch post", None, None, "Slack", None, "", None, None, "high", None);
        let b = s.insert_task("Reply to Sam", None, None, "Mail", None, "", None, None, "high", None);
        save_assignee(&s, &b.id, Some(Assignee { kind: "app".into(), id: "codex".into(), name: "Codex".into(), at: 1 }));
        let rows = vec![serde_json::json!({ "id": a.id }), serde_json::json!({ "id": b.id })];
        let mine = tasks_for(&s, Some("Codex"), rows.clone(), 10);
        assert_eq!(mine[0]["id"], serde_json::json!(b.id));
        assert_eq!(mine[0]["assigned_to_you"], true);
        let other = tasks_for(&s, Some("Cursor"), rows, 1);
        assert_eq!(other.len(), 1);
        assert_eq!(other[0]["id"], serde_json::json!(a.id));
        assert!(other[0].get("assigned_to").is_none());
    }

    #[test]
    fn other_agents_show_the_link_and_connections_through_the_account() {
        let s = Storage::in_memory_for_tests();
        s.set_string_setting("admin_features", r#"{"cloud_link":true}"#);
        let p = Perms { tasks: true, memory: true, handback: false };
        let grants = vec![CloudGrant { id: "g2".into(), name: "Notes script".into(), app: None, host: "x.example".into(), perms: p, created_at: 1, last_used: 1 }];
        s.set_string_setting(CLOUD_KEY, &serde_json::to_string(&grants).unwrap());
        let rows = list(&s);
        let row = |id: &str| rows.iter().find(|r| r.id == id).cloned().unwrap_or_else(|| panic!("{id} missing"));
        assert!(row("other_agent").link.as_deref().is_some_and(|l| l.ends_with("/mcp")));
        let other = row("cloud:g2");
        assert_eq!((other.group, other.name.as_str(), other.state), ("account", "Notes script", "ready"));
        assert_eq!(grant_for(&grants, "cloud:g2").map(|g| g.id), Some("g2".into()));
        assert!(grant_for(&grants, "g2").is_none());
        // Plain words only: no dashes, no internals.
        for r in &rows {
            for t in std::iter::once(&r.status).chain(r.steps.iter()) {
                assert!(!t.contains('\u{2014}') && !t.contains('\u{2013}'), "{t}");
                assert!(!t.contains("MCP") && !t.contains("OAuth") && !t.contains("token"), "{t}");
            }
        }
        // Off: nothing from the account.
        s.set_string_setting("admin_features", r#"{"cloud_link":false}"#);
        assert!(list(&s).iter().all(|r| r.group != "account"));
    }

    #[test]
    fn a_cloud_request_is_held_to_its_own_switches() {
        let p = Perms { tasks: true, memory: false, handback: false };
        assert_eq!(refused_by(p, "tasks"), None);
        assert!(refused_by(p, "tool").unwrap().contains("search their memory"));
        assert!(refused_by(p, "hand_in_result").unwrap().contains("hand work back"));
        assert_eq!(refused_by(p, "hello"), None);
        assert_eq!(crate::mcp_clients::client_id_for("Claude"), Some("claude"));
        assert_eq!(crate::mcp_clients::display_name("openai"), "ChatGPT");
    }

    #[test]
    fn each_row_connects_on_this_computer_and_routes_its_work() {
        assert!(CATALOG.iter().all(|d| !d.name.contains('\u{2014}') && !d.name.contains('\u{2013}')));
        assert!(route_for("claude_code").is_some_and(|c| c.kind.as_deref() == Some("code")));
        assert!(route_for("edits").is_some_and(|c| c.kind.as_deref() == Some("video")));
        assert!(route_for("cursor").is_none(), "it picks the task up from its own list");
    }
}
