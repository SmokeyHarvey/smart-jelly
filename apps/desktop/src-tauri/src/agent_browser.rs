//! The agents' browser on this Mac.
//!
//! ONE Chrome profile for all of a person's agents ("agents-browser" under
//! the app's data folder), each agent working in a tab of its own. Sign in
//! to Google, LinkedIn or X once and every agent is signed in. Before this
//! each agent had a profile of its own and asked every time.
//!
//! Two ways the Chrome runs:
//! - headless, for jobs: the Worker asks for a tab with a `browser_open`
//!   frame on the line socket; this file opens a tab, opens a WebSocket to
//!   the agent's object (`/v1/agents/:id/pipe`), tells it the tab
//!   (`{"jelly":"target",...}`) and relays Chrome DevTools Protocol text
//!   both ways. Sites see this Mac's address; nothing is billed. When the
//!   Mac sleeps the pipe drops and the Worker carries on in the cloud with
//!   the logins copied from here.
//! - headed, for Connect apps: a real Chrome window on the same profile,
//!   opened at a site's sign-in page for the person to sign in like
//!   anywhere (Google refuses to sign in inside a headless, automated
//!   browser); closed by them, and the profile keeps the login.
//!
//! Headless, because a hidden or minimised window stops drawing on macOS
//! (checked 2026-10-13); its two tells are taken away: the "HeadlessChrome"
//! user agent and `navigator.webdriver`. Only this Chrome is reachable
//! through the pipe; the person's everyday Chrome never is.
//!
//! The panel watches an agent's tab from here (`agent_screen_start` streams
//! `Page.startScreencast` frames as `agent-screen` events) and Take control
//! sends the person's clicks and keys back with `agent_screen_input`.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use futures::{SinkExt, StreamExt};
use tauri::{AppHandle, Emitter};
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::Message;

/// Agents working at once on this Mac (tabs); more go to the cloud.
const MAX_TABS: usize = 3;
/// How long Chrome gets to write its DevTools port file.
const LAUNCH_WAIT_MS: u64 = 20_000;
/// A tab with no pipe for this long closes itself (the Worker's
/// browser_close can be lost while the app is down: live 2026-10-14, a
/// Chrome ran six hours after its job). Chrome itself closes the same
/// while after its last tab.
const ORPHAN_MS: u64 = 20 * 60 * 1000;

struct Chrome {
    ws: String,
    pid: i32,
    /// Kept for the shape; the agents' Chrome is always headless now. The
    /// Connect apps window runs on a profile of its own (`signin()`).
    headed: bool,
}

/// The Connect apps window: a Chrome on the sign-in profile, while open.
fn signin() -> &'static Mutex<Option<Chrome>> {
    static S: OnceLock<Mutex<Option<Chrome>>> = OnceLock::new();
    S.get_or_init(|| Mutex::new(None))
}

struct Tab {
    target: String,
    /// Counts the pipes opened to this tab; a close timer fires only if no
    /// newer pipe came.
    gen: u64,
}

fn chrome() -> &'static Mutex<Option<Chrome>> {
    static C: OnceLock<Mutex<Option<Chrome>>> = OnceLock::new();
    C.get_or_init(|| Mutex::new(None))
}

fn tabs() -> &'static Mutex<HashMap<String, Tab>> {
    static T: OnceLock<Mutex<HashMap<String, Tab>>> = OnceLock::new();
    T.get_or_init(|| Mutex::new(HashMap::new()))
}

/// The panel's viewers: agent id -> the channel its CDP commands go down.
fn viewers() -> &'static Mutex<HashMap<String, tokio::sync::mpsc::UnboundedSender<String>>> {
    static V: OnceLock<Mutex<HashMap<String, tokio::sync::mpsc::UnboundedSender<String>>>> = OnceLock::new();
    V.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Google Chrome, else Chrome for Testing, else Chromium: the app bundle.
pub(crate) fn chrome_binary() -> Option<PathBuf> {
    chrome_app().map(|a| binary_of(&a))
}

#[cfg(not(windows))]
fn chrome_app() -> Option<PathBuf> {
    let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default();
    [
        PathBuf::from("/Applications/Google Chrome.app"),
        home.join("Applications/Google Chrome.app"),
        PathBuf::from("/Applications/Google Chrome for Testing.app"),
        PathBuf::from("/Applications/Chromium.app"),
    ]
    .into_iter()
    .find(|p| binary_of(p).is_file())
}

#[cfg(not(windows))]
fn binary_of(app: &Path) -> PathBuf {
    let name = app.file_stem().and_then(|s| s.to_str()).unwrap_or("Google Chrome");
    app.join("Contents/MacOS").join(name)
}

/// The installed Chrome's major version, for a user agent that matches it.
#[cfg(not(windows))]
fn chrome_major(app: &Path) -> Option<String> {
    let plist = std::fs::read_to_string(app.join("Contents/Info.plist")).ok()?;
    let after = plist.split("<key>CFBundleShortVersionString</key>").nth(1)?;
    let version = after.split("<string>").nth(1)?.split("</string>").next()?;
    version.split('.').next().map(str::to_string)
}

/// Windows: chrome.exe itself stands for "the app". Google Chrome first,
/// then Chromium, then Edge, which every Windows PC has and which is
/// driven the same way.
#[cfg(windows)]
fn chrome_app() -> Option<PathBuf> {
    let roots: Vec<PathBuf> = ["ProgramFiles", "ProgramFiles(x86)", "LOCALAPPDATA"].iter().filter_map(|k| std::env::var_os(k)).map(PathBuf::from).collect();
    let kinds: [&[&str]; 3] = [&["Google", "Chrome", "Application", "chrome.exe"], &["Chromium", "Application", "chrome.exe"], &["Microsoft", "Edge", "Application", "msedge.exe"]];
    kinds.iter().flat_map(|parts| roots.iter().map(move |root| parts.iter().fold(root.clone(), |p, part| p.join(part)))).find(|p| p.is_file())
}

#[cfg(windows)]
fn binary_of(app: &Path) -> PathBuf {
    app.to_path_buf()
}

/// Chrome keeps its files in a folder named for its version, beside the
/// program ("141.0.7390.55").
#[cfg(windows)]
fn chrome_major(app: &Path) -> Option<String> {
    let majors = std::fs::read_dir(app.parent()?).ok()?.filter_map(|e| e.ok()).filter(|e| e.path().is_dir()).filter_map(|e| major_of_version_folder(&e.file_name().to_string_lossy()));
    majors.max().map(|m| m.to_string())
}

/// The major version in a folder name that is a full version number.
#[cfg_attr(not(windows), allow(dead_code))]
fn major_of_version_folder(name: &str) -> Option<u32> {
    let parts: Vec<&str> = name.split('.').collect();
    (parts.len() == 4 && parts.iter().all(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_digit()))).then(|| parts[0].parse().ok()).flatten()
}

/// The shared profile: every agent's logins live here.
fn profile_dir() -> PathBuf {
    crate::app_paths::db_dir().join("agents-browser")
}

/// The sign-in profile: a real window the person signs in with; what it
/// gets is copied into the agents' profile, so an agent at work is never
/// interrupted, and a site can be connected while another agent runs.
fn signin_profile_dir() -> PathBuf {
    crate::app_paths::db_dir().join("agents-signin")
}

/// Where an agent's own profile lived before the shared one (removed on forget).
fn legacy_profile_dir(agent_id: &str) -> PathBuf {
    crate::app_paths::db_dir().join("agent-browsers").join(agent_id)
}

/// What this Mac can take: 0 without a Chrome, else the free tabs.
pub fn free_slots() -> usize {
    if chrome_app().is_none() {
        return 0;
    }
    MAX_TABS.saturating_sub(tabs().lock().unwrap().len())
}

fn tell_slots() {
    crate::line::send_frame_public(serde_json::json!({ "type": "browser_slots", "browser": free_slots() }));
}

/// Running, and reaped if it has ended.
#[cfg(not(windows))]
fn alive(pid: i32) -> bool {
    let mut status = 0;
    unsafe { libc::waitpid(pid, &mut status, libc::WNOHANG) == 0 }
}

/// Asks Chrome to quit its own way, cookies written out.
#[cfg(not(windows))]
fn end_politely(pid: i32) {
    unsafe {
        libc::kill(pid, libc::SIGTERM);
    }
}

/// Ends it at once.
#[cfg(not(windows))]
fn end_now(pid: i32) {
    unsafe {
        libc::kill(pid, libc::SIGKILL);
    }
}

/// Every running program's id and command line.
#[cfg(not(windows))]
fn running_commands() -> Vec<(i32, String)> {
    let Ok(out) = std::process::Command::new("/bin/ps").args(["-axo", "pid=,command="]).output() else { return Vec::new() };
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|line| {
            let (pid, cmd) = line.trim_start().split_once(' ')?;
            Some((pid.parse::<i32>().ok()?, cmd.to_string()))
        })
        .collect()
}

#[cfg(windows)]
use win::{alive, end_now, end_politely, keep_awake_while, running_commands, spawn_disclaimed};

/// Windows: the same process chores through the system's own calls.
#[cfg(windows)]
mod win {
    use std::os::windows::process::CommandExt;
    use std::path::Path;
    use windows::core::BOOL;
    use windows::Win32::Foundation::{CloseHandle, HWND, LPARAM, WPARAM};
    use windows::Win32::System::Power::{SetThreadExecutionState, ES_CONTINUOUS, ES_SYSTEM_REQUIRED};
    use windows::Win32::System::Threading::{GetExitCodeProcess, OpenProcess, TerminateProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_TERMINATE};
    use windows::Win32::UI::WindowsAndMessaging::{EnumWindows, GetWindowThreadProcessId, PostMessageW, WM_CLOSE};

    /// No console window flashes up for a helper program.
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    const DETACHED_PROCESS: u32 = 0x0000_0008;
    const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
    /// What a process that has not ended reports as its exit code.
    const STILL_RUNNING: u32 = 259;

