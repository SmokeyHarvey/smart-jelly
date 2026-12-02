//! "Use your memory in other AI apps": the apps on
//! this Mac that can be connected to Smart Jelly's memory over MCP, and
//! the one-click connect that adds Smart Jelly to each app's own settings,
//! so nobody has to find a config file or a terminal.
//!
//! * **Claude** (the desktop app) and **Cursor** keep their MCP servers in a
//!   JSON file. Connecting adds one entry, `smart-jelly`, pointing at the
//!   relay inside this app's bundle; everything else in the file is kept.
//!   The file is backed up once before the first change, and a file that
//!   isn't valid JSON is left alone rather than overwritten.
//! * **Claude Code** is connected through its own command (`claude mcp
//!   add --scope user`), so it is available in every project, not one.
//!
//! ChatGPT is not offered: it only connects to servers on the internet,
//! and this one lives on the Mac by design.

use std::path::{Path, PathBuf};

pub const SERVER: &str = "smart-jelly";

#[derive(serde::Serialize, Clone, Debug)]
pub struct Client {
    pub id: &'static str,
    pub name: &'static str,
    pub installed: bool,
    /// Smart Jelly is in that app's settings.
    pub connected: bool,
    /// "off": not added. "added": in its settings, but the app hasn't
    /// started Smart Jelly since -- it reads its settings when it opens.
    /// "connected": the app has started it and talked to it.
    pub state: &'static str,
    /// When the app last talked to Smart Jelly.
    pub seen_at: Option<i64>,
    /// An app with a window to reopen (not Claude Code, a command).
    pub can_reopen: bool,
    /// What to do after connecting, in the reader's words.
    pub after: &'static str,
}

fn home() -> PathBuf {
    dirs::home_dir().unwrap_or_else(|| PathBuf::from("/"))
}

#[cfg(not(windows))]
fn claude_desktop_config() -> PathBuf {
    home().join("Library/Application Support/Claude/claude_desktop_config.json")
}

/// On Windows Claude keeps it under the roaming AppData folder.
#[cfg(windows)]
fn claude_desktop_config() -> PathBuf {
    dirs::config_dir().unwrap_or_else(home).join("Claude").join("claude_desktop_config.json")
}

fn cursor_config() -> PathBuf {
    home().join(".cursor/mcp.json")
}

/// Where each app's installer puts its program on Windows.
#[cfg(windows)]
fn app_exe(name: &str) -> Option<PathBuf> {
    let local = dirs::data_local_dir()?;
    let places = match name {
        "Claude" => vec![local.join("AnthropicClaude").join("claude.exe"), local.join("Programs").join("Claude").join("Claude.exe")],
        "Cursor" => vec![local.join("Programs").join("cursor").join("Cursor.exe"), PathBuf::from(r"C:\Program Files\cursor\Cursor.exe")],
        _ => Vec::new(),
    };
    places.into_iter().find(|p| p.exists())
}

/// Installed when its program is where its installer puts it, or when
/// its own settings folder exists (a Store install keeps the program
/// somewhere only Windows can list).
#[cfg(windows)]
fn app_installed(name: &str) -> bool {
    let settings = match name {
        "Claude" => claude_desktop_config().parent().map(Path::to_path_buf),
        "Cursor" => cursor_config().parent().map(Path::to_path_buf),
        _ => None,
    };
    app_exe(name).is_some() || settings.is_some_and(|d| d.is_dir())
}

#[cfg(not(windows))]
fn app_installed(name: &str) -> bool {
    [PathBuf::from("/Applications"), home().join("Applications")]
        .iter()
        .any(|d| d.join(format!("{name}.app")).exists())
}

/// Claude Code's command. Looked for where its installers put it: a GUI
/// app's PATH does not include Homebrew or ~/.local.
#[cfg(windows)]
fn claude_cli() -> Option<PathBuf> {
    [
        Some(home().join(".local").join("bin").join("claude.exe")),
        dirs::config_dir().map(|d| d.join("npm").join("claude.cmd")),
    ]
    .into_iter()
    .flatten()
    .find(|p| p.exists())
}

