//! Settings › Logins: passwords the person's agents use to sign in to sites while they
//! do their tasks.
//!
//! * A saved login is a row (site, username, id) in the database and its
//!   password in the Mac's keychain (on Windows, the Credential Manager)
//!   under that id. Never in the database,
//!   a log, a chat, a note or memory.
//! * 1Password and Bitwarden connect through their own command line tools
//!   (`op`, `bw`) when installed; their items are read only at fill time,
//!   and only for the site being signed in to. Agents ask the person the
//!   first time they use a password manager's login for a site.
//! * An agent signs in with `fill_login` (Worker, job_runner.ts): the Mac
//!   types the login into the page itself (`agent_browser::fill_login`) and
//!   answers only "filled". The model, the relay and the logs never see it.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde::Serialize;
use tauri::{AppHandle, Manager};

use crate::storage::{SavedLogin, Storage};

/// The keychain service (on Windows, the Credential Manager name) every
/// login password is kept under.
const SERVICE: &str = "ai.smartjelly.desktop.logins";
const ONEPW_KEY: &str = "logins_onepassword";
const BW_KEY: &str = "logins_bitwarden";
/// Sites a password manager's login may be used on without asking again,
/// as "1Password:linkedin.com".
const OK_KEY: &str = "logins_ok_sites";
/// How long a password manager gets to answer (it may wait for Touch ID).
const TOOL_WAIT: Duration = Duration::from_secs(90);
/// How long Connect Bitwarden waits for the person to unlock it.
const BW_UNLOCK_WAIT: Duration = Duration::from_secs(300);

// ---------------------------------------------------------------------
// The keychain, or the Credential Manager. Tests never touch the real one:
// they use a map in memory.

/// Each account's logins apart (accounts.rs, 2026-11-10).
fn secret_account(name: &str) -> String {
    format!("{}:{name}", crate::accounts::active())
}

#[cfg(all(not(test), windows))]
fn secret_put(name: &str, secret: &str) -> Result<(), String> {
    crate::keychain::win::set_generic_password(SERVICE, &secret_account(name), secret.as_bytes()).map_err(|e| e.to_string())
}

#[cfg(all(not(test), windows))]
fn secret_get(name: &str) -> Option<String> {
    crate::keychain::win::get_generic_password(SERVICE, &secret_account(name)).ok().and_then(|b| text_of(&b))
}

#[cfg(all(not(test), windows))]
fn secret_delete(name: &str) {
    let _ = crate::keychain::win::delete_generic_password(SERVICE, &secret_account(name));
}

#[cfg(all(not(test), target_os = "macos"))]
fn secret_put(name: &str, secret: &str) -> Result<(), String> {
    security_framework::passwords::set_generic_password(SERVICE, &secret_account(name), secret.as_bytes()).map_err(|e| format!("{e:?}"))
}

#[cfg(all(not(test), target_os = "macos"))]
fn secret_get(name: &str) -> Option<String> {
    security_framework::passwords::get_generic_password(SERVICE, &secret_account(name)).ok().and_then(|b| String::from_utf8(b).ok())
}

#[cfg(all(not(test), target_os = "macos"))]
fn secret_delete(name: &str) {
    let _ = security_framework::passwords::delete_generic_password(SERVICE, &secret_account(name));
}

/// A stored value as text: what this app wrote is UTF-8; what `cmdkey`
/// wrote (Bitwarden's unlock window) is UTF-16.
#[cfg_attr(not(windows), allow(dead_code))]
fn text_of(b: &[u8]) -> Option<String> {
    if b.len() >= 2 && b.len() % 2 == 0 && b.iter().skip(1).step_by(2).all(|&x| x == 0) {
        let wide: Vec<u16> = b.chunks(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
        return String::from_utf16(&wide).ok();
    }
    String::from_utf8(b.to_vec()).ok()
}

#[cfg(test)]
fn test_secrets() -> &'static std::sync::Mutex<std::collections::HashMap<String, String>> {
    static S: std::sync::OnceLock<std::sync::Mutex<std::collections::HashMap<String, String>>> = std::sync::OnceLock::new();
    S.get_or_init(Default::default)
}
#[cfg(test)]
fn secret_put(name: &str, secret: &str) -> Result<(), String> {
    test_secrets().lock().unwrap().insert(secret_account(name), secret.to_string());
    Ok(())
}
#[cfg(test)]
fn secret_get(name: &str) -> Option<String> {
    test_secrets().lock().unwrap().get(&secret_account(name)).cloned()
}
#[cfg(test)]
fn secret_delete(name: &str) {
    test_secrets().lock().unwrap().remove(&secret_account(name));
}