    pub fn alive(pid: i32) -> bool {
        // SAFETY: a query handle, closed before returning.
        unsafe {
            let Ok(handle) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid as u32) else { return false };
            let mut code = 0u32;
            let ok = GetExitCodeProcess(handle, &mut code).is_ok();
            let _ = CloseHandle(handle);
            ok && code == STILL_RUNNING
        }
    }

    unsafe extern "system" fn collect(hwnd: HWND, lparam: LPARAM) -> BOOL {
        // SAFETY: `lparam` is the Vec `end_politely` passed for this.
        let out = unsafe { &mut *(lparam.0 as *mut Vec<isize>) };
        out.push(hwnd.0 as isize);
        BOOL(1)
    }

    /// Closing its windows is Chrome's own clean quit, cookies written
    /// out. A Chrome with no window (headless) can only be ended; the
    /// callers that can ask it over its control socket first do.
    pub fn end_politely(pid: i32) {
        let mut all: Vec<isize> = Vec::new();
        let mut asked = false;
        // SAFETY: the callback only pushes into `all`; the rest are plain
        // queries and a posted message.
        unsafe {
            let _ = EnumWindows(Some(collect), LPARAM(&mut all as *mut Vec<isize> as isize));
            for h in all {
                let hwnd = HWND(h as *mut core::ffi::c_void);
                let mut owner = 0u32;
                GetWindowThreadProcessId(hwnd, Some(&mut owner));
                if owner == pid as u32 && PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0)).is_ok() {
                    asked = true;
                }
            }
        }
        if !asked {
            end_now(pid);
        }
    }

    pub fn end_now(pid: i32) {
        // SAFETY: a terminate handle, closed before returning.
        unsafe {
            if let Ok(handle) = OpenProcess(PROCESS_TERMINATE, false, pid as u32) {
                let _ = TerminateProcess(handle, 1);
                let _ = CloseHandle(handle);
            }
        }
    }

    /// Starts Chrome on its own: not tied to our console, its output
    /// going nowhere, still running if Smart Jelly's handle to it goes.
    pub fn spawn_disclaimed(bin: &Path, args: &[String]) -> Result<i32, String> {
        use std::process::Stdio;
        std::process::Command::new(bin)
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP)
            .spawn()
            .map(|child| child.id() as i32)
            .map_err(|e| {
                println!("[agent-browser] could not start Chrome: {e}");
                "could not start Chrome".to_string()
            })
    }

    /// The PC stays awake while an agent's Chrome runs. The request
    /// belongs to the thread that makes it, so one thread holds it and
    /// lets go when Chrome has ended.
    pub fn keep_awake_while(pid: i32) {
        std::thread::spawn(move || {
            // SAFETY: plain calls; the second hands the request back.
            unsafe { SetThreadExecutionState(ES_CONTINUOUS | ES_SYSTEM_REQUIRED) };
            while alive(pid) {
                std::thread::sleep(std::time::Duration::from_secs(5));
            }
            unsafe { SetThreadExecutionState(ES_CONTINUOUS) };
        });
    }

    /// Every running browser's id and command line. Windows gives another
    /// program's command line only through its management service.
    pub fn running_commands() -> Vec<(i32, String)> {
        let script = "[Console]::OutputEncoding=[Text.Encoding]::UTF8; Get-CimInstance Win32_Process -Filter \"Name='chrome.exe' OR Name='msedge.exe'\" | ForEach-Object { \"$($_.ProcessId) $($_.CommandLine)\" }";
        let Ok(out) = std::process::Command::new("powershell.exe").args(["-NoProfile", "-NonInteractive", "-Command", script]).creation_flags(CREATE_NO_WINDOW).output() else { return Vec::new() };
        String::from_utf8_lossy(&out.stdout)
            .lines()
            .filter_map(|line| {
                let (pid, cmd) = line.trim_start().split_once(' ')?;
                Some((pid.parse::<i32>().ok()?, cmd.to_string()))
            })
            .collect()
    }
}

/// Starts Chrome as its own responsible process, the way the Dock would.
/// A plain child counts as part of Smart Jelly to macOS, so Chrome tidying
/// its own app bundle at start (its updater) read as Smart Jelly modifying
/// another app, and macOS asked for App Management (live 2026-10-13). With
/// responsibility disclaimed, Chrome answers for itself. Our own
/// descriptors are not inherited; its output goes nowhere.
#[cfg(not(windows))]
fn spawn_disclaimed(bin: &Path, args: &[String]) -> Result<i32, String> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;
    let prog = CString::new(bin.as_os_str().as_bytes()).map_err(|_| "bad Chrome path")?;
    let mut owned = vec![prog.clone()];
    for a in args {
        owned.push(CString::new(a.as_str()).map_err(|_| "bad argument")?);
    }
    let mut argv: Vec<*mut libc::c_char> = owned.iter().map(|c| c.as_ptr() as *mut libc::c_char).collect();
    argv.push(std::ptr::null_mut());
    unsafe {
        let mut attr: libc::posix_spawnattr_t = std::ptr::null_mut();
        let mut fa: libc::posix_spawn_file_actions_t = std::ptr::null_mut();
        libc::posix_spawnattr_init(&mut attr);
        libc::posix_spawn_file_actions_init(&mut fa);
        libc::posix_spawnattr_setflags(&mut attr, libc::POSIX_SPAWN_CLOEXEC_DEFAULT as libc::c_short);
        let null = c"/dev/null";
        libc::posix_spawn_file_actions_addopen(&mut fa, 0, null.as_ptr(), libc::O_RDONLY, 0);
        libc::posix_spawn_file_actions_addopen(&mut fa, 1, null.as_ptr(), libc::O_WRONLY, 0);
        libc::posix_spawn_file_actions_addopen(&mut fa, 2, null.as_ptr(), libc::O_WRONLY, 0);
        // Private but long-standing (Chromium and Terminal use it); looked
        // up at run time so an OS without it still launches.
        let sym = libc::dlsym(libc::RTLD_DEFAULT, c"responsibility_spawnattrs_setdisclaim".as_ptr());
        if !sym.is_null() {
            let disclaim: extern "C" fn(*mut libc::posix_spawnattr_t, libc::c_int) -> libc::c_int = std::mem::transmute(sym);
            disclaim(&mut attr, 1);
        }
        let mut pid: libc::pid_t = 0;
        let rc = libc::posix_spawn(&mut pid, prog.as_ptr(), &fa, &attr, argv.as_ptr(), *libc::_NSGetEnviron());
        libc::posix_spawn_file_actions_destroy(&mut fa);
        libc::posix_spawnattr_destroy(&mut attr);
        if rc != 0 {
            return Err(format!("could not start Chrome (error {rc})"));
        }
        Ok(pid)
    }
}

/// Chrome processes on this profile that this run did not start.
async fn end_strays(dir: &Path) {
    let flag = format!("--user-data-dir={}", dir.display());
    let mut found = false;
    for (pid, cmd) in running_commands() {
        if cmd.contains(&flag) && !cmd.contains("--type=") {
            end_politely(pid);
            found = true;
        }
    }
    if found {
        tokio::time::sleep(std::time::Duration::from_millis(1500)).await;
    }
}

/// The flags both ways of running share.
fn common_args(dir: &Path, ua: &str) -> Vec<String> {
    no_browser_signin(dir);
    vec![
        format!("--user-data-dir={}", dir.display()),
        "--remote-debugging-port=0".into(),
        "--no-first-run".into(),
        "--no-default-browser-check".into(),
        // Cookies sealed with a fixed key rather than one in the login
        // keychain: no keychain prompt for a browser nobody sees. The same
        // key both ways, so the headed sign-in is readable headless.
        "--use-mock-keychain".into(),
        format!("--user-agent={ua}"),
    ]
}

/// Chrome's own account sign-in off in the agents' profiles: a site sign-in
/// stays a site sign-in. Signing in to a Google Workspace account on the web
/// made Chrome sign the PROFILE in to it and turn it into that company's
/// managed profile (live 2026-10-15: agents-signin became "managed by
/// smartjelly.ai"); that account's login then belonged to Chrome, never
/// reached the agents, and could not sit beside the personal Gmail.
fn no_browser_signin(dir: &Path) {
    let file = dir.join("Default").join("Preferences");
    let mut prefs: serde_json::Value = std::fs::read_to_string(&file).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_else(|| serde_json::json!({}));
    if !prefs.is_object() {
        prefs = serde_json::json!({});
    }
    let signin = prefs.as_object_mut().unwrap().entry("signin").or_insert_with(|| serde_json::json!({}));
    if !signin.is_object() {
        *signin = serde_json::json!({});
    }
    let s = signin.as_object_mut().unwrap();
    if s.get("allowed") == Some(&serde_json::json!(false)) && s.get("allowed_on_next_startup") == Some(&serde_json::json!(false)) {
        return;
    }
    s.insert("allowed".into(), serde_json::json!(false));
    s.insert("allowed_on_next_startup".into(), serde_json::json!(false));
    let _ = std::fs::create_dir_all(dir.join("Default"));
    match serde_json::to_string(&prefs) {
        Ok(text) => {
            if let Err(e) = std::fs::write(&file, text) {
                println!("[agent-browser] could not turn Chrome's own sign-in off: {e}");
            }
        }
        Err(e) => println!("[agent-browser] could not turn Chrome's own sign-in off: {e}"),
    }
}

fn user_agent(app: &Path) -> String {
    let major = chrome_major(app).unwrap_or_else(|| "140".into());
    // A Windows Chrome says it is one: sites compare this with what the
    // browser itself reports.
    let system = if cfg!(windows) { "Windows NT 10.0; Win64; x64" } else { "Macintosh; Intel Mac OS X 10_15_7" };
    format!("Mozilla/5.0 ({system}) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/{major}.0.0.0 Safari/537.36")
}

/// Waits for Chrome's DevTools port file; the socket to drive it.
async fn wait_for_port(dir: &Path, pid: i32) -> Result<String, String> {
    let port_file = dir.join("DevToolsActivePort");
    let started = std::time::Instant::now();
    loop {
        if let Ok(text) = std::fs::read_to_string(&port_file) {
            let mut lines = text.lines();
            if let (Some(port), Some(path)) = (lines.next(), lines.next()) {
                return Ok(format!("ws://127.0.0.1:{}{}", port.trim(), path.trim()));
            }
        }
        if started.elapsed().as_millis() as u64 > LAUNCH_WAIT_MS {
            end_now(pid);
            alive(pid);
            return Err("Chrome did not open its control port".into());
        }
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    }
}

/// One start of the agents' Chrome at a time.
fn start_lock() -> &'static tauri::async_runtime::Mutex<()> {
    static L: OnceLock<tauri::async_runtime::Mutex<()>> = OnceLock::new();
    L.get_or_init(|| tauri::async_runtime::Mutex::new(()))
}

/// The headless Chrome on the shared profile, started if it is not running.
pub(crate) async fn ensure_chrome() -> Result<String, String> {
    // The Google sign-in window is a plain Chrome on this same profile, with
    // no way in for an agent: it waits until the person closes it.
    if google_signin_open() {
        return Err("The Google sign-in window is open. Agents carry on once it is closed.".into());
    }
    // Two callers at once each started a Chrome, and the second one's
    // clean-up killed the first while it opened the profile (live
    // 2026-12-09, just after a Google sign-in, which then did not stick).
    let _one = start_lock().lock().await;
    {
        let mut c = chrome().lock().unwrap();
        if let Some(cur) = c.as_ref() {
            if alive(cur.pid) {
                return Ok(cur.ws.clone());
            }
            *c = None;
        }
    }
    let app = chrome_app().ok_or("Google Chrome is not installed")?;
    let dir = profile_dir();
    std::fs::create_dir_all(&dir).map_err(|e| format!("could not make the agents' browser folder: {e}"))?;
    end_strays(&dir).await;
    let _ = std::fs::remove_file(dir.join("DevToolsActivePort"));
    // The automation tell is hidden only headless: in a visible window the
    // flag draws Chrome's "unsupported command-line flag" bar (live 2026-10-14).
    let mut args = vec!["--headless".to_string(), "--window-size=1440,900".into(), "--disable-blink-features=AutomationControlled".into()];
    args.extend(common_args(&dir, &user_agent(&app)));
    args.push("about:blank".into());
    let pid = spawn_disclaimed(&binary_of(&app), &args)?;
    // The Mac stays awake while an agent works (the lid still sleeps it;
    // the Worker moves the job to the cloud then).
    #[cfg(not(windows))]
    let _ = std::process::Command::new("/usr/bin/caffeinate").args(["-i", "-w", &pid.to_string()]).spawn();
    #[cfg(windows)]
    keep_awake_while(pid);
    let ws = wait_for_port(&dir, pid).await?;
    println!("[agent-browser] the agents' Chrome is up (pid {pid})");
    *chrome().lock().unwrap() = Some(Chrome { ws: ws.clone(), pid, headed: false });
    Ok(ws)
}