#[cfg(not(windows))]
fn claude_cli() -> Option<PathBuf> {
    [
        home().join(".local/bin/claude"),
        home().join(".claude/local/claude"),
        PathBuf::from("/opt/homebrew/bin/claude"),
        PathBuf::from("/usr/local/bin/claude"),
    ]
    .into_iter()
    .find(|p| p.exists())
}

pub fn list(storage: &crate::storage::Storage) -> Vec<Client> {
    let entry = |id: &'static str, name: &'static str, installed: bool, added: bool, after: &'static str, can_reopen: bool| {
        let added_at = setting_ms(storage, &format!("mcp_added_{id}"));
        let seen_at = setting_ms(storage, &format!("mcp_seen_{id}"));
        Client {
            id,
            name,
            installed,
            connected: added,
            state: state_of(added, added_at, seen_at),
            seen_at,
            after,
            can_reopen,
        }
    };
    vec![
        entry("claude", "Claude", app_installed("Claude"), json_has(&claude_desktop_config()), "Quit and reopen Claude, then ask it about your week.", true),
        entry("cursor", "Cursor", app_installed("Cursor"), json_has(&cursor_config()), "Reopen Cursor, then ask its agent about your work.", true),
        entry("claude_code", "Claude Code", claude_cli().is_some(), json_has(&home().join(".claude.json")), "Start a new Claude Code conversation, then ask it.", false),
    ]
}

fn setting_ms(storage: &crate::storage::Storage, key: &str) -> Option<i64> {
    storage.get_string_setting(key, "").parse::<i64>().ok().filter(|v| *v > 0)
}

/// Connected only once the app has talked to Smart Jelly since it was
/// added; being in its settings file is only "added".
pub fn state_of(added: bool, added_at: Option<i64>, seen_at: Option<i64>) -> &'static str {
    match (added, seen_at) {
        (false, _) => "off",
        (true, Some(seen)) if seen >= added_at.unwrap_or(0) => "connected",
        _ => "added",
    }
}

/// The app a relay's client name belongs to. Agents, AI apps and IDEs on
/// Settings › Agents, AI & apps, by the name each
/// connection gives with `--as` or at `initialize`.
pub fn client_id_for(name: &str) -> Option<&'static str> {
    // A cloud-link agent is never an app here.
    if cloud_parts(name).is_some() {
        return None;
    }
    let n = name.to_lowercase();
    if n.contains("claude-code") || n.contains("claude code") {
        Some("claude_code")
    } else if n.contains("cursor") {
        Some("cursor")
    } else if n.contains("claude") {
        Some("claude")
    } else if n.contains("visual studio code") || n.contains("vscode") || n.contains("vs code") {
        Some("vscode")
    } else if n.contains("codex") {
        Some("codex")
    } else if n.contains("chatgpt") {
        Some("chatgpt")
    } else {
        None
    }
}

/// An agent on Jelly's cloud link, as this Mac keeps it while answering,
/// so nobody else can pass for it: "cloud:<grant id>|<row>|<name>". The line
/// names it by its grant, so it is never taken for an app here. No row on
/// this Mac is reached through the line, so the row the line names is left
/// empty. A line from before names it only by its name.
pub fn cloud_client(client: &str, name: &str, _app: &str) -> String {
    let grant = client.strip_prefix("cloud:").unwrap_or("");
    let name = if name.trim().is_empty() && !client.starts_with("cloud:") { client } else { name };
    let row = "";
    let name: String = name.chars().filter(|c| *c != '|').take(60).collect();
    let grant: String = grant.chars().filter(|c| *c != '|').collect();
    format!("cloud:{grant}|{row}|{name}")
}

/// A cloud-link client's name.
fn cloud_parts(client: &str) -> Option<&str> {
    let mut parts = client.strip_prefix("cloud:")?.splitn(3, '|');
    let _grant = parts.next()?;
    let _row = parts.next();
    Some(parts.next().unwrap_or(""))
}