// ---------------------------------------------------------------------
// Sites

/// The site a person typed ("https://www.LinkedIn.com/login") as a host
/// ("linkedin.com"), or None when it is not one.
pub(crate) fn site_of(input: &str) -> Option<String> {
    let s = input.trim().to_lowercase();
    let s = s.split_once("://").map(|(_, r)| r.to_string()).unwrap_or(s);
    let s = s.split(['/', '?', '#']).next().unwrap_or("");
    let s = s.rsplit_once('@').map(|(_, h)| h).unwrap_or(s);
    let s = s.split(':').next().unwrap_or("");
    let s = s.strip_prefix("www.").unwrap_or(s).trim_matches('.');
    let ok = s.contains('.') && s.len() <= 253 && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-');
    ok.then(|| s.to_string())
}

/// Whether a page on `host` is the site a login is for: the site itself
/// or one of its own subdomains ("www.linkedin.com" for "linkedin.com").
pub(crate) fn host_matches(host: &str, site: &str) -> bool {
    let h = host.trim().to_lowercase();
    let h = h.strip_prefix("www.").unwrap_or(&h);
    !site.is_empty() && (h == site || h.ends_with(&format!(".{site}")))
}

fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

// ---------------------------------------------------------------------
// Saved logins

/// What the page shows: never the password.
#[derive(Debug, Clone, Serialize)]
pub struct LoginView {
    pub id: String,
    pub site: String,
    pub username: String,
    pub created_at: i64,
}

impl From<SavedLogin> for LoginView {
    fn from(l: SavedLogin) -> Self {
        LoginView { id: l.id, site: l.site, username: l.username, created_at: l.created_at }
    }
}

#[tauri::command(async)]
pub fn logins_list(app: AppHandle) -> Vec<LoginView> {
    app.state::<Storage>().saved_logins().into_iter().map(LoginView::from).collect()
}

/// Add a login: the password to the keychain
/// first, then the row; a row is never left without its password.
#[tauri::command(async)]
pub fn login_add(app: AppHandle, site: String, username: String, password: String) -> Result<LoginView, String> {
    add(&app.state::<Storage>(), &site, &username, &password)
}

fn add(storage: &Storage, site: &str, username: &str, password: &str) -> Result<LoginView, String> {
    let site = site_of(site).ok_or("Type the site's address, like linkedin.com.")?;
    let username = username.trim();
    if username.is_empty() {
        return Err("Type the email or username you sign in with.".into());
    }
    if password.is_empty() {
        return Err("Type the password.".into());
    }
    let row = SavedLogin { id: uuid::Uuid::new_v4().to_string(), site, username: username.chars().take(200).collect(), created_at: now_ms() };
    secret_put(&row.id, password).map_err(|e| {
        println!("[logins] keychain refused a new login: {e}");
        crate::os_words::by_os!("Smart Jelly could not save it to your Mac's keychain. Try again.", "Smart Jelly could not save it to this PC's Credential Manager. Try again.").to_string()
    })?;
    if let Err(e) = storage.add_saved_login(&row) {
        secret_delete(&row.id);
        println!("[logins] row not saved: {e}");
        return Err("Smart Jelly could not save this login. Try again.".into());
    }
    Ok(row.into())
}

#[tauri::command(async)]
pub fn login_remove(app: AppHandle, id: String) -> Result<(), String> {
    app.state::<Storage>().remove_saved_login(&id);
    secret_delete(&id);
    Ok(())
}

// ---------------------------------------------------------------------
// Password managers

#[derive(Debug, Clone, Copy, PartialEq)]
enum Kind {
    OnePassword,
    Bitwarden,
}