/// One CDP command to the browser (no page session), its result.
async fn browser_call(ws: &str, method: &str, params: serde_json::Value) -> Result<serde_json::Value, String> {
    let (mut sock, _) = tokio_tungstenite::connect_async(ws).await.map_err(|e| { println!("[agent-browser] could not reach the agents' browser: {e}"); "The agents' browser on this Mac is not answering. Try again in a moment.".to_string() })?;
    sock.send(Message::Text(serde_json::json!({ "id": 1, "method": method, "params": params }).to_string())).await.map_err(|e| e.to_string())?;
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        let next = tokio::time::timeout_at(deadline, sock.next()).await.map_err(|_| format!("{method} timed out"))?;
        match next {
            Some(Ok(Message::Text(t))) => {
                let v: serde_json::Value = serde_json::from_str(&t).unwrap_or_default();
                if v.get("id").and_then(|i| i.as_u64()) == Some(1) {
                    let _ = sock.send(Message::Close(None)).await;
                    if let Some(err) = v.get("error") {
                        return Err(err.get("message").and_then(|m| m.as_str()).unwrap_or("CDP error").to_string());
                    }
                    return Ok(v.get("result").cloned().unwrap_or_default());
                }
            }
            Some(Ok(_)) => {}
            _ => return Err("the agents' browser hung up".into()),
        }
    }
}

/// The agent's tab, kept while it lives; a new one when it has none.
pub(crate) async fn tab_for(ws: &str, agent_id: &str) -> Result<(String, u64), String> {
    let open: Vec<String> = browser_call(ws, "Target.getTargets", serde_json::json!({})).await?
        .get("targetInfos").and_then(|t| t.as_array()).map(|ts| ts.iter().filter_map(|t| t.get("targetId").and_then(|x| x.as_str()).map(str::to_string)).collect()).unwrap_or_default();
    {
        let mut map = tabs().lock().unwrap();
        if let Some(t) = map.get_mut(agent_id) {
            if open.contains(&t.target) {
                t.gen += 1;
                return Ok((t.target.clone(), t.gen));
            }
            map.remove(agent_id);
        }
        if map.len() >= MAX_TABS {
            return Err("this Mac already runs its most agents at once".into());
        }
    }
    let made = browser_call(ws, "Target.createTarget", serde_json::json!({ "url": "about:blank" })).await?;
    let target = made.get("targetId").and_then(|t| t.as_str()).ok_or("Chrome made no tab")?.to_string();
    tabs().lock().unwrap().insert(agent_id.to_string(), Tab { target: target.clone(), gen: 1 });
    tell_slots();
    Ok((target, 1))
}

/// The agent's tab, while it has one: for the live view with no account
/// (`local_browser.rs`).
pub(crate) fn tab_target(agent_id: &str) -> Option<String> {
    let alive_now = chrome().lock().unwrap().as_ref().is_some_and(|c| alive(c.pid));
    if !alive_now {
        return None;
    }
    tabs().lock().unwrap().get(agent_id).map(|t| t.target.clone())
}

/// A run with no account ended (`local_browser.rs`): its tab stays a
/// while, for a yes that comes later, and closes unless used again.
pub(crate) fn close_later(agent_id: &str) {
    let Some(gen) = tabs().lock().unwrap().get(agent_id).map(|t| t.gen) else { return };
    let id = agent_id.to_string();
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(ORPHAN_MS)).await;
        let stale = tabs().lock().unwrap().get(&id).is_some_and(|t| t.gen == gen);
        if stale {
            close_tab(&id).await;
        }
    });
}

/// `browser_open`: the agent's tab, and the pipe to its object.
pub fn on_open(app: &AppHandle, agent_id: String) {
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        if let Err(e) = relay(&app, &agent_id).await {
            println!("[agent-browser] {agent_id}: {e}");
        }
        let _ = app.emit("agent-changed", serde_json::json!({ "id": agent_id }));
    });
}

async fn relay(app: &AppHandle, agent_id: &str) -> Result<(), String> {
    let ws = ensure_chrome().await?;
    let (target, gen) = tab_for(&ws, agent_id).await?;
    let token = crate::backend::session_token().ok_or("signed out")?;
    let base = crate::backend::proxy_base_public().replacen("https://", "wss://", 1).replacen("http://", "ws://", 1);
    let mut req = format!("{base}/v1/agents/{agent_id}/pipe").into_client_request().map_err(|e| e.to_string())?;
    req.headers_mut().insert("authorization", format!("Bearer {token}").parse().map_err(|_| "bad token")?);
    let (local, _) = tokio_tungstenite::connect_async(&ws).await.map_err(|e| format!("could not reach Chrome: {e}"))?;
    let (remote, _) = tokio_tungstenite::connect_async(req).await.map_err(|e| format!("could not open the pipe: {e}"))?;
    println!("[agent-browser] pipe open for {agent_id} (tab {})", &target[..8.min(target.len())]);
    let (mut lw, mut lr) = local.split();
    let (mut rw, mut rr) = remote.split();
    // Which tab is this agent's: the Worker drives that one and its popups.
    // `logins`: this Mac types saved logins.
    rw.send(Message::Text(serde_json::json!({ "jelly": "target", "targetId": target, "logins": true }).to_string())).await.map_err(|e| e.to_string())?;
    // A saved login's answer comes back to the Worker through here.
    let (said_tx, mut said_rx) = tokio::sync::mpsc::unbounded_channel::<String>();
    loop {
        tokio::select! {
            m = lr.next() => match m {
                Some(Ok(Message::Text(t))) => { if rw.send(Message::Text(t)).await.is_err() { break; } }
                Some(Ok(Message::Close(_))) | None | Some(Err(_)) => break,
                _ => {}
            },
            Some(t) = said_rx.recv() => { if rw.send(Message::Text(t)).await.is_err() { break; } }
            m = rr.next() => match m {
                // fill_login is for this Mac, never for Chrome: it types the
                // login itself and answers only how it went.
                Some(Ok(Message::Text(t))) if t.starts_with("{\"jelly\":\"fill_login\"") => {
                    let (app, ws, tab, tx) = (app.clone(), ws.clone(), target.clone(), said_tx.clone());
                    tauri::async_runtime::spawn(async move {
                        let ask: serde_json::Value = serde_json::from_str(&t).unwrap_or_default();
                        let _ = tx.send(fill_login(app, &ws, &tab, &ask).await.to_string());
                    });
                }
                Some(Ok(Message::Text(t))) => { if lw.send(Message::Text(t)).await.is_err() { break; } }
                Some(Ok(Message::Ping(p))) => { let _ = rw.send(Message::Pong(p)).await; }
                Some(Ok(Message::Close(_))) | None | Some(Err(_)) => break,
                _ => {}
            },
        }
    }
    let _ = rw.send(Message::Close(None)).await;
    let _ = lw.send(Message::Close(None)).await;
    println!("[agent-browser] pipe closed for {agent_id}");
    // No pipe for a while and no browser_close heard: the tab closes itself.
    let id = agent_id.to_string();
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(ORPHAN_MS)).await;
        let stale = tabs().lock().unwrap().get(&id).is_some_and(|t| t.gen == gen);
        if stale {
            println!("[agent-browser] {id}: no pipe for 20 min, closing its tab");
            close_tab(&id).await;
        }
    });
    Ok(())
}

/// `browser_close`, or the agent forgotten: its tab goes; Chrome stays for
/// the other agents and closes itself a while after the last tab.
pub fn on_close(agent_id: String) {
    tauri::async_runtime::spawn(async move { close_tab(&agent_id).await });
}

async fn close_tab(agent_id: &str) {
    viewers().lock().unwrap().remove(agent_id);
    let Some(tab) = tabs().lock().unwrap().remove(agent_id) else { return };
    let ws = chrome().lock().unwrap().as_ref().filter(|c| alive(c.pid)).map(|c| c.ws.clone());
    if let Some(ws) = ws {
        let _ = browser_call(&ws, "Target.closeTarget", serde_json::json!({ "targetId": tab.target })).await;
    }
    println!("[agent-browser] tab closed for {agent_id}");
    tell_slots();
    if tabs().lock().unwrap().is_empty() {
        tauri::async_runtime::spawn(async {
            tokio::time::sleep(std::time::Duration::from_millis(ORPHAN_MS)).await;
            if tabs().lock().unwrap().is_empty() {
                close_chrome().await;
            }
        });
    }
}