/// An app here by a word in its name.
fn known_name(name: &str) -> Option<&'static str> {
    let n = name.trim().to_lowercase();
    let known = [
        ("claude-code", "Claude Code"),
        ("claude code", "Claude Code"),
        ("claude", "Claude"),
        ("cursor", "Cursor"),
        ("visual studio code", "Visual Studio Code"),
        ("vscode", "Visual Studio Code"),
        ("codex", "Codex"),
        ("chatgpt", "ChatGPT"),
        ("openai", "ChatGPT"),
    ];
    known.iter().find(|(k, _)| n.contains(k)).map(|(_, name)| *name)
}

/// The calling app's name as people know it, from the name it gave at
/// `initialize`, for the inbox and the loop's chat (results from other
/// bots come back to Jelly). Known apps by their own
/// names; any other tidied into words.
pub fn display_name(client: &str) -> String {
    // A cloud-link agent: its own name, unless that is the name of an app
    // here.
    if let Some(name) = cloud_parts(client) {
        if name.trim().is_empty() || client_id_for(name).is_some() || known_name(name).is_some() {
            return "Another agent".into();
        }
        return display_name(name);
    }
    let n = client.trim().to_lowercase();
    if let Some(name) = known_name(&n) {
        return name.to_string();
    }
    let words: Vec<String> = client
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(|w| {
            let mut cs = w.chars();
            cs.next().map(|f| f.to_uppercase().chain(cs).collect()).unwrap_or_default()
        })
        .collect();
    let name: String = words.join(" ").chars().take(40).collect();
    if name.is_empty() || n == "unknown" { "Another app".into() } else { name }
}

/// An app talked to Smart Jelly. True the first time since it was added,
/// so Settings can update while it is open.
pub fn note_seen(storage: &crate::storage::Storage, client: &str, now: i64) -> bool {
    let Some(id) = client_id_for(client) else { return false };
    let before = setting_ms(storage, &format!("mcp_seen_{id}"));
    let added = setting_ms(storage, &format!("mcp_added_{id}"));
    storage.set_string_setting(&format!("mcp_seen_{id}"), &now.to_string());
    before.map_or(true, |b| b < added.unwrap_or(0))
}

/// The person connected this app in this copy of Smart Jelly. Kept in this
/// copy's own storage: the other app's settings file is shared by every
/// copy on the computer, so it cannot say who was asked.
pub fn note_added(storage: &crate::storage::Storage, id: &str, now: i64) {
    storage.set_string_setting(&format!("mcp_added_{id}"), &now.to_string());
}

/// When the person connected this app here; None when they never did, or
/// disconnected it here since.
pub fn added_at(storage: &crate::storage::Storage, id: &str) -> Option<i64> {
    setting_ms(storage, &format!("mcp_added_{id}"))
}

/// The person disconnected this app here.
pub fn note_removed(storage: &crate::storage::Storage, id: &str) {
    storage.set_string_setting(&format!("mcp_added_{id}"), "");
}

/// Quits the app and opens it again, so it reads its settings. Waits for
/// it to really exit first: an Electron app like Cursor takes several
/// seconds to close, and opening it while it is still closing does
/// nothing (2026-10-09: Reopen Cursor quit it and never brought it
/// back). Then checks that it came back.
#[cfg(windows)]
pub fn reopen(id: &str) -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    let name = match id {
        "claude" => "Claude",
        "cursor" => "Cursor",
        _ => return Err("That one has no window to reopen.".into()),
    };
    let image = format!("{name}.exe");
    let running = || crate::win_shell::process_running(&image);
    let wait_for = |want: bool, secs: u64| {
        let until = std::time::Instant::now() + std::time::Duration::from_secs(secs);
        while std::time::Instant::now() < until {
            if running() == want {
                return true;
            }
            std::thread::sleep(std::time::Duration::from_millis(300));
        }
        running() == want
    };
    // Found before it is closed: an app that cannot be started again
    // must not be quit.
    let exe = app_exe(name).ok_or_else(|| format!("Quit {name} yourself, then open it again. It will connect when it starts."))?;
    if running() {
        // Without /F this asks the app to close, as its own Quit does,
        // so unsaved work still gets its question.
        let _ = std::process::Command::new("taskkill").args(["/IM", &image]).creation_flags(crate::win_shell::NO_WINDOW).output();
        if !wait_for(false, 30) {
            return Err(format!("{name} is still open. It may be asking about unsaved work. Quit it yourself, then open it again."));
        }
    }
    // Never with ELECTRON_RUN_AS_NODE: with it set an Electron app
    // starts as plain Node and quits without a window.
    std::process::Command::new(&exe)
        .env_remove("ELECTRON_RUN_AS_NODE")
        .spawn()
        .map_err(|_| format!("Couldn't open {name}. Open it yourself; it will connect when it starts."))?;
    std::thread::sleep(std::time::Duration::from_secs(3));
    if !wait_for(true, 15) {
        return Err(format!("{name} didn't open. Open it yourself; it will connect when it starts."));
    }
    Ok(())
}

