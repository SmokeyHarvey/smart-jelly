//! Keeping an installed copy current.
//!
//! Smart Jelly ships as a download from the website, never the App Store,
//! so nothing else will ever update it: without this, every reader stays
//! on the build they first installed until they notice and fetch another
//! DMG. So the app checks for itself.
//!
//! The flow is quiet on purpose. A minute after launch, then every half
//! hour and whenever the account menu opens, it asks the Worker for
//! `latest.json`. If a newer version is
//! listed it downloads it in the background, verifies it against the
//! public key compiled into the app (an update not signed with the
//! release key is refused, whatever the server says), and installs it over
//! the current bundle. Nothing changes for the reader until they restart;
//! the window is told `update-ready` and offers a restart, and a later
//! quit-and-reopen picks the new version up anyway.
//!
//! Development builds never check: a debug bundle is not the thing being
//! released, and replacing it would throw away whatever was being tested.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::Duration;

use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager};
use tauri_plugin_updater::UpdaterExt;

/// First check this long after launch. Was a minute, to stay out of
/// startup's way; but the check is also how the server first hears of a
/// copy at all, and a person who opens the app, sees the sign-in screen
/// and quits inside that minute was invisible (2026-10-14).
/// A few seconds is enough for the window to be up.
const FIRST_CHECK: Duration = Duration::from_secs(4);
/// And then this often while the app stays open, which for most readers is
/// all day. Was six hours: a release could go a working day without anyone
/// seeing it. A check is one small JSON fetch.
const EVERY: Duration = Duration::from_secs(30 * 60);
/// Opening the account menu checks too, unless a check ran this recently.
const MENU_FRESH: Duration = Duration::from_secs(5 * 60);

/// Where updating stands, for the account menu (readers
/// saw nothing about updates at all -- only a card once one had finished
/// downloading). `ready` and `notes` keep their old meaning for the card.
#[derive(Clone, Serialize, Default)]
pub struct UpdateState {
    /// The version downloaded and installed, waiting for a restart.
    pub ready: Option<String>,
    /// What changed, as written in the release's notes.
    pub notes: Option<String>,
    /// The version running now.
    pub current: String,
    /// idle | checking | downloading | ready | current | failed
    pub phase: String,
    /// The version being downloaded, while `phase` is downloading.
    pub downloading: Option<String>,
    /// When the last check finished (ms since the epoch), if one has.
    pub checked_at: Option<i64>,
}

#[derive(Default)]
pub struct Updates {
    pub state: Mutex<UpdateState>,
    running: AtomicBool,
}

fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

fn publish(app: &AppHandle, change: impl FnOnce(&mut UpdateState)) {
    let state = {
        let updates = app.state::<Updates>();
        let mut s = updates.state.lock().unwrap();
        change(&mut s);
        s.clone()
    };
    let _ = app.emit("update-status", state);
}

pub fn start(app: &AppHandle) {
    let current = app.package_info().version.to_string();
    app.manage(Updates {
        state: Mutex::new(UpdateState { current, phase: "idle".into(), ..Default::default() }),
        running: AtomicBool::new(false),
    });
    // An open build is someone's own build: our releases are not theirs to
    // install, and it should not call our servers on its own.
    if cfg!(debug_assertions) || crate::own_ai::open_build() {
        return;
    }
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(FIRST_CHECK).await;
        loop {
            check_once(&app).await;
            tokio::time::sleep(EVERY).await;
        }
    });
}