impl Kind {
    fn from_id(id: &str) -> Option<Kind> {
        match id {
            "onepassword" => Some(Kind::OnePassword),
            "bitwarden" => Some(Kind::Bitwarden),
            _ => None,
        }
    }
    fn id(self) -> &'static str {
        match self {
            Kind::OnePassword => "onepassword",
            Kind::Bitwarden => "bitwarden",
        }
    }
    fn name(self) -> &'static str {
        match self {
            Kind::OnePassword => "1Password",
            Kind::Bitwarden => "Bitwarden",
        }
    }
    fn key(self) -> &'static str {
        match self {
            Kind::OnePassword => ONEPW_KEY,
            Kind::Bitwarden => BW_KEY,
        }
    }
    fn tool(self) -> &'static str {
        match self {
            Kind::OnePassword => "op",
            Kind::Bitwarden => "bw",
        }
    }
    fn idle_line(self) -> &'static str {
        match self {
            Kind::OnePassword => "Let agents use logins from your 1Password vaults.",
            Kind::Bitwarden => "Let agents use logins from your Bitwarden account.",
        }
    }
    /// How to get the command line tool, in plain words.
    fn missing_line(self) -> &'static str {
        match self {
            Kind::OnePassword => "To connect, install 1Password's command line tool from 1password.com/downloads/command-line, then turn on Integrate with 1Password CLI in 1Password, Settings, Developer.",
            Kind::Bitwarden => "To connect, install Bitwarden's command line tool from bitwarden.com/help/cli, then press Connect Bitwarden again.",
        }
    }
}

const ALL: [Kind; 2] = [Kind::OnePassword, Kind::Bitwarden];
const CONNECTED_LINE: &str = "Connected · agents ask before using a login the first time";
/// The session key Bitwarden's unlock gives, kept in the keychain.
const BW_SESSION: &str = "bitwarden-session";

/// The tool's place on this PC: winget, the maker's installer, Scoop or
/// Chocolatey.
#[cfg(windows)]
fn tool_path(kind: Kind) -> Option<PathBuf> {
    let env = |k: &str| std::env::var_os(k).map(PathBuf::from).unwrap_or_default();
    let exe = format!("{}.exe", kind.tool());
    let home = dirs::home_dir().unwrap_or_default();
    [
        env("LOCALAPPDATA").join("Microsoft").join("WinGet").join("Links").join(&exe),
        env("ProgramFiles").join("1Password CLI").join(&exe),
        env("ProgramFiles").join("Bitwarden CLI").join(&exe),
        home.join("scoop").join("shims").join(&exe),
        env("ProgramData").join("chocolatey").join("bin").join(&exe),
    ]
    .into_iter()
    .find(|p| p.is_file())
}

/// The tool's place on a Mac. An app opened from the Dock has no
/// shell PATH, so the usual install places are looked at.
#[cfg(not(windows))]
fn tool_path(kind: Kind) -> Option<PathBuf> {
    let home = dirs::home_dir().unwrap_or_default();
    let name = kind.tool();
    [
        PathBuf::from("/opt/homebrew/bin").join(name),
        PathBuf::from("/usr/local/bin").join(name),
        home.join(".local/bin").join(name),
        home.join(".npm-global/bin").join(name),
        home.join("bin").join(name),
    ]
    .into_iter()
    .find(|p| p.is_file())
}

#[derive(Debug, Clone, Serialize)]
pub struct ManagerView {
    pub id: &'static str,
    pub name: &'static str,
    /// "missing" (the tool is not on this Mac), "ready" or "connected".
    pub state: &'static str,
    pub line: String,
}

fn connected(storage: &Storage, kind: Kind) -> bool {
    storage.get_bool_setting(kind.key(), false)
}

fn view(storage: &Storage, kind: Kind) -> ManagerView {
    let (state, line) = if connected(storage, kind) {
        ("connected", CONNECTED_LINE.to_string())
    } else if tool_path(kind).is_none() {
        ("missing", kind.missing_line().to_string())
    } else {
        ("ready", kind.idle_line().to_string())
    };
    ManagerView { id: kind.id(), name: kind.name(), state, line }
}

#[tauri::command(async)]
pub fn password_managers(app: AppHandle) -> Vec<ManagerView> {
    let storage = app.state::<Storage>();
    ALL.iter().map(|k| view(&storage, *k)).collect()
}