#[cfg(not(windows))]
pub fn reopen(id: &str) -> Result<(), String> {
    let name = match id {
        "claude" => "Claude",
        "cursor" => "Cursor",
        _ => return Err("That one has no window to reopen.".into()),
    };
    let running = || std::process::Command::new("pgrep").args(["-x", name]).output().map(|o| o.status.success()).unwrap_or(false);
    let wait_for = |want: bool, secs: u64| {
        let until = std::time::Instant::now() + std::time::Duration::from_secs(secs);
        while std::time::Instant::now() < until {
            if running() == want {
                return true;
            }
            std::thread::sleep(std::time::Duration::from_millis(300));
        }
        running() == want
    };
    if running() {
        let _ = std::process::Command::new("osascript").args(["-e", &format!("tell application \"{name}\" to quit")]).output();
        if !wait_for(false, 30) {
            return Err(format!("{name} is still open. It may be asking about unsaved work. Quit it yourself, then open it again."));
        }
    }
    // Never with ELECTRON_RUN_AS_NODE: `open` hands the app our
    // environment, and with it set Cursor (Electron) starts as plain Node
    // and quits without a window.
    std::process::Command::new("open")
        .args(["-a", name])
        .env_remove("ELECTRON_RUN_AS_NODE")
        .status()
        .map_err(|e| format!("Couldn't open {name}: {e}"))?;
    // A start that quits at once isn't a start: it must still be there.
    std::thread::sleep(std::time::Duration::from_secs(3));
    if !wait_for(true, 15) {
        return Err(format!("{name} didn't open. Open it yourself; it will connect when it starts."));
    }
    Ok(())
}

pub fn connect(id: &str, relay: &str) -> Result<(), String> {
    match id {
        "claude" => json_add(&claude_desktop_config(), relay, "Claude"),
        "cursor" => json_add(&cursor_config(), &spaceless(relay), "Cursor"),
        "claude_code" => {
            let cli = claude_cli().ok_or("Claude Code isn't installed on this Mac.")?;
            // Replaced rather than duplicated when it is already there.
            let _ = std::process::Command::new(&cli).args(["mcp", "remove", "--scope", "user", SERVER]).output();
            let out = std::process::Command::new(&cli)
                .args(["mcp", "add", "--scope", "user", SERVER, "--", relay, "--as", "Claude Code"])
                .output()
                .map_err(|e| format!("Couldn't run Claude Code: {e}"))?;
            if out.status.success() {
                Ok(())
            } else {
                Err(format!("Claude Code said: {}", String::from_utf8_lossy(&out.stderr).trim()))
            }
        }
        _ => Err(format!("{id:?} isn't an app Smart Jelly can connect to.")),
    }
}

pub fn disconnect(id: &str) -> Result<(), String> {
    match id {
        "claude" => json_remove(&claude_desktop_config()),
        "cursor" => json_remove(&cursor_config()),
        "claude_code" => {
            let cli = claude_cli().ok_or("Claude Code isn't installed on this Mac.")?;
            let out = std::process::Command::new(&cli)
                .args(["mcp", "remove", "--scope", "user", SERVER])
                .output()
                .map_err(|e| format!("Couldn't run Claude Code: {e}"))?;
            if out.status.success() || !json_has(&home().join(".claude.json")) {
                Ok(())
            } else {
                Err(format!("Claude Code said: {}", String::from_utf8_lossy(&out.stderr).trim()))
            }
        }
        _ => Err(format!("{id:?} isn't an app Smart Jelly can connect to.")),
    }
}