/// One check. Every failure is logged and shown as "failed" in the menu,
/// and otherwise ignored: an offline Mac, a Worker hiccup or a bad download
/// must never disturb the app -- the next check simply tries again. Only
/// one runs at a time.
async fn check_once(app: &AppHandle) {
    let updates = app.state::<Updates>();
    if updates.state.lock().unwrap().ready.is_some() {
        return; // already installed and waiting for a restart
    }
    if updates.running.swap(true, Ordering::SeqCst) {
        return;
    }
    publish(app, |s| s.phase = "checking".into());
    let outcome = check_and_install(app).await;
    updates.running.store(false, Ordering::SeqCst);
    match outcome {
        Ok(Some((version, notes))) => {
            println!("[updater] {version} installed; takes effect on restart");
            publish(app, |s| {
                s.phase = "ready".into();
                s.ready = Some(version.clone());
                s.notes = notes.clone();
                s.downloading = None;
                s.checked_at = Some(now_ms());
            });
            let state = updates.state.lock().unwrap().clone();
            let _ = app.emit("update-ready", state);
        }
        Ok(None) => publish(app, |s| {
            s.phase = "current".into();
            s.downloading = None;
            s.checked_at = Some(now_ms());
        }),
        Err(e) => {
            eprintln!("[updater] {e}");
            publish(app, |s| {
                s.phase = "failed".into();
                s.downloading = None;
                s.checked_at = Some(now_ms());
            });
        }
    }
}

/// The anonymous id this copy sends with its update check, made once on
/// first launch and kept with the app's data. It says nothing about who
/// is at the keyboard; it lets the admin count copies that were opened
/// but never signed in. Deleting the app's data makes
/// a new one -- that is a new copy as far as counting goes.
fn install_id(app: &AppHandle) -> String {
    let storage = app.state::<crate::storage::Storage>();
    let id = storage.get_string_setting("install_id", "");
    if !id.trim().is_empty() {
        return id;
    }
    let id = uuid::Uuid::new_v4().to_string();
    storage.set_string_setting("install_id", &id);
    id
}

async fn check_and_install(app: &AppHandle) -> Result<Option<(String, Option<String>)>, String> {
    // Three headers ride along: which copy, which version, and whether it
    // is signed in -- the one signal the server has of an installed copy
    // before an account exists. No token, no name.
    let signed_in = if crate::backend::session_token().is_some() { "1" } else { "0" };
    let updater = app
        .updater_builder()
        .header("X-Install-Id", install_id(app))
        .and_then(|b| b.header("X-App-Version", app.package_info().version.to_string()))
        .and_then(|b| b.header("X-Signed-In", signed_in))
        // Which system, so a Windows copy is given the Windows release
        // when the two are not the same version (releases.ts).
        .and_then(|b| b.header("X-Os", std::env::consts::OS))
        .map_err(|e| format!("could not set the check's headers: {e}"))?
        .build()
        .map_err(|e| format!("unavailable: {e}"))?;
    let Some(update) = updater.check().await.map_err(|e| format!("check failed: {e}"))? else {
        return Ok(None);
    };
    let version = update.version.clone();
    let notes = update.body.clone();
    println!("[updater] {version} available (running {}), downloading", update.current_version);
    publish(app, |s| {
        s.phase = "downloading".into();
        s.downloading = Some(version.clone());
    });
    update
        .download_and_install(|_, _| {}, || {})
        .await
        .map_err(|e| format!("{version} download/install failed: {e}"))?;
    Ok(Some((version, notes)))
}

/// Where updating stands, for a window that opened after the events.
#[tauri::command]
pub fn update_status(updates: tauri::State<Updates>) -> UpdateState {
    updates.state.lock().unwrap().clone()
}

/// Checks now -- the menu's "Check for updates", and opening the menu when
/// the last check is more than a few minutes old (`if_stale`). Returns at
/// once; progress arrives as `update-status` events.
#[tauri::command]
pub fn check_for_updates(app: AppHandle, if_stale: Option<bool>) -> UpdateState {
    let state = app.state::<Updates>().state.lock().unwrap().clone();
    if cfg!(debug_assertions) || crate::own_ai::open_build() {
        return state;
    }
    let fresh = state.checked_at.is_some_and(|t| now_ms() - t < MENU_FRESH.as_millis() as i64);
    if !(if_stale.unwrap_or(false) && fresh) {
        let app = app.clone();
        tauri::async_runtime::spawn(async move { check_once(&app).await });
    }
    state
}

/// Restarts into the installed update. Only does anything when one is
/// actually waiting, so a stray call cannot restart the app for nothing.
#[tauri::command]
pub fn restart_to_update(app: AppHandle, updates: tauri::State<Updates>) {
    if updates.state.lock().unwrap().ready.is_some() {
        app.restart();
    }
}