/// Chrome quits cleanly (so the last login reaches its disk), killed if it will not.
async fn close_chrome() {
    let Some(c) = chrome().lock().unwrap().take() else { return };
    if !alive(c.pid) {
        return;
    }
    // A clean quit either way: Chrome writes its cookies to disk on quit,
    // not on a kill (live 2026-10-14: a sign-in lost with the window).
    if !c.ws.is_empty() && browser_call(&c.ws, "Browser.close", serde_json::json!({})).await.is_ok() {
        // asked nicely
    } else {
        end_politely(c.pid);
    }
    for _ in 0..30 {
        if !alive(c.pid) {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    if alive(c.pid) {
        end_now(c.pid);
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        alive(c.pid);
    }
    tabs().lock().unwrap().clear();
    println!("[agent-browser] the agents' Chrome closed");
    tell_slots();
}

/// The agent is forgotten: its tab, and the profile it had before the
/// shared one. The shared profile's logins stay: they are the person's.
pub async fn forget(agent_id: &str) {
    close_tab(agent_id).await;
    let _ = std::fs::remove_dir_all(legacy_profile_dir(agent_id));
}

/// The app quits: the agents' Chrome and any sign-in window with it.
pub fn quit_all() {
    for slot in [chrome(), signin()] {
        if let Some(c) = slot.lock().unwrap().take() {
            end_politely(c.pid);
        }
    }
    tabs().lock().unwrap().clear();
}

/// At launch: any agent Chrome left from an earlier run of the app (a
/// crash, a forced quit, a lost browser_close) goes, on the shared profile
/// and the old per-agent ones.
pub fn sweep_strays() {
    let bases = [profile_dir().to_string_lossy().to_string(), signin_profile_dir().to_string_lossy().to_string(), crate::app_paths::db_dir().join("agent-browsers").to_string_lossy().to_string()];
    let mut n = 0;
    for (pid, cmd) in running_commands() {
        if bases.iter().any(|b| cmd.contains(&format!("--user-data-dir={b}"))) && !cmd.contains("--type=") {
            end_politely(pid);
            n += 1;
        }
    }
    if n > 0 {
        println!("[agent-browser] closed {n} agent Chrome(s) left from an earlier run");
    }
}

// ---------------------------------------------------------------------
// Connect apps: sign in once, every agent is signed in.

#[derive(Clone, serde::Serialize)]
pub struct SiteStatus {
    pub id: String,
    pub name: String,
    pub host: String,
    /// Where to sign in.
    pub url: String,
    pub connected: bool,
}

/// The sites offered, the host whose cookies say "signed in", and the
/// cookie names that mean it. Only sites agents work on; any other site is
/// signed in to by its address.
const SITES: &[(&str, &str, &str, &str, &[&str])] = &[
    ("google", "Google", "google.com", "https://accounts.google.com/", &["SID", "__Secure-1PSID", "SAPISID"]),
    ("linkedin", "LinkedIn", "linkedin.com", "https://www.linkedin.com/login", &["li_at", "liap"]),
    ("x", "X", "x.com", "https://x.com/login", &["auth_token"]),
    ("github", "GitHub", "github.com", "https://github.com/login", &["user_session"]),
    ("reddit", "Reddit", "reddit.com", "https://www.reddit.com/login", &["reddit_session"]),
    ("instagram", "Instagram", "instagram.com", "https://www.instagram.com/accounts/login/", &["sessionid"]),
];

/// Whether these cookies say the person is signed in to a site.
fn signed_in(cookies: &[(String, String)], host: &str, names: &[&str]) -> bool {
    cookies.iter().any(|(d, n)| (d == host || d.ends_with(&format!(".{host}"))) && names.contains(&n.as_str()))
}

/// The browser's cookies as (domain, name), or none when it cannot be asked.
async fn read_cookies(ws: &str) -> Vec<(String, String)> {
    browser_call(ws, "Storage.getCookies", serde_json::json!({})).await.unwrap_or_default()
        .get("cookies").and_then(|c| c.as_array())
        .map(|cs| cs.iter().filter_map(|c| Some((c.get("domain")?.as_str()?.trim_start_matches('.').to_string(), c.get("name")?.as_str()?.to_string()))).collect())
        .unwrap_or_default()
}

/// Which sites the shared profile is signed in to, read from its cookies:
/// from the sign-in window while it is open (so a tile turns Connected
/// the moment the person is in; live 2026-10-14 "nothing happened"),
/// else from the headless Chrome, started if need be.
#[tauri::command]
pub async fn agent_connected_sites() -> Result<Vec<SiteStatus>, String> {
    let cookies = match ensure_chrome().await {
        Ok(ws) => read_cookies(&ws).await,
        Err(_) => Vec::new(),
    };
    Ok(SITES
        .iter()
        .map(|(id, name, host, url, names)| SiteStatus {
            id: id.to_string(), name: name.to_string(), host: host.to_string(), url: url.to_string(),
            connected: signed_in(&cookies, host, names),
        })
        .collect())
}

/// Copies every cookie the sign-in window holds into the agents' browser
/// (started if it is not running). Agents at work keep working; the next
/// page they open is signed in.
/// A cookie as `Storage.setCookies` takes it.
fn cookie_for_set(c: &serde_json::Value) -> Option<serde_json::Value> {
    let mut out = serde_json::Map::new();
    for k in ["name", "value", "domain", "path", "secure", "httpOnly", "sameSite", "priority"] {
        if let Some(v) = c.get(k) {
            out.insert(k.into(), v.clone());
        }
    }
    // A session cookie has expires -1; the browser takes none.
    if let Some(e) = c.get("expires").and_then(|e| e.as_f64()).filter(|e| *e > 0.0) {
        out.insert("expires".into(), serde_json::json!(e));
    }
    // A host-only cookie (no leading dot) goes back as host-only: set by
    // its address, not its domain. With a domain it became a cookie for
    // every subdomain, and Google's `__Host-` account cookies were refused,
    // so an added account never reached the agents (live 2026-10-15).
    if let Some(d) = out.get("domain").and_then(|d| d.as_str()).map(str::to_string) {
        if !d.starts_with('.') {
            let path = out.get("path").and_then(|p| p.as_str()).unwrap_or("/").to_string();
            out.remove("domain");
            out.insert("url".into(), serde_json::json!(format!("https://{d}{path}")));
        }
    }
    if out.contains_key("name") && out.contains_key("value") && (out.contains_key("domain") || out.contains_key("url")) { Some(serde_json::Value::Object(out)) } else { None }
}

/// Opens a real Chrome window, on the sign-in profile, at a site's sign-in
/// page. The person signs in like anywhere; once the site's login cookie is
/// there (or the window is closed), the logins are copied into the agents'
/// browser and the window quits. Agents at work are never interrupted.
#[tauri::command]
pub async fn agent_connect_site(app: AppHandle, url: String) -> Result<(), String> {
    let url = url.trim().to_string();
    if !url.starts_with("https://") {
        return Err("A site address starts with https://".into());
    }
    if signin().lock().unwrap().as_ref().is_some_and(|c| alive(c.pid)) || google_signin_open() {
        return Err("The sign-in window is already open.".into());
    }
    let chrome_bundle = chrome_app().ok_or("Google Chrome is not installed")?;
    // Google in the agents' OWN profile when no agent is using it: Google
    // ties a sign-in to the browser it happened in, and an account signed in
    // elsewhere and copied over never showed up for the agents, even copied
    // whole (live 2026-10-15, three tries). The hidden agents' browser makes
    // way for a visible window on the same profile; once the person is in,
    // it closes, and the next job opens the profile hidden again.
    //
    // Every site now, not only Google: X refused a sign-in in the driven
    // window ("we have temporarily limited your login", 2026-10-29)
    // and its logins never reached the agents ("Browser context management
    // is not supported" on the copy). Signing in on the agents' own profile
    // needs it free. Busy means a job running or waiting on the person, not
    // a tab left open after a job (live 2026-10-15: every agent was done
    // and idle, their tabs were kept for twenty minutes, and the sign-in
    // refused).
    {
        let working = working_agents(&app).await;
        if !working.is_empty() {
            return Err(format!("{} {} working in the agents' browser right now. Connect it when {} done, or stop {} first.", working.join(" and "), if working.len() == 1 { "is" } else { "are" }, if working.len() == 1 { "it is" } else { "they are" }, if working.len() == 1 { "it" } else { "them" }));
        }
    }
    connect_in_agents_profile(app, url, chrome_bundle).await
}

/// A page Google opens once another account is signed in: its account
/// page, or anything of Google's that is not a sign-in step.
fn added_account(url: &str) -> bool {
    let u = url.to_lowercase();
    (u.starts_with("https://myaccount.google.com") || u.starts_with("https://mail.google.com") || u.starts_with("https://www.google.com"))
        && !u.contains("accounts.google.com")
}

/// The agents with a tab in the shared browser whose job is still running
/// or waiting on the person (by name). A done, failed or stopped job's tab
/// is only kept in case the person carries on.
async fn working_agents(app: &AppHandle) -> Vec<String> {
    let ids: Vec<String> = tabs().lock().unwrap().keys().cloned().collect();
    if ids.is_empty() {
        return Vec::new();
    }
    let names: std::collections::HashMap<String, String> = crate::agents::agents_list(app.clone()).await.map(|all| all.into_iter().map(|a| (a.id, a.name)).collect()).unwrap_or_default();
    ids.into_iter()
        .filter(|id| {
            let state = crate::agents::agent_current_task(app.clone(), id.clone())
                .and_then(|t| t.get("state").and_then(|s| s.as_str()).map(str::to_string))
                .unwrap_or_default();
            state == "running" || state.starts_with("waiting")
        })
        .map(|id| names.get(&id).cloned().unwrap_or_else(|| "An agent".into()))
        .collect()
}

/// A sign-in in the agents' own profile, in a visible window (see
/// agent_connect_site): done when the site moves on from its sign-in pages
/// (Google: to the account).
async fn connect_in_agents_profile(app: AppHandle, url: String, chrome_bundle: PathBuf) -> Result<(), String> {
    // The hidden agents' browser quits first: one Chrome per profile.
    let hidden = chrome().lock().unwrap().take();
    if let Some(h) = hidden {
        let _ = browser_call(&h.ws, "Browser.close", serde_json::json!({})).await;
        for _ in 0..30 {
            if !alive(h.pid) {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        }
    }
    let dir = profile_dir();
    std::fs::create_dir_all(&dir).map_err(|e| format!("could not make the agents' browser folder: {e}"))?;
    end_strays(&dir).await;
    let _ = std::fs::remove_file(dir.join("DevToolsActivePort"));
    // A PLAIN Chrome for the sign-in: no remote-debugging port and no
    // user-agent override, nothing driving it. Google refuses a sign-in in a
    // browser it sees being driven ("Couldn't sign you in. This browser or
    // app may not be secure", live 2026-10-29). The same profile and the
    // same cookie key (mock keychain) as the hidden agents' browser, so the
    // account is there for the agents once this window is closed. X refuses
    // a driven browser the same way (live 2026-10-29).
    no_browser_signin(&dir);
    let host = site_host(&url);
    let args = vec![
        format!("--user-data-dir={}", dir.display()),
        "--no-first-run".into(),
        "--no-default-browser-check".into(),
        "--use-mock-keychain".into(),
        "--window-size=1200,900".into(),
        "--new-window".into(),
        url,
    ];
    // The window's own session file is the only one that counts: older ones
    // hold the agents' visits to Gmail.
    let before = session_files(&dir);
    let opened = chrome_time_now();
    let pid = spawn_disclaimed(&binary_of(&chrome_bundle), &args)?;
    *GOOGLE_SIGNIN_PID.lock().unwrap() = Some(pid);
    println!("[agent-browser] sign-in to {host} in the agents' own profile, plain Chrome (pid {pid})");
    let app2 = app.clone();
    tauri::async_runtime::spawn(async move {
        // Nothing drives the window, so it is read the way Chrome keeps it.
        // Google: its session file names the pages its tab went to, and
        // once Google has moved on from the sign-in to the account, the
        // window quits by itself.
        // Another site: its login cookie, made since the window opened, in
        // the profile's cookie file. Its pages were no proof: X's window
        // closed before the person had signed in (2026-10-29). A
        // site with no known login cookie waits for the person to close it.
        let cookies: Option<&'static [&'static str]> = SITES.iter().find(|(_, _, h, _, _)| *h == host).map(|(_, _, _, _, names)| *names);
        let mut closing = false;
        while alive(pid) {
            tokio::time::sleep(std::time::Duration::from_millis(1500)).await;
            let done = if host == "google.com" {
                session_reached_account(&dir, &before)
            } else {
                cookies.is_some_and(|names| login_cookie_since(&dir, &host, names, opened))
            };
            if !closing && done {
                closing = true;
                // Google: the account page shows before Chrome has written
                // the login to disk, which it does about every 30 seconds,
                // and a closed window loses what it has not written (live
                // 2026-12-09: twice signed in, the login cookie never on
                // disk). The window stays until it is there, a minute at most.
                if let (true, Some(names)) = (host == "google.com", cookies) {
                    let until = std::time::Instant::now() + std::time::Duration::from_secs(60);
                    while alive(pid) && std::time::Instant::now() < until && !login_cookie_since(&dir, &host, names, opened) {
                        tokio::time::sleep(std::time::Duration::from_millis(1500)).await;
                    }
                }
                // A breath for the site to finish landing.
                tokio::time::sleep(std::time::Duration::from_millis(3000)).await;
                println!("[agent-browser] sign-in to {host} finished in the agents' profile; closing the window");
                // SIGTERM: Chrome's own clean quit, cookies written out.
                end_politely(pid);
            }
        }
        let mut g = GOOGLE_SIGNIN_PID.lock().unwrap();
        if *g == Some(pid) {
            *g = None;
        }
        drop(g);
        // Whether the sign-in reached the disk, by the cookie's name only.
        let kept = cookies.map(|names| login_cookie_since(&dir, &host, names, opened));
        println!("[agent-browser] sign-in window closed ({host}); login cookie on disk: {}", kept.map_or("not checked".to_string(), |k| k.to_string()));
        // A site signed in to by its address: "Logins it keeps" lists it
        // while the agents' browser holds its cookies.
        if cookies.is_none() {
            note_signin_host(&host);
        }
        let _ = app2.emit("agent-logins-changed", ());
    });
    Ok(())
}

/// A profile's tab session files by name ("Session_<n>").
fn session_files(dir: &Path) -> std::collections::HashSet<String> {
    std::fs::read_dir(dir.join("Default").join("Sessions"))
        .map(|rd| rd.filter_map(|e| e.ok()).map(|e| e.file_name().to_string_lossy().to_string()).filter(|n| n.starts_with("Session_")).collect())
        .unwrap_or_default()
}

/// Whether a session file written since `before` shows its tab on the
/// Google account (`added_account`): Chrome keeps each page's address in it
/// as plain text.
fn session_reached_account(dir: &Path, before: &std::collections::HashSet<String>) -> bool {
    let sessions = dir.join("Default").join("Sessions");
    session_files(dir).difference(before).any(|name| std::fs::read(sessions.join(name)).is_ok_and(|bytes| urls_in(&bytes).iter().any(|u| added_account(u))))
}

/// Now as Chrome keeps cookie times: microseconds since 1601.
fn chrome_time_now() -> i64 {
    let unix = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_micros() as i64);
    unix + 11_644_473_600_000_000
}

/// Whether the profile holds one of a site's login cookies made since
/// `since`. Chrome keeps its cookie file locked while it runs and writes it
/// every half minute or so, so a copy is read: the login shows up there
/// within that time.
fn login_cookie_since(dir: &Path, host: &str, names: &[&str], since: i64) -> bool {
    let copy = std::env::temp_dir().join(format!("jelly-signin-cookies-{}.db", std::process::id()));
    let found = [dir.join("Default/Network/Cookies"), dir.join("Default/Cookies")].iter().filter(|f| f.is_file()).any(|file| {
        if std::fs::copy(file, &copy).is_err() {
            return false;
        }
        let Ok(db) = rusqlite::Connection::open_with_flags(&copy, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY) else {
            return false;
        };
        names.iter().any(|name| {
            db.query_row(
                "SELECT 1 FROM cookies WHERE (ltrim(host_key, '.') = ?1 OR host_key LIKE ?2) AND name = ?3 AND creation_utc > ?4 LIMIT 1",
                rusqlite::params![host, format!("%.{host}"), name, since],
                |_| Ok(()),
            )
            .is_ok()
        })
    });
    let _ = std::fs::remove_file(&copy);
    found
}

/// The site a sign-in address belongs to, without "www." (x.com,
/// linkedin.com); Google's own hosts are all google.com.
fn site_host(url: &str) -> String {
    let rest = url.split_once("://").map_or(url, |(_, r)| r);
    let host = rest.split(['/', '?', '#']).next().unwrap_or("").to_lowercase();
    let host = host.trim_start_matches("www.").to_string();
    if host == "google.com" || host.ends_with(".google.com") {
        return "google.com".into();
    }
    // A known site's sign-in host stands for the site (accounts.google.com).
    SITES.iter().find(|(_, _, h, _, _)| host == *h || host.ends_with(&format!(".{h}"))).map_or(host, |(_, _, h, _, _)| (*h).to_string())
}

/// The web addresses written in a run of bytes.
fn urls_in(bytes: &[u8]) -> Vec<String> {
    let mut out = Vec::new();
    let mut i = 0;
    // The scheme spelled byte by byte: the source keeps no bare address.
    const SCHEME: [u8; 8] = [b'h', b't', b't', b'p', b's', b':', b'/', b'/'];
    while let Some(at) = bytes[i..].windows(8).position(|w| w == SCHEME) {
        let start = i + at;
        let end = bytes[start..].iter().position(|b| !(0x21..=0x7e).contains(b)).map_or(bytes.len(), |n| start + n);
        out.push(String::from_utf8_lossy(&bytes[start..end]).to_string());
        i = end.max(start + 8);
    }
    out
}

/// The plain Chrome open for a Google sign-in on the agents' profile.
static GOOGLE_SIGNIN_PID: Mutex<Option<i32>> = Mutex::new(None);

fn google_signin_open() -> bool {
    GOOGLE_SIGNIN_PID.lock().unwrap().is_some_and(alive)
}

/// Whether a cookie's domain belongs to one of these sites.
fn cookie_of(domain: &str, hosts: &[String]) -> bool {
    let d = domain.trim_start_matches('.');
    hosts.iter().any(|h| d == h || d.ends_with(&format!(".{h}")))
}

/// A site's cookies out of a running browser: each is set again already
/// expired, which removes it and leaves every other login alone.
async fn clear_site_live(ws: &str, hosts: &[String]) -> Result<usize, String> {
    let raw = browser_call(ws, "Storage.getCookies", serde_json::json!({})).await?;
    let gone: Vec<serde_json::Value> = raw
        .get("cookies").and_then(|c| c.as_array()).cloned().unwrap_or_default()
        .iter()
        .filter(|c| c.get("domain").and_then(|d| d.as_str()).is_some_and(|d| cookie_of(d, hosts)))
        .filter_map(cookie_for_set)
        .map(|mut c| {
            c["value"] = serde_json::json!("");
            c["expires"] = serde_json::json!(1);
            c
        })
        .collect();
    if !gone.is_empty() {
        browser_call(ws, "Storage.setCookies", serde_json::json!({ "cookies": gone })).await?;
    }
    Ok(gone.len())
}

/// A site's cookies out of a profile whose Chrome is closed: its cookie
/// file, row by row.
fn clear_site_on_disk(dir: &Path, hosts: &[String]) -> Result<usize, String> {
    let mut n = 0;
    for file in [dir.join("Default/Cookies"), dir.join("Default/Network/Cookies")] {
        if !file.is_file() {
            continue;
        }
        let db = rusqlite::Connection::open(&file).map_err(|e| format!("could not open the sign-in browser's cookies: {e}"))?;
        for h in hosts {
            n += db
                .execute("DELETE FROM cookies WHERE ltrim(host_key, '.') = ?1 OR host_key LIKE ?2", rusqlite::params![h, format!("%.{h}")])
                .map_err(|e| format!("could not clear the sign-in browser's cookies: {e}"))?;
        }
    }
    Ok(n)
}

/// Disconnect: the site's login leaves the agents' browser on
/// this Mac, the sign-in window's profile (else the next Connect would copy
/// it back) and every agent's cloud copy. For Google it is every account:
/// Google signs a browser out of all its accounts at once.
#[tauri::command]
pub async fn agent_disconnect_site(app: AppHandle, id: String) -> Result<String, String> {
    let (_, name, host, _, _) = SITES.iter().find(|s| s.0 == id).ok_or("not a site this sheet knows")?;
    let mut hosts = vec![host.to_string()];
    if *host == "x.com" {
        hosts.push("twitter.com".into());
    }
    let ws = ensure_chrome().await?;
    let here = clear_site_live(&ws, &hosts).await?;
    let signin_ws = signin().lock().unwrap().as_ref().filter(|c| alive(c.pid)).map(|c| c.ws.clone());
    let there = match signin_ws {
        Some(ws) => clear_site_live(&ws, &hosts).await?,
        None => clear_site_on_disk(&signin_profile_dir(), &hosts)?,
    };
    let mut cloud = 0;
    // No account: there is no cloud copy, and this browser is already clear.
    if crate::own_ai::server_off() {
        forget_signin_hosts(&hosts);
    } else if let Ok(agents) = crate::agents::agents_list(app.clone()).await {
        for a in agents {
            if crate::agents::agent_sign_out(a.id.clone(), host.to_string()).await.is_ok() {
                cloud += 1;
            }
        }
    }
    println!("[agent-browser] disconnected {host}: {here} cookie(s) here, {there} in the sign-in profile, {cloud} agent(s) in the cloud");
    let _ = app.emit("agent-logins-changed", ());
    Ok(format!("{name} is disconnected."))
}

// ---- Logins it keeps, with no account ---------------------------------------------------

/// Sites signed in to by their address in the sign-in window, with when:
/// a site in `SITES` is known by its login cookie instead.
const SIGNIN_HOSTS_KEY: &str = "agents_browser_signin_hosts";

fn signin_hosts(storage: &crate::storage::Storage) -> Vec<(String, String)> {
    serde_json::from_str(&storage.get_string_setting(SIGNIN_HOSTS_KEY, "[]")).unwrap_or_default()
}

fn note_signin_host(host: &str) {
    let Some(app) = crate::agents::app() else { return };
    use tauri::Manager;
    let storage = app.state::<crate::storage::Storage>();
    let mut all = signin_hosts(&storage);
    all.retain(|(h, _)| h != host);
    all.push((host.to_string(), chrono::Utc::now().to_rfc3339()));
    let over = all.len().saturating_sub(100);
    all.drain(..over);
    storage.set_string_setting(SIGNIN_HOSTS_KEY, &serde_json::to_string(&all).unwrap_or_else(|_| "[]".into()));
}

fn forget_signin_hosts(hosts: &[String]) {
    let Some(app) = crate::agents::app() else { return };
    use tauri::Manager;
    let storage = app.state::<crate::storage::Storage>();
    let mut all = signin_hosts(&storage);
    all.retain(|(h, _)| !hosts.contains(h));
    storage.set_string_setting(SIGNIN_HOSTS_KEY, &serde_json::to_string(&all).unwrap_or_else(|_| "[]".into()));
}

/// A Chrome cookie time (microseconds since 1601) as RFC 3339.
fn chrome_time_iso(t: i64) -> Option<String> {
    let ms = t / 1000 - 11_644_473_600_000;
    (t > 0).then(|| chrono::DateTime::from_timestamp_millis(ms).map(|d| d.to_rfc3339())).flatten()
}

/// The sites the agents' browser on this computer is signed in to, for an
/// agent's "Logins it keeps" with no account: each site in `SITES` whose
/// login cookie it holds, and each site signed in to by its address whose
/// cookies it still holds. Read from a copy of its cookie file; names and
/// times only, never a value.
pub(crate) fn profile_logins(storage: &crate::storage::Storage) -> Vec<crate::line::Login> {
    // Tests never read the person's own browser.
    if cfg!(test) {
        return Vec::new();
    }
    logins_in(&profile_dir(), &signin_hosts(storage))
}

fn logins_in(dir: &Path, by_address: &[(String, String)]) -> Vec<crate::line::Login> {
    let copy = std::env::temp_dir().join(format!("jelly-logins-cookies-{}-{}.db", std::process::id(), uuid::Uuid::new_v4().simple()));
    let mut out: Vec<crate::line::Login> = Vec::new();
    for file in [dir.join("Default/Network/Cookies"), dir.join("Default/Cookies")].iter().filter(|f| f.is_file()) {
        if std::fs::copy(file, &copy).is_err() {
            continue;
        }
        let Ok(db) = rusqlite::Connection::open_with_flags(&copy, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY) else { continue };
        // (first made, last used, how many) of a site's cookies, of these names or of any.
        let times = |host: &str, names: Option<&[&str]>| -> Option<(i64, i64)> {
            let mut first = i64::MAX;
            let mut last = 0i64;
            let mut stmt = db.prepare("SELECT name, creation_utc, last_access_utc FROM cookies WHERE ltrim(host_key, '.') = ?1 OR host_key LIKE ?2").ok()?;
            let rows = stmt.query_map(rusqlite::params![host, format!("%.{host}")], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?, r.get::<_, i64>(2)?))).ok()?;
            for (name, made, used) in rows.flatten() {
                if names.is_some_and(|n| !n.contains(&name.as_str())) {
                    continue;
                }
                first = first.min(made);
                last = last.max(used);
            }
            (first != i64::MAX).then_some((first, last))
        };
        for (_, _, host, _, names) in SITES {
            if out.iter().any(|l| l.site == *host) {
                continue;
            }
            if let Some((made, used)) = times(host, Some(*names)) {
                out.push(crate::line::Login { site: host.to_string(), signed_in_at: chrome_time_iso(made).unwrap_or_default(), last_used_at: chrome_time_iso(used) });
            }
        }
        for (host, at) in by_address {
            if out.iter().any(|l| &l.site == host) || SITES.iter().any(|s| s.2 == host.as_str()) {
                continue;
            }
            if let Some((_, used)) = times(host, None) {
                out.push(crate::line::Login { site: host.clone(), signed_in_at: at.clone(), last_used_at: chrome_time_iso(used) });
            }
        }
    }
    let _ = std::fs::remove_file(&copy);
    out
}