/// The relay's path with no spaces in it, for Cursor. Cursor cuts a
/// server's command at the first space -- on 2026-10-09 its log said
/// "spawn .../target/debug/Smart ENOENT" for ".../Smart Jelly (Staging).app"
/// -- and the installed app's path, "/Applications/Smart Jelly.app", has
/// one too. So it gets a link, ~/.smartjelly/jellysync-mcp, to the real
/// relay. The relay finds the app by its fixed socket, so a link reaches the
/// same app.
#[cfg(windows)]
pub fn spaceless(relay: &str) -> String {
    if !relay.contains(' ') {
        return relay.to_string();
    }
    // A link needs rights most Windows accounts lack, so the relay is
    // copied instead. It holds no data and finds the app by its fixed
    // port file, so a copy reaches the same app; it is copied again each
    // time, so an update's relay replaces the old one.
    let dir = home().join(".smartjelly");
    let copy = dir.join("jellysync-mcp.exe");
    let made = std::fs::create_dir_all(&dir).is_ok() && std::fs::copy(relay, &copy).is_ok();
    let path = copy.to_string_lossy().to_string();
    if (made || copy.exists()) && !path.contains(' ') { path } else { relay.to_string() }
}

#[cfg(not(windows))]
pub fn spaceless(relay: &str) -> String {
    if !relay.contains(' ') {
        return relay.to_string();
    }
    let dir = home().join(".smartjelly");
    let link = dir.join("jellysync-mcp");
    let made = std::fs::create_dir_all(&dir).is_ok() && {
        let _ = std::fs::remove_file(&link);
        std::os::unix::fs::symlink(relay, &link).is_ok()
    };
    let path = link.to_string_lossy().to_string();
    if made && !path.contains(' ') { path } else { relay.to_string() }
}

/// A Cursor entry written before `spaceless` existed points at a path
/// Cursor can't start; it is rewritten to the link. An entry written
/// before `--as` existed gets the app's name, so its work shows under it.
/// Nothing else changes.
pub fn repair(relay: &str) {
    let path = cursor_config();
    let Ok(v) = read_json(&path) else { return };
    let command = v.pointer(&format!("/mcpServers/{SERVER}/command")).and_then(|c| c.as_str()).unwrap_or("");
    if command.contains(' ') {
        let _ = json_add(&path, &spaceless(relay), "Cursor");
        println!("[mcp] Cursor's entry had a space in its path; pointed it at the link");
    }
    // On Windows the entry points at a copy of the relay: keep it the
    // one this version shipped.
    #[cfg(windows)]
    if !command.is_empty() && !command.contains(' ') && command != relay {
        let _ = spaceless(relay);
    }
    for (path, name) in [(cursor_config(), "Cursor"), (claude_desktop_config(), "Claude")] {
        let Ok(v) = read_json(&path) else { continue };
        let Some(entry) = v.pointer(&format!("/mcpServers/{SERVER}")) else { continue };
        let named = entry.get("args").and_then(|a| a.as_array()).is_some_and(|a| a.iter().any(|x| x == "--as"));
        if let (false, Some(command)) = (named, entry.get("command").and_then(|c| c.as_str())) {
            let _ = json_add(&path, command, name);
        }
    }
}

/// The `mcpServers` block another app reads, for "Other apps".
pub fn snippet(relay: &str) -> String {
    let v = serde_json::json!({ "mcpServers": { SERVER: { "command": relay, "args": [] } } });
    serde_json::to_string_pretty(&v).unwrap_or_default()
}