/// Runs a tool with a time limit; its output, or None when it failed.
/// The output may hold a login: it is never printed.
fn run(bin: &Path, args: &[&str], wait: Duration) -> Option<String> {
    let mut cmd = Command::new(bin);
    cmd.args(args).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(crate::win_shell::NO_WINDOW);
    }
    let mut child = cmd.spawn().ok()?;
    let start = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                let mut out = String::new();
                use std::io::Read;
                child.stdout.take()?.read_to_string(&mut out).ok()?;
                return status.success().then_some(out);
            }
            Ok(None) if start.elapsed() < wait => std::thread::sleep(Duration::from_millis(150)),
            _ => {
                let _ = child.kill();
                return None;
            }
        }
    }
}

/// Connect 1Password or Bitwarden. Waits while the person
/// approves Smart Jelly in 1Password, or unlocks Bitwarden; the page shows
/// "Waiting for ..." meanwhile.
#[tauri::command(async)]
pub fn password_manager_connect(app: AppHandle, id: String) -> Result<ManagerView, String> {
    let kind = Kind::from_id(&id).ok_or("Unknown password manager.")?;
    let bin = tool_path(kind).ok_or(kind.missing_line())?;
    match kind {
        // Listing the vaults' names is what makes 1Password ask the person
        // to allow Smart Jelly; no item is read here.
        Kind::OnePassword => {
            run(&bin, &["vault", "list", "--format", "json"], TOOL_WAIT)
                .ok_or("1Password did not let Smart Jelly in. Open 1Password, check that Integrate with 1Password CLI is on in Settings, Developer, then try again.")?;
        }
        Kind::Bitwarden => bitwarden_connect(&bin)?,
    }
    let storage = app.state::<Storage>();
    storage.set_bool_setting(kind.key(), true);
    Ok(view(&storage, kind))
}

#[tauri::command(async)]
pub fn password_manager_disconnect(app: AppHandle, id: String) -> Result<ManagerView, String> {
    let kind = Kind::from_id(&id).ok_or("Unknown password manager.")?;
    let storage = app.state::<Storage>();
    storage.set_bool_setting(kind.key(), false);
    let kept: Vec<String> = ok_sites(&storage).into_iter().filter(|s| !s.starts_with(&format!("{}:", kind.name()))).collect();
    storage.set_string_setting(OK_KEY, &serde_json::to_string(&kept).unwrap_or_default());
    if kind == Kind::Bitwarden {
        secret_delete(BW_SESSION);
    }
    Ok(view(&storage, kind))
}

/// Bitwarden's tool needs the vault unlocked, which only the person can
/// do: a Terminal window (PowerShell on Windows) asks for their master
/// password and hands the session to the keychain, for Smart Jelly alone.
/// Nothing here sees the master password.
fn bitwarden_connect(bin: &Path) -> Result<(), String> {
    if let Some(s) = secret_get(BW_SESSION) {
        if bw_unlocked(bin, &s) {
            return Ok(());
        }
        secret_delete(BW_SESSION);
    }
    #[cfg(not(windows))]
    let script = {
        let script = std::env::temp_dir().join(format!("smart-jelly-bitwarden-{}.command", uuid::Uuid::new_v4()));
        std::fs::write(&script, bitwarden_script(bin, &secret_account(BW_SESSION), &app_path())).map_err(|_| "Smart Jelly could not open Bitwarden's unlock. Try again.")?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700));
        }
        Command::new("/usr/bin/open").arg(&script).spawn().map_err(|_| "Smart Jelly could not open Bitwarden's unlock. Try again.")?;
        script
    };
    #[cfg(windows)]
    let script = {
        let script = std::env::temp_dir().join(format!("smart-jelly-bitwarden-{}.ps1", uuid::Uuid::new_v4()));
        std::fs::write(&script, bitwarden_script_ps(bin, &format!("{SERVICE}/{}", secret_account(BW_SESSION)), &secret_account(BW_SESSION))).map_err(|_| "Smart Jelly could not open Bitwarden's unlock. Try again.")?;
        // A window of its own, so the person can type the master password.
        Command::new("cmd")
            .args(["/C", "start", "", "powershell", "-NoProfile", "-ExecutionPolicy", "Bypass", "-File"])
            .arg(&script)
            .spawn()
            .map_err(|_| "Smart Jelly could not open Bitwarden's unlock. Try again.")?;
        script
    };
    let start = Instant::now();
    let found = loop {
        if let Some(s) = secret_get(BW_SESSION) {
            break Some(s);
        }
        if start.elapsed() > BW_UNLOCK_WAIT {
            break None;
        }
        std::thread::sleep(Duration::from_secs(1));
    };
    let _ = std::fs::remove_file(&script);
    match found {
        Some(s) if bw_unlocked(bin, &s) => Ok(()),
        _ => Err("Bitwarden was not unlocked. Press Connect Bitwarden to try again.".into()),
    }
}