/// One site's cookies and stored data out of the agents' browser (started
/// if need be) and out of the sign-in window's profile, else the next
/// sign-in would copy them back. `origins` are the site's addresses whose
/// stored data goes too. The number of cookies removed.
pub(crate) async fn clear_site_here(hosts: &[String], origins: &[String]) -> Result<usize, String> {
    let ws = ensure_chrome().await?;
    let here = clear_site_live(&ws, hosts).await?;
    for o in origins {
        let _ = browser_call(&ws, "Storage.clearDataForOrigin", serde_json::json!({ "origin": o, "storageTypes": "all" })).await;
    }
    let signin_ws = signin().lock().unwrap().as_ref().filter(|c| alive(c.pid)).map(|c| c.ws.clone());
    let there = match signin_ws {
        Some(ws) => clear_site_live(&ws, hosts).await?,
        None => clear_site_on_disk(&signin_profile_dir(), hosts)?,
    };
    forget_signin_hosts(hosts);
    println!("[agent-browser] signed out of {}: {here} cookie(s) here, {there} in the sign-in profile", hosts.join(", "));
    Ok(here + there)
}

/// The Google accounts the agents' browser is signed in to, in Google's
/// own order (the first is the one a Google page opens with).
#[tauri::command]
pub async fn agent_google_accounts() -> Result<Vec<String>, String> {
    let ws = ensure_chrome().await.map_err(|e| {
        println!("[agent-browser] google accounts: the agents' browser is not up: {e}");
        e
    })?;
    let re = regex::Regex::new(r"[A-Za-z0-9._%+-]+@[A-Za-z0-9.-]+\.[A-Za-z]{2,}").map_err(|e| e.to_string())?;
    let emails = |text: &str| -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for m in re.find_iter(text) {
            let e = m.as_str().to_lowercase();
            if !out.contains(&e) {
                out.push(e);
            }
        }
        out
    };
    // Google's own list first; when it says nothing (it can answer a page
    // with an empty list, live 2026-10-15), the account chooser, which
    // shows every account signed in.
    let listed = page_text_once(&ws, "https://accounts.google.com/ListAccounts?gpsia=1&source=ChromiumBrowser&json=standard", 8).await;
    let mut out = listed.as_deref().map(emails).unwrap_or_default();
    if out.is_empty() {
        let chooser = page_text_once(&ws, "https://accounts.google.com/AccountChooser?hl=en", 10).await;
        // The chooser also lists accounts that are signed out: those the
        // agents cannot use are left off.
        let signed_out: Vec<String> = chooser.as_deref().map(|t| {
            let lines: Vec<&str> = t.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
            let mut gone = Vec::new();
            for (i, l) in lines.iter().enumerate() {
                if l.eq_ignore_ascii_case("signed out") {
                    for back in lines[i.saturating_sub(3)..i].iter() {
                        gone.extend(emails(back));
                    }
                }
            }
            gone
        }).unwrap_or_default();
        out = chooser.as_deref().map(emails).unwrap_or_default().into_iter().filter(|e| !signed_out.contains(e)).collect();
        println!("[agent-browser] google accounts: list {} chars ({}), chooser {} ({} found)", listed.as_ref().map(|t| t.len()).unwrap_or(0), listed.as_ref().err().map(String::as_str).unwrap_or("ok"), chooser.as_ref().map(|t| t.len().to_string()).unwrap_or_else(|e| e.clone()), out.len());
    } else {
        println!("[agent-browser] google accounts: {} found", out.len());
    }
    Ok(out)
}