fn read_json(path: &Path) -> Result<serde_json::Value, String> {
    match std::fs::read_to_string(path) {
        Ok(text) if text.trim().is_empty() => Ok(serde_json::json!({})),
        Ok(text) => serde_json::from_str(&text)
            .map_err(|_| format!("{} isn't valid JSON, so Smart Jelly left it alone. Fix or remove it, then try again.", path.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(serde_json::json!({})),
        Err(e) => Err(format!("Couldn't read {}: {e}", path.display())),
    }
}

fn json_has(path: &Path) -> bool {
    read_json(path).ok().and_then(|v| v.get("mcpServers")?.get(SERVER).cloned()).is_some()
}

/// Writes through a temporary file and a rename, so the app reading this
/// file never sees half of it.
fn write_json(path: &Path, v: &serde_json::Value) -> Result<(), String> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("Couldn't create {}: {e}", dir.display()))?;
    }
    let tmp = path.with_extension("smartjelly-tmp");
    let text = serde_json::to_string_pretty(v).map_err(|e| e.to_string())? + "\n";
    std::fs::write(&tmp, text).map_err(|e| format!("Couldn't write {}: {e}", tmp.display()))?;
    std::fs::rename(&tmp, path).map_err(|e| format!("Couldn't save {}: {e}", path.display()))
}

/// Adds Smart Jelly as `name`, so what that app hands back shows under its
/// own name (`--as`: every Connect writes it).
fn json_add(path: &Path, relay: &str, name: &str) -> Result<(), String> {
    let mut v = read_json(path)?;
    if !v.is_object() {
        return Err(format!("{} isn't a settings object, so Smart Jelly left it alone.", path.display()));
    }
    // One backup, of the file as it was before Smart Jelly ever touched it.
    let backup = path.with_extension("json.before-smart-jelly");
    if path.exists() && !backup.exists() {
        let _ = std::fs::copy(path, &backup);
    }
    let servers = v.as_object_mut().unwrap().entry("mcpServers").or_insert_with(|| serde_json::json!({}));
    if !servers.is_object() {
        *servers = serde_json::json!({});
    }
    servers.as_object_mut().unwrap().insert(SERVER.to_string(), serde_json::json!({ "command": relay, "args": ["--as", name] }));
    write_json(path, &v)
}