fn bw_unlocked(bin: &Path, session: &str) -> bool {
    run(bin, &["status", "--session", session], Duration::from_secs(20))
        .and_then(|o| serde_json::from_str::<serde_json::Value>(&o).ok())
        .and_then(|v| v.get("status").and_then(|s| s.as_str()).map(|s| s == "unlocked"))
        .unwrap_or(false)
}

/// This app, so the keychain lets it read the session without a prompt.
#[cfg(not(windows))]
fn app_path() -> String {
    let exe = std::env::current_exe().unwrap_or_default();
    exe.ancestors().find(|p| p.extension().is_some_and(|e| e == "app")).unwrap_or(&exe).to_string_lossy().to_string()
}

#[cfg(any(not(windows), test))]
fn sh_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

#[cfg(any(not(windows), test))]
fn bitwarden_script(bin: &Path, account: &str, app: &str) -> String {
    format!(
        "#!/bin/bash\nclear\necho \"Smart Jelly: unlock Bitwarden so your agents can use its logins.\"\nBW={bw}\nif ! \"$BW\" login --check >/dev/null 2>&1; then \"$BW\" login || exit 1; fi\nS=\"$(\"$BW\" unlock --raw)\" || exit 1\n[ -n \"$S\" ] || exit 1\n/usr/bin/security add-generic-password -U -s {svc} -a {acct} -T {app} -w \"$S\" >/dev/null && echo \"Done. You can close this window.\"\n",
        bw = sh_quote(&bin.to_string_lossy()),
        svc = sh_quote(SERVICE),
        acct = sh_quote(account),
        app = sh_quote(app),
    )
}

#[cfg(any(windows, test))]
fn ps_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "''"))
}

/// The unlock window's script on Windows: Bitwarden asks for the master
/// password itself; the session goes to the Credential Manager under
/// `target`.
#[cfg(any(windows, test))]
fn bitwarden_script_ps(bin: &Path, target: &str, user: &str) -> String {
    format!(
        "Write-Host 'Smart Jelly: unlock Bitwarden so your agents can use its logins.'\r\n$bw = {bw}\r\n& $bw login --check *> $null\r\nif ($LASTEXITCODE -ne 0) {{ & $bw login; if ($LASTEXITCODE -ne 0) {{ exit 1 }} }}\r\n$s = & $bw unlock --raw\r\nif (-not $s) {{ exit 1 }}\r\ncmdkey /generic:{target} /user:{user} /pass:$s | Out-Null\r\nWrite-Host 'Done. You can close this window.'\r\n",
        bw = ps_quote(&bin.to_string_lossy()),
        target = ps_quote(target),
        user = ps_quote(user),
    )
}

fn ok_sites(storage: &Storage) -> Vec<String> {
    serde_json::from_str(&storage.get_string_setting(OK_KEY, "[]")).unwrap_or_default()
}

fn note_ok(storage: &Storage, from: &str, site: &str) {
    let mut all = ok_sites(storage);
    let key = format!("{from}:{site}");
    if !all.contains(&key) {
        all.push(key);
        storage.set_string_setting(OK_KEY, &serde_json::to_string(&all).unwrap_or_default());
    }
}

// ---------------------------------------------------------------------
// At fill time