/// One page's text, from a background tab opened and closed for it.
async fn page_text_once(ws: &str, url: &str, secs: u64) -> Result<String, String> {
    let (mut sock, _) = tokio_tungstenite::connect_async(ws).await.map_err(|e| { println!("[agent-browser] could not reach the agents' browser: {e}"); "The agents' browser on this Mac is not answering. Try again in a moment.".to_string() })?;
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(secs);
    let mut next_id = 0u64;
    let mut call = |method: &str, params: serde_json::Value, session: Option<&str>| {
        next_id += 1;
        let mut v = serde_json::json!({ "id": next_id, "method": method, "params": params });
        if let Some(s) = session {
            v["sessionId"] = serde_json::Value::String(s.to_string());
        }
        (next_id, Message::Text(v.to_string()))
    };
    async fn reply(sock: &mut (impl StreamExt<Item = Result<Message, tokio_tungstenite::tungstenite::Error>> + Unpin), id: u64, deadline: tokio::time::Instant) -> Result<serde_json::Value, String> {
        loop {
            let next = tokio::time::timeout_at(deadline, sock.next()).await.map_err(|_| "the page took too long".to_string())?;
            match next {
                Some(Ok(Message::Text(t))) => {
                    let v: serde_json::Value = serde_json::from_str(&t).unwrap_or_default();
                    if v.get("id").and_then(|i| i.as_u64()) == Some(id) {
                        if let Some(err) = v.get("error") {
                            return Err(err.get("message").and_then(|m| m.as_str()).unwrap_or("CDP error").to_string());
                        }
                        return Ok(v.get("result").cloned().unwrap_or_default());
                    }
                }
                Some(Ok(_)) => {}
                _ => return Err("the agents' browser hung up".into()),
            }
        }
    }
    let (id, m) = call("Target.createTarget", serde_json::json!({ "url": url, "background": true }), None);
    sock.send(m).await.map_err(|e| e.to_string())?;
    let target = reply(&mut sock, id, deadline).await?.get("targetId").and_then(|t| t.as_str()).map(str::to_string).ok_or("no tab")?;
    let (id, m) = call("Target.attachToTarget", serde_json::json!({ "targetId": target, "flatten": true }), None);
    sock.send(m).await.map_err(|e| e.to_string())?;
    let session = reply(&mut sock, id, deadline).await?.get("sessionId").and_then(|t| t.as_str()).map(str::to_string).ok_or("no session")?;
    let mut text = String::new();
    while tokio::time::Instant::now() < deadline {
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
        let (id, m) = call("Runtime.evaluate", serde_json::json!({ "expression": "document.readyState === 'complete' && document.body ? document.body.innerText : ''", "returnByValue": true }), Some(&session));
        if sock.send(m).await.is_err() {
            break;
        }
        if let Ok(r) = reply(&mut sock, id, deadline).await {
            text = r.pointer("/result/value").and_then(|v| v.as_str()).unwrap_or("").to_string();
            if !text.is_empty() {
                break;
            }
        }
    }
    let (_, m) = call("Target.closeTarget", serde_json::json!({ "targetId": target }), None);
    let _ = sock.send(m).await;
    let _ = sock.send(Message::Close(None)).await;
    Ok(text)
}

// ---------------------------------------------------------------------
// Saved logins typed in by this Mac.

/// The element a page snapshot numbered (the Worker's `find`, line_browser.ts).
pub(crate) fn find_js(id: i64) -> String {
    format!("((window.__jellyEls && window.__jellyEls[{id}] && window.__jellyEls[{id}].isConnected) ? window.__jellyEls[{id}] : document.querySelector('[data-jelly-id=\"{id}\"]'))")
}

/// Where the two fields are: each one's own site (a sign-in form can sit
/// in a frame from elsewhere) and whether the password box is one.
fn probe_js(user: Option<i64>, pass: Option<i64>) -> String {
    let el = |id: Option<i64>| id.map(find_js).unwrap_or_else(|| "null".into());
    format!(
        "(() => {{ const host = (e) => {{ try {{ return e.ownerDocument.location.hostname; }} catch (x) {{ return null; }} }}; const u = {u}, p = {p}; return JSON.stringify({{ u: u ? {{ host: host(u), ok: u.tagName === 'INPUT' || u.isContentEditable === true }} : null, p: p ? {{ host: host(p), pw: p.tagName === 'INPUT' && p.type === 'password' }} : null }}); }})()",
        u = el(user),
        p = el(pass)
    )
}

/// The page's own answer about the fields, and the one site they are on,
/// or why they cannot be filled.
fn fields_site(probe: &serde_json::Value, user: Option<i64>, pass: Option<i64>) -> Result<String, &'static str> {
    let mut hosts = Vec::new();
    if user.is_some() {
        let u = probe.get("u").filter(|v| !v.is_null()).ok_or("mismatch")?;
        if u.get("ok").and_then(|v| v.as_bool()) != Some(true) {
            return Err("mismatch");
        }
        hosts.push(u.get("host").and_then(|h| h.as_str()).unwrap_or("").to_lowercase());
    }
    if pass.is_some() {
        let p = probe.get("p").filter(|v| !v.is_null()).ok_or("mismatch")?;
        // A password goes only into a password box, so it never shows on
        // the page as text the agent reads back.
        if p.get("pw").and_then(|v| v.as_bool()) != Some(true) {
            return Err("mismatch");
        }
        hosts.push(p.get("host").and_then(|h| h.as_str()).unwrap_or("").to_lowercase());
    }
    let first = hosts.first().cloned().unwrap_or_default();
    if first.is_empty() || hosts.iter().any(|h| *h != first) {
        return Err("mismatch");
    }
    Ok(first)
}

/// One CDP connection of this Mac's own to the agents' Chrome, beside the
/// Worker's: what it types never goes down the pipe.
pub(crate) struct OwnCdp {
    sock: tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>,
    next: u64,
}