fn json_remove(path: &Path) -> Result<(), String> {
    if !path.exists() {
        return Ok(());
    }
    let mut v = read_json(path)?;
    let removed = v.get_mut("mcpServers").and_then(|s| s.as_object_mut()).and_then(|s| s.remove(SERVER)).is_some();
    if removed {
        write_json(path, &v)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cloud_agent_is_its_grant_and_never_an_app_here() {
        // An agent the line names by its grant: its own name, no row.
        let helper = cloud_client("cloud:g1", "Notes helper", "notes");
        assert_eq!(helper, "cloud:g1||Notes helper");
        assert_eq!(client_id_for(&helper), None);
        assert_eq!(display_name(&helper), "Notes Helper");
        // Another agent calling itself after an app here gets none of it.
        for name in ["Claude", "Cursor", "OpenAI", "Claude helper", "codex"] {
            let c = cloud_client("cloud:g2", name, "");
            assert_eq!(client_id_for(&c), None, "{name}");
            assert_eq!(display_name(&c), "Another agent", "{name}");
        }
        let notes = cloud_client("cloud:g3", "notes-bot", "");
        assert_eq!(client_id_for(&notes), None);
        assert_eq!(display_name(&notes), "Notes Bot");
        // A row the Worker did not name is ignored.
        assert_eq!(client_id_for(&cloud_client("cloud:g4", "x", "claude")), None);
        // A line from before: the name alone, still never an app here.
        let old = cloud_client("Claude helper", "", "");
        assert_eq!(client_id_for(&old), None);
        assert_eq!(display_name(&old), "Another agent");
        // The local socket's names are as before.
        assert_eq!(client_id_for("cursor-vscode"), Some("cursor"));
        assert_eq!(display_name("cursor-vscode"), "Cursor");
    }

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("jelly_mcp_clients_{}_{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d.join("config.json")
    }

    #[test]
    fn connecting_keeps_everything_else_and_disconnecting_undoes_it() {
        let p = tmp("keep");
        std::fs::write(&p, r#"{"mcpServers":{"notes":{"command":"notes-mcp"}},"preferences":{"x":1}}"#).unwrap();
        json_add(&p, "/Applications/Smart Jelly.app/Contents/MacOS/jellysync-mcp", "Claude").unwrap();
        let v: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&p).unwrap()).unwrap();
        assert_eq!(v["mcpServers"]["notes"]["command"], "notes-mcp");
        assert_eq!(v["preferences"]["x"], 1);
        assert_eq!(v["mcpServers"][SERVER]["command"], "/Applications/Smart Jelly.app/Contents/MacOS/jellysync-mcp");
        assert_eq!(v["mcpServers"][SERVER]["args"], serde_json::json!(["--as", "Claude"]), "named, so its work shows under it");
        assert!(json_has(&p));
        assert!(p.with_extension("json.before-smart-jelly").exists(), "backed up before the first change");
        json_remove(&p).unwrap();
        let v: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&p).unwrap()).unwrap();
        assert!(v["mcpServers"].get(SERVER).is_none());
        assert_eq!(v["mcpServers"]["notes"]["command"], "notes-mcp");
        assert!(!json_has(&p));
    }

    #[test]
    fn a_missing_file_is_created_and_a_broken_one_is_left_alone() {
        let p = tmp("new");
        json_add(&p, "/relay", "Cursor").unwrap();
        assert!(json_has(&p));
        let bad = tmp("bad");
        std::fs::write(&bad, "{ not json").unwrap();
        assert!(json_add(&bad, "/relay", "Cursor").unwrap_err().contains("isn't valid JSON"));
        assert_eq!(std::fs::read_to_string(&bad).unwrap(), "{ not json", "untouched");
        assert!(json_remove(&tmp("absent").with_file_name("nope.json")).is_ok());
    }

    #[test]
    fn connected_means_the_app_talked_to_us_not_just_the_settings_file() {
        assert_eq!(state_of(false, None, Some(5)), "off");
        assert_eq!(state_of(true, Some(10), None), "added");
        assert_eq!(state_of(true, Some(10), Some(5)), "added", "seen before it was added again");
        assert_eq!(state_of(true, Some(10), Some(12)), "connected");
        assert_eq!(state_of(true, None, Some(1)), "connected", "added before this was tracked");
        assert_eq!(client_id_for("claude-ai"), Some("claude"));
        assert_eq!(client_id_for("claude-code"), Some("claude_code"));
        assert_eq!(client_id_for("cursor-vscode"), Some("cursor"));
        assert_eq!(client_id_for("Zed"), None);
        assert_eq!(client_id_for("Visual Studio Code"), Some("vscode"));
        assert_eq!(client_id_for("Codex"), Some("codex"));
        assert_eq!(client_id_for("ChatGPT"), Some("chatgpt"));
    }

    #[test]
    fn each_calling_app_gets_the_name_people_know_it_by() {
        assert_eq!(display_name("claude-ai"), "Claude");
        assert_eq!(display_name("claude-code"), "Claude Code");
        assert_eq!(display_name("chatgpt"), "ChatGPT");
        assert_eq!(display_name("cursor-vscode"), "Cursor");
        assert_eq!(display_name("Visual Studio Code"), "Visual Studio Code");
        assert_eq!(display_name("Codex"), "Codex");
        assert_eq!(display_name("my_helper-bot"), "My Helper Bot");
        assert_eq!(display_name("unknown"), "Another app");
        assert_eq!(display_name(""), "Another app");
    }

    #[test]
    fn a_path_without_spaces_is_kept_as_it_is() {
        assert_eq!(spaceless("/opt/jelly/jellysync-mcp"), "/opt/jelly/jellysync-mcp");
    }

    #[test]
    fn the_snippet_is_the_block_other_apps_read() {
        let v: serde_json::Value = serde_json::from_str(&snippet("/relay")).unwrap();
        assert_eq!(v["mcpServers"][SERVER]["command"], "/relay");
    }
}