/// A login for the page, or why there is none. Held only while it is typed.
pub(crate) enum Lookup {
    Found { username: String, password: String },
    /// A password manager has one, and the person has not said yes to it
    /// for this site yet.
    Ask(&'static str),
    None,
}

/// The login for a page on `host`: the person's own saved logins first,
/// then a connected password manager. `approved`: the person said yes in
/// this job to using the password manager's login here.
pub(crate) fn credentials_for(app: &AppHandle, host: &str, approved: bool) -> Lookup {
    let storage = app.state::<Storage>();
    let saved = storage.saved_logins();
    if let Some(found) = saved_for(&saved, host) {
        return found;
    }
    for kind in ALL {
        if !connected(&storage, kind) {
            continue;
        }
        let Some(bin) = tool_path(kind) else { continue };
        let got = match kind {
            Kind::OnePassword => onepassword_login(&bin, host),
            Kind::Bitwarden => secret_get(BW_SESSION).and_then(|s| bitwarden_login(&bin, &s, host)),
        };
        let Some((site, username, password)) = got else { continue };
        let ok = ok_sites(&storage).contains(&format!("{}:{site}", kind.name()));
        if !ok && !approved {
            return Lookup::Ask(kind.name());
        }
        if !ok {
            note_ok(&storage, kind.name(), &site);
        }
        return Lookup::Found { username, password };
    }
    Lookup::None
}

/// The newest saved login whose site the page is on.
fn saved_for(saved: &[SavedLogin], host: &str) -> Option<Lookup> {
    saved.iter().filter(|l| host_matches(host, &l.site)).find_map(|l| {
        let password = secret_get(&l.id)?;
        Some(Lookup::Found { username: l.username.clone(), password })
    })
}

/// 1Password's login item for the page: its site, username and password.
fn onepassword_login(bin: &Path, host: &str) -> Option<(String, String, String)> {
    let list: serde_json::Value = serde_json::from_str(&run(bin, &["item", "list", "--categories", "Login", "--format", "json"], TOOL_WAIT)?).ok()?;
    let (id, site) = onepassword_pick(&list, host)?;
    let item: serde_json::Value = serde_json::from_str(&run(bin, &["item", "get", &id, "--reveal", "--format", "json"], TOOL_WAIT)?).ok()?;
    let (u, p) = onepassword_fields(&item)?;
    Some((site, u, p))
}

/// The first item with a web address on the page's site.
fn onepassword_pick(list: &serde_json::Value, host: &str) -> Option<(String, String)> {
    list.as_array()?.iter().find_map(|it| {
        let urls = it.get("urls")?.as_array()?;
        let site = urls.iter().filter_map(|u| u.get("href")?.as_str()).filter_map(site_of).find(|s| host_matches(host, s))?;
        Some((it.get("id")?.as_str()?.to_string(), site))
    })
}

fn onepassword_fields(item: &serde_json::Value) -> Option<(String, String)> {
    let fields = item.get("fields")?.as_array()?;
    let of = |purpose: &str| fields.iter().find(|f| f.get("purpose").and_then(|p| p.as_str()) == Some(purpose)).and_then(|f| f.get("value")?.as_str()).map(str::to_string);
    Some((of("USERNAME").unwrap_or_default(), of("PASSWORD")?))
}

/// Bitwarden's login item for the page.
fn bitwarden_login(bin: &Path, session: &str, host: &str) -> Option<(String, String, String)> {
    let list: serde_json::Value = serde_json::from_str(&run(bin, &["list", "items", "--url", host, "--session", session], TOOL_WAIT)?).ok()?;
    bitwarden_pick(&list, host)
}

fn bitwarden_pick(list: &serde_json::Value, host: &str) -> Option<(String, String, String)> {
    list.as_array()?.iter().find_map(|it| {
        let login = it.get("login")?;
        let site = login.get("uris")?.as_array()?.iter().filter_map(|u| u.get("uri")?.as_str()).filter_map(site_of).find(|s| host_matches(host, s))?;
        let password = login.get("password")?.as_str()?.to_string();
        let username = login.get("username").and_then(|u| u.as_str()).unwrap_or("").to_string();
        Some((site, username, password))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_typed_site_becomes_its_host() {
        assert_eq!(site_of("https://www.LinkedIn.com/login?x=1").as_deref(), Some("linkedin.com"));
        assert_eq!(site_of("linkedin.com").as_deref(), Some("linkedin.com"));
        assert_eq!(site_of("app.example.co.uk:8443/a").as_deref(), Some("app.example.co.uk"));
        assert_eq!(site_of("not a site"), None);
        assert_eq!(site_of("localhost"), None);
    }

    #[test]
    fn a_login_matches_its_site_and_subdomains_only() {
        assert!(host_matches("www.linkedin.com", "linkedin.com"));
        assert!(host_matches("linkedin.com", "linkedin.com"));
        assert!(host_matches("accounts.linkedin.com", "linkedin.com"));
        assert!(!host_matches("linkedin.com.evil.io", "linkedin.com"));
        assert!(!host_matches("notlinkedin.com", "linkedin.com"));
        assert!(!host_matches("linkedin.com", ""));
    }

    #[test]
    fn a_saved_login_keeps_its_password_out_of_the_database() {
        let storage = Storage::in_memory_for_tests();
        let made = add(&storage, "https://www.example-test.com/login", " test@example.com ", "fixture-pass").unwrap();
        assert_eq!(made.site, "example-test.com");
        assert_eq!(made.username, "test@example.com");
        let rows = storage.saved_logins();
        assert_eq!(rows.len(), 1);
        assert!(!format!("{rows:?}").contains("fixture-pass"));
        match saved_for(&rows, "www.example-test.com") {
            Some(Lookup::Found { username, password }) => {
                assert_eq!(username, "test@example.com");
                assert_eq!(password, "fixture-pass");
            }
            _ => panic!("the saved login was not found"),
        }
        assert!(saved_for(&rows, "example-test.com.other.io").is_none());
        assert!(storage.remove_saved_login(&made.id));
        secret_delete(&made.id);
        assert!(secret_get(&made.id).is_none());
    }

    #[test]
    fn adding_asks_for_each_part() {
        let storage = Storage::in_memory_for_tests();
        assert!(add(&storage, "nope", "a", "b").is_err());
        assert!(add(&storage, "example-test.com", " ", "b").is_err());
        assert!(add(&storage, "example-test.com", "a", "").is_err());
        assert!(storage.saved_logins().is_empty());
    }

    #[test]
    fn password_manager_items_are_picked_by_the_page_site() {
        let list = serde_json::json!([
            { "id": "a1", "urls": [{ "href": "https://other-test.com" }] },
            { "id": "b2", "urls": [{ "href": "https://www.example-test.com/login" }] }
        ]);
        assert_eq!(onepassword_pick(&list, "www.example-test.com"), Some(("b2".to_string(), "example-test.com".to_string())));
        assert_eq!(onepassword_pick(&list, "nowhere-test.com"), None);
        let item = serde_json::json!({ "fields": [
            { "id": "notesPlain", "purpose": "NOTES", "value": "x" },
            { "id": "username", "purpose": "USERNAME", "value": "test-user" },
            { "id": "password", "purpose": "PASSWORD", "value": "fixture-pass" }
        ] });
        assert_eq!(onepassword_fields(&item), Some(("test-user".to_string(), "fixture-pass".to_string())));
        let bw = serde_json::json!([{ "login": { "username": "u", "password": "p", "uris": [{ "uri": "https://example-test.com" }] } }]);
        assert_eq!(bitwarden_pick(&bw, "example-test.com"), Some(("example-test.com".into(), "u".into(), "p".into())));
        assert_eq!(bitwarden_pick(&bw, "evil-test.com"), None);
    }

    #[test]
    fn the_bitwarden_unlock_script_quotes_its_paths() {
        let s = bitwarden_script(Path::new("/opt/homebrew/bin/bw"), "first:bitwarden-session", "/Applications/Smart Jelly's.app");
        assert!(s.contains("BW='/opt/homebrew/bin/bw'"));
        assert!(s.contains("-T '/Applications/Smart Jelly'\\''s.app'"));
        assert!(s.contains("-s 'ai.smartjelly.desktop.logins'"));
    }

    #[test]
    fn the_windows_bitwarden_unlock_script_quotes_its_paths() {
        let s = bitwarden_script_ps(Path::new(r"C:\Users\O'Neil\scoop\shims\bw.exe"), "ai.smartjelly.desktop.logins/first:bitwarden-session", "first:bitwarden-session");
        assert!(s.contains(r"$bw = 'C:\Users\O''Neil\scoop\shims\bw.exe'"));
        assert!(s.contains("cmdkey /generic:'ai.smartjelly.desktop.logins/first:bitwarden-session' /user:'first:bitwarden-session'"));
    }

    #[test]
    fn a_stored_value_reads_as_utf8_or_utf16() {
        assert_eq!(text_of(b"abc").as_deref(), Some("abc"));
        let wide: Vec<u8> = "abc".encode_utf16().flat_map(|u| u.to_le_bytes()).collect();
        assert_eq!(text_of(&wide).as_deref(), Some("abc"));
    }
}