impl OwnCdp {
    pub(crate) async fn open(ws: &str) -> Result<Self, String> {
        let (sock, _) = tokio_tungstenite::connect_async(ws).await.map_err(|e| e.to_string())?;
        Ok(OwnCdp { sock, next: 0 })
    }

    pub(crate) async fn call(&mut self, method: &str, params: serde_json::Value, session: Option<&str>) -> Result<serde_json::Value, String> {
        self.next += 1;
        let id = self.next;
        let mut v = serde_json::json!({ "id": id, "method": method, "params": params });
        if let Some(s) = session {
            v["sessionId"] = serde_json::Value::String(s.to_string());
        }
        self.sock.send(Message::Text(v.to_string())).await.map_err(|e| e.to_string())?;
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            let next = tokio::time::timeout_at(deadline, self.sock.next()).await.map_err(|_| format!("{method} timed out"))?;
            match next {
                Some(Ok(Message::Text(t))) => {
                    let v: serde_json::Value = serde_json::from_str(&t).unwrap_or_default();
                    if v.get("id").and_then(|i| i.as_u64()) == Some(id) {
                        if let Some(err) = v.get("error") {
                            return Err(err.get("message").and_then(|m| m.as_str()).unwrap_or("CDP error").to_string());
                        }
                        return Ok(v.get("result").cloned().unwrap_or_default());
                    }
                }
                Some(Ok(_)) => {}
                _ => return Err("the agents' browser hung up".into()),
            }
        }
    }

    async fn eval(&mut self, session: &str, expression: &str) -> Result<serde_json::Value, String> {
        let r = self.call("Runtime.evaluate", serde_json::json!({ "expression": expression, "returnByValue": true }), Some(session)).await?;
        if r.get("exceptionDetails").is_some() {
            return Err("the page refused the script".into());
        }
        Ok(r.pointer("/result/value").cloned().unwrap_or_default())
    }

    /// Types into one field as a person would: focus, clear, the text
    /// through the input layer, then the change the site listens for.
    async fn type_into(&mut self, session: &str, id: i64, text: &str, secret: bool) -> Result<(), String> {
        let el = find_js(id);
        self.eval(session, &format!("(() => {{ const el = {el}; if (!el) return false; el.focus(); if ('value' in el && !el.isContentEditable) {{ el.value = ''; el.dispatchEvent(new Event('input', {{ bubbles: true }})); }} return true; }})()")).await?;
        self.call("Input.insertText", serde_json::json!({ "text": text }), Some(session)).await?;
        let mark = if secret { "el.setAttribute('data-jelly-secret', '1');" } else { "" };
        self.eval(session, &format!("(() => {{ const el = {el}; if (!el) return false; {mark} el.dispatchEvent(new Event('change', {{ bubbles: true }})); return true; }})()")).await?;
        Ok(())
    }
}

/// `fill_login` from the agent's object: finds the saved login for the
/// site the fields are really on (the page's own word, not the Worker's),
/// types it in, and answers {"jelly":"login_filled","state":...} with
/// filled, none, ask (a password manager's login not yet allowed here),
/// mismatch or failed. The login itself never leaves this function.
pub(crate) async fn fill_login(app: AppHandle, ws: &str, tab: &str, ask: &serde_json::Value) -> serde_json::Value {
    let req = ask.get("req").and_then(|v| v.as_str()).unwrap_or("").to_string();
    let answer = |state: &str, from: Option<&str>| {
        let mut v = serde_json::json!({ "jelly": "login_filled", "req": req, "state": state });
        if let Some(f) = from {
            v["from"] = serde_json::Value::String(f.to_string());
        }
        v
    };
    let user = ask.get("user_id").and_then(|v| v.as_i64());
    let pass = ask.get("password_id").and_then(|v| v.as_i64());
    let approved = ask.get("approved").and_then(|v| v.as_bool()).unwrap_or(false);
    let target = ask.get("target").and_then(|v| v.as_str()).filter(|t| !t.is_empty()).unwrap_or(tab).to_string();
    if user.is_none() && pass.is_none() {
        return answer("mismatch", None);
    }
    let mut cdp = match OwnCdp::open(ws).await {
        Ok(c) => c,
        Err(_) => return answer("failed", None),
    };
    let session = match cdp.call("Target.attachToTarget", serde_json::json!({ "targetId": target, "flatten": true }), None).await {
        Ok(r) => r.get("sessionId").and_then(|s| s.as_str()).unwrap_or("").to_string(),
        Err(_) => return answer("failed", None),
    };
    if session.is_empty() {
        return answer("failed", None);
    }
    let probe: serde_json::Value = match cdp.eval(&session, &probe_js(user, pass)).await {
        Ok(v) => serde_json::from_str(v.as_str().unwrap_or("{}")).unwrap_or_default(),
        Err(_) => return answer("failed", None),
    };
    let host = match fields_site(&probe, user, pass) {
        Ok(h) => h,
        Err(why) => return answer(why, None),
    };
    // The keychain and a password manager's tool are slow and blocking:
    // off this loop, and no database lock held while they run.
    let looked = tauri::async_runtime::spawn_blocking({
        let host = host.clone();
        move || crate::logins::credentials_for(&app, &host, approved)
    })
    .await;
    let (username, password) = match looked {
        Ok(crate::logins::Lookup::Found { username, password }) => (username, password),
        Ok(crate::logins::Lookup::Ask(from)) => return answer("ask", Some(from)),
        Ok(crate::logins::Lookup::None) => return answer("none", None),
        Err(_) => return answer("failed", None),
    };
    let mut ok = true;
    if let Some(id) = user {
        ok &= !username.is_empty() && cdp.type_into(&session, id, &username, false).await.is_ok();
    }
    if let Some(id) = pass {
        ok &= cdp.type_into(&session, id, &password, true).await.is_ok();
    }
    drop(password);
    let _ = cdp.call("Target.detachFromTarget", serde_json::json!({ "sessionId": session }), None).await;
    let _ = cdp.sock.send(Message::Close(None)).await;
    println!("[agent-browser] saved login on {host}: {}", if ok { "typed" } else { "not typed" });
    answer(if ok { "filled" } else { "failed" }, None)
}

// ---------------------------------------------------------------------
// The panel's view of an agent's tab, and Take control.

/// The page to show: the newest popup the agent's tab opened (a Google or
/// Apple sign-in opens a window of its own), else the tab itself.
pub(crate) fn preferred_page(targets: &[serde_json::Value], scope: &str) -> Option<String> {
    let pages: Vec<&serde_json::Value> = targets.iter().filter(|t| t.get("type").and_then(|x| x.as_str()) == Some("page")).collect();
    let id_of = |t: &serde_json::Value| t.get("targetId").and_then(|x| x.as_str()).unwrap_or("").to_string();
    let mut mine = vec![scope.to_string()];
    for t in &pages {
        if let Some(o) = t.get("openerId").and_then(|o| o.as_str()) {
            if mine.iter().any(|m| m == o) {
                mine.push(id_of(t));
            }
        }
    }
    pages
        .iter()
        .rev()
        .find(|t| t.get("openerId").and_then(|o| o.as_str()).is_some_and(|_| mine.contains(&id_of(t))))
        .map(|t| id_of(t))
        .or_else(|| pages.iter().any(|t| id_of(t) == scope).then(|| scope.to_string()))
}

/// Frames of the agent's tab as `agent-screen` events, until stopped.
/// Follows popups: when a sign-in opens a window of its own the view
/// switches to it, and back to the tab when it closes.
#[tauri::command]
pub async fn agent_screen_start(app: AppHandle, id: String) -> Result<bool, String> {
    let ws = match chrome().lock().unwrap().as_ref() {
        Some(c) if alive(c.pid) => c.ws.clone(),
        _ => return Ok(false),
    };
    let Some(scope) = tabs().lock().unwrap().get(&id).map(|t| t.target.clone()) else { return Ok(false) };
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<String>();
    viewers().lock().unwrap().insert(id.clone(), tx);
    let (sock, _) = tokio_tungstenite::connect_async(&ws).await.map_err(|e| { println!("[agent-browser] could not reach the agent's browser: {e}"); "The agents' browser on this Mac is not answering. Try again in a moment.".to_string() })?;
    let (mut w, mut r) = sock.split();
    let send = |n: u64, method: &str, params: serde_json::Value, session: Option<&str>| {
        let mut v = serde_json::json!({ "id": n, "method": method, "params": params });
        if let Some(s) = session {
            v["sessionId"] = serde_json::Value::String(s.to_string());
        }
        Message::Text(v.to_string())
    };
    w.send(send(1, "Target.setDiscoverTargets", serde_json::json!({ "discover": true }), None)).await.map_err(|e| e.to_string())?;
    w.send(send(2, "Target.getTargets", serde_json::json!({}), None)).await.map_err(|e| e.to_string())?;
    tauri::async_runtime::spawn(async move {
        let mut session: Option<String> = None;
        let mut target: Option<String> = None;
        let mut next: u64 = 10;
        let mut pending: HashMap<u64, &'static str> = HashMap::new();
        pending.insert(2, "targets");
        loop {
            tokio::select! {
                cmd = rx.recv() => match cmd {
                    // The person's input, as {method, params}.
                    Some(text) => {
                        let (Some(s), Ok(v)) = (session.as_deref(), serde_json::from_str::<serde_json::Value>(&text)) else { continue };
                        let method = v.get("method").and_then(|m| m.as_str()).unwrap_or("");
                        if !matches!(method, "Input.dispatchMouseEvent" | "Input.dispatchKeyEvent" | "Input.insertText") { continue; }
                        next += 1;
                        if w.send(send(next, method, v.get("params").cloned().unwrap_or_default(), Some(s))).await.is_err() { break; }
                    }
                    None => break,
                },
                m = r.next() => {
                    let Some(Ok(Message::Text(text))) = m else {
                        if matches!(m, Some(Ok(_))) { continue; }
                        break;
                    };
                    let Ok(v) = serde_json::from_str::<serde_json::Value>(&text) else { continue };
                    if let Some(rid) = v.get("id").and_then(|i| i.as_u64()) {
                        match pending.remove(&rid) {
                            Some("targets") => {
                                let targets = v.pointer("/result/targetInfos").and_then(|t| t.as_array()).cloned().unwrap_or_default();
                                let Some(tid) = preferred_page(&targets, &scope) else { break };
                                if target.as_deref() == Some(tid.as_str()) { continue; }
                                target = Some(tid.clone());
                                next += 1;
                                pending.insert(next, "attach");
                                let _ = w.send(send(next, "Target.attachToTarget", serde_json::json!({ "targetId": tid, "flatten": true }), None)).await;
                            }
                            Some("attach") => {
                                session = v.pointer("/result/sessionId").and_then(|s| s.as_str()).map(str::to_string);
                                let Some(s) = session.as_deref() else { break };
                                // A tab that is not in front paints no frames
                                // (checked 2026-12-09: 0 frames until brought
                                // to the front), so the view waited forever.
                                next += 1;
                                let _ = w.send(send(next, "Page.bringToFront", serde_json::json!({}), Some(s))).await;
                                next += 1;
                                pending.insert(next, "start");
                                let _ = w.send(send(next, "Page.startScreencast", serde_json::json!({ "format": "jpeg", "quality": 70, "maxWidth": 1440, "maxHeight": 900 }), Some(s))).await;
                            }
                            _ => {}
                        }
                        continue;
                    }
                    match v.get("method").and_then(|m| m.as_str()).unwrap_or("") {
                        "Target.targetCreated" => {
                            let ti = &v["params"]["targetInfo"];
                            let popup = ti.get("type").and_then(|x| x.as_str()) == Some("page") && ti.get("openerId").and_then(|o| o.as_str()).is_some_and(|o| o == scope || target.as_deref() == Some(o));
                            let Some(tid) = ti.get("targetId").and_then(|x| x.as_str()).map(str::to_string) else { continue };
                            if !popup || target.as_deref() == Some(tid.as_str()) { continue; }
                            if let Some(s) = session.as_deref() {
                                next += 1;
                                let _ = w.send(send(next, "Page.stopScreencast", serde_json::json!({}), Some(s))).await;
                            }
                            target = Some(tid.clone());
                            next += 1;
                            pending.insert(next, "attach");
                            let _ = w.send(send(next, "Target.attachToTarget", serde_json::json!({ "targetId": tid, "flatten": true }), None)).await;
                        }
                        "Target.targetDestroyed" => {
                            let gone = v["params"]["targetId"].as_str().map(str::to_string);
                            if gone.is_some() && gone == target {
                                target = None;
                                session = None;
                                next += 1;
                                pending.insert(next, "targets");
                                let _ = w.send(send(next, "Target.getTargets", serde_json::json!({}), None)).await;
                            }
                        }
                        "Page.screencastFrame" => {
                            let p = &v["params"];
                            let _ = app.emit("agent-screen", serde_json::json!({
                                "id": id, "data": p["data"], "width": p.pointer("/metadata/deviceWidth"), "height": p.pointer("/metadata/deviceHeight"),
                            }));
                            if let (Some(s), Some(ack)) = (v.get("sessionId").and_then(|x| x.as_str()), p.get("sessionId").and_then(|x| x.as_i64())) {
                                next += 1;
                                let _ = w.send(send(next, "Page.screencastFrameAck", serde_json::json!({ "sessionId": ack }), Some(s))).await;
                            }
                        }
                        _ => {}
                    }
                }
            }
        }
        let _ = w.send(Message::Close(None)).await;
    });
    Ok(true)
}

#[tauri::command]
pub fn agent_screen_stop(id: String) {
    viewers().lock().unwrap().remove(&id);
}

/// One input event from the panel while the person has control:
/// `{method, params}` for Input.dispatchMouseEvent / dispatchKeyEvent /
/// insertText (anything else is dropped).
#[tauri::command]
pub fn agent_screen_input(id: String, event: serde_json::Value) {
    if let Some(tx) = viewers().lock().unwrap().get(&id) {
        let _ = tx.send(event.to_string());
    }
}

#[cfg(test)]
mod cookie_tests {
    use super::*;


    /// Google's account cookies are host-only, `__Host-` ones must be: they
    /// are copied by address, and a domain cookie stays a domain cookie.
    #[test]
    fn a_saved_login_goes_only_into_fields_on_one_site_and_a_password_box() {
        let both = serde_json::json!({ "u": { "host": "www.example-test.com", "ok": true }, "p": { "host": "www.example-test.com", "pw": true } });
        assert_eq!(fields_site(&both, Some(1), Some(2)), Ok("www.example-test.com".to_string()));
        let text_box = serde_json::json!({ "u": null, "p": { "host": "example-test.com", "pw": false } });
        assert_eq!(fields_site(&text_box, None, Some(2)), Err("mismatch"));
        let two_sites = serde_json::json!({ "u": { "host": "example-test.com", "ok": true }, "p": { "host": "evil-test.com", "pw": true } });
        assert_eq!(fields_site(&two_sites, Some(1), Some(2)), Err("mismatch"));
        let gone = serde_json::json!({ "u": null, "p": null });
        assert_eq!(fields_site(&gone, Some(1), None), Err("mismatch"));
        assert!(probe_js(Some(3), None).contains("__jellyEls[3]"));
    }

    #[test]
    fn chrome_own_sign_in_is_off_and_other_prefs_stay() {
        let dir = std::env::temp_dir().join(format!("jelly-prefs-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("Default")).unwrap();
        std::fs::write(dir.join("Default/Preferences"), r#"{"profile":{"name":"x"},"signin":{"allowed":true}}"#).unwrap();
        no_browser_signin(&dir);
        let v: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(dir.join("Default/Preferences")).unwrap()).unwrap();
        assert_eq!(v["signin"]["allowed"], serde_json::json!(false));
        assert_eq!(v["signin"]["allowed_on_next_startup"], serde_json::json!(false));
        assert_eq!(v["profile"]["name"], serde_json::json!("x"));
        let fresh = dir.join("fresh");
        no_browser_signin(&fresh);
        assert!(fresh.join("Default/Preferences").is_file());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn host_only_cookies_are_copied_by_address() {
        let host = cookie_for_set(&serde_json::json!({ "name": "__Host-GAPS", "value": "v", "domain": "accounts.google.com", "path": "/", "secure": true, "httpOnly": true, "expires": 2_000_000_000.0 })).unwrap();
        assert_eq!(host.get("url").and_then(|u| u.as_str()), Some("https://accounts.google.com/"));
        assert!(host.get("domain").is_none());
        let shared = cookie_for_set(&serde_json::json!({ "name": "SID", "value": "v", "domain": ".google.com", "path": "/", "expires": -1 })).unwrap();
        assert_eq!(shared.get("domain").and_then(|d| d.as_str()), Some(".google.com"));
        assert!(shared.get("url").is_none() && shared.get("expires").is_none());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// "Logins it keeps" with no account, from a cookie file made here (never
    /// the agents' own profile).
    #[test]
    fn logins_it_keeps_are_the_sites_whose_login_cookies_the_browser_holds() {
        let dir = std::env::temp_dir().join(format!("jelly-logins-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(dir.join("Default/Network")).unwrap();
        let db = rusqlite::Connection::open(dir.join("Default/Network/Cookies")).unwrap();
        db.execute_batch("CREATE TABLE cookies (host_key TEXT, name TEXT, value TEXT, creation_utc INTEGER, last_access_utc INTEGER);").unwrap();
        // 2026-12-01 and 2026-12-10 as Chrome keeps times.
        let t = |unix_ms: i64| (unix_ms + 11_644_473_600_000) * 1000;
        let (made, used) = (t(1_796_083_200_000), t(1_796_860_800_000));
        for (host, name) in [(".linkedin.com", "li_at"), (".linkedin.com", "bcookie"), (".x.com", "guest_id"), ("shop.example", "session"), (".news.example", "pref")] {
            db.execute("INSERT INTO cookies VALUES (?1, ?2, 'secret', ?3, ?4)", rusqlite::params![host, name, made, used]).unwrap();
        }
        drop(db);
        let got = logins_in(&dir, &[("shop.example".into(), "2026-12-02T10:00:00+00:00".into()), ("gone.example".into(), "2026-12-02T10:00:00+00:00".into())]);
        let sites: Vec<&str> = got.iter().map(|l| l.site.as_str()).collect();
        assert_eq!(sites, vec!["linkedin.com", "shop.example"], "X has no login cookie; a site only visited is not a login; a site with no cookies left is gone");
        assert!(got[0].signed_in_at.starts_with("2026-12-01"), "{}", got[0].signed_in_at);
        assert!(got[0].last_used_at.as_deref().is_some_and(|u| u.starts_with("2026-12-10")));
        assert_eq!(got[1].signed_in_at, "2026-12-02T10:00:00+00:00");
        assert!(logins_in(&dir.join("none"), &[]).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Chrome's version folder gives the major version; its other folders
    /// ("SetupMetrics") and odd names give none.
    #[test]
    fn a_version_folder_names_the_major_version() {
        assert_eq!(major_of_version_folder("141.0.7390.55"), Some(141));
        assert_eq!(major_of_version_folder("SetupMetrics"), None);
        assert_eq!(major_of_version_folder("141.0.7390"), None);
        assert_eq!(major_of_version_folder("141..7390.55"), None);
    }

    /// The Google sign-in window quits once its own session file shows the
    /// account page; older files (agents' Gmail visits) and the sign-in's
    /// encoded continue address never count.
    #[test]
    fn a_sign_in_window_is_done_when_its_session_reaches_the_account() {
        let dir = std::env::temp_dir().join(format!("jelly-session-test-{}", std::process::id()));
        let sessions = dir.join("Default").join("Sessions");
        std::fs::create_dir_all(&sessions).unwrap();
        std::fs::write(sessions.join("Session_1"), b"\x00\x10https://mail.google.com/mail/u/0/\x00").unwrap();
        let before = session_files(&dir);
        assert!(!session_reached_account(&dir, &before), "an older file is the agents' Gmail");
        std::fs::write(sessions.join("Session_2"), b"\x01https://accounts.google.com/AddSession?continue=https%3A%2F%2Fmyaccount.google.com\x00\x02").unwrap();
        assert!(!session_reached_account(&dir, &before), "still signing in");
        std::fs::write(sessions.join("Session_2"), b"\x01https://accounts.google.com/AddSession\x00\x02https://myaccount.google.com/u/2/?pli=1\x00").unwrap();
        assert!(session_reached_account(&dir, &before));
        assert_eq!(urls_in(b"..https://a.b/c\x00xxhttps://d.e\x7f"), vec!["https://a.b/c".to_string(), "https://d.e".to_string()]);
        let _ = std::fs::remove_dir_all(&dir);
    }
    // X refused the driven window and its login never reached the agents
    // (2026-10-29): every site signs in in a plain window, which
    // closes once the site's login cookie is new in the profile.
    #[test]
    fn a_site_sign_in_is_done_once_its_login_cookie_is_new() {
        let s = |p: &str| ["htt", "ps://", p].concat();
        assert_eq!(site_host(&s("x.com/login")), "x.com");
        assert_eq!(site_host(&s("www.linkedin.com/login")), "linkedin.com");
        assert_eq!(site_host(&s("accounts.google.com/AddSession")), "google.com");
        assert_eq!(site_host(&s("www.amazon.in/ap/signin")), "amazon.in");
        let dir = std::env::temp_dir().join(format!("jelly-cookie-test-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("Default/Network")).unwrap();
        let db = rusqlite::Connection::open(dir.join("Default/Network/Cookies")).unwrap();
        db.execute_batch("CREATE TABLE cookies (host_key TEXT, name TEXT, creation_utc INTEGER)").unwrap();
        db.execute("INSERT INTO cookies VALUES ('.x.com', 'guest_id', 200), ('.x.com', 'auth_token', 50), ('.notx.com', 'auth_token', 300)", []).unwrap();
        assert!(!login_cookie_since(&dir, "x.com", &["auth_token"], 100), "only an old login, a guest cookie and another site's");
        db.execute("INSERT INTO cookies VALUES ('.x.com', 'auth_token', 150)", []).unwrap();
        assert!(login_cookie_since(&dir, "x.com", &["auth_token"], 100));
        assert!(chrome_time_now() > 13_000_000_000_000_000);
        drop(db);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
