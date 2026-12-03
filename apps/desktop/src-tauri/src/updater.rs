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
//!
//! An open build (`JELLY_ENV=open`) never asks our servers. It updates only
//! when its release build was given its own feed and key
//! (`JELLY_UPDATE_FEED`, `JELLY_UPDATE_PUBKEY`, set by
//! `.github/workflows/open-release.yml` to the GitHub Releases of the
//! repository it was built from); without them it does not update at all
//! (owner, 2026-12-03).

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
    /// idle | checking | available | downloading | ready | current | failed
    pub phase: String,
    /// A newer version found but not downloaded, because "Update
    /// automatically" is off; "Update now" fetches it.
    pub available: Option<String>,
    /// Whether a found update downloads by itself ("Update automatically",
    /// on unless the person turned it off; owner, 2026-12-03).
    pub auto: bool,
    /// The version being downloaded, while `phase` is downloading.
    pub downloading: Option<String>,
    /// When the last check finished (ms since the epoch), if one has.
    pub checked_at: Option<i64>,
    /// Whether this copy can update at all. False only for an open build
    /// with no feed of its own, so the screens hide "Check for updates"
    /// instead of showing a control that does nothing.
    pub enabled: bool,
}

/// The feed and public key an open build's release was given, baked in at
/// build time. Both must be there: a feed without its key could not be
/// trusted, and a key without a feed has nowhere to look.
pub fn open_feed() -> Option<(String, String)> {
    feed_from(option_env!("JELLY_UPDATE_FEED"), option_env!("JELLY_UPDATE_PUBKEY"))
}

fn feed_from(feed: Option<&str>, key: Option<&str>) -> Option<(String, String)> {
    let feed = feed.map(str::trim).filter(|f| !f.is_empty())?;
    let key = key.map(str::trim).filter(|k| !k.is_empty())?;
    Some((feed.to_string(), key.to_string()))
}

/// Where this copy looks for updates, if anywhere.
#[derive(Debug, PartialEq)]
enum Source {
    /// Ours: the address and key in tauri.conf.json, with our headers.
    Ours,
    /// An open build's own feed and key, with no headers of ours.
    Feed { url: String, pubkey: String },
}

fn source(open: bool, feed: Option<(String, String)>) -> Option<Source> {
    match (open, feed) {
        (false, _) => Some(Source::Ours),
        (true, Some((url, pubkey))) => Some(Source::Feed { url, pubkey }),
        (true, None) => None,
    }
}

fn this_source() -> Option<Source> {
    source(crate::own_ai::open_build(), open_feed())
}

/// Checks never run in a development build, nor in an open build with no
/// feed of its own.
fn checks_off() -> bool {
    cfg!(debug_assertions) || this_source().is_none()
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
        state: Mutex::new(UpdateState {
            current,
            phase: "idle".into(),
            enabled: this_source().is_some(),
            auto: auto_on(app),
            ..Default::default()
        }),
        running: AtomicBool::new(false),
    });
    // An open build is someone's own build: our releases are not theirs to
    // install, and it should not call our servers on its own. It checks
    // only its own feed, when its release was given one.
    if checks_off() {
        return;
    }
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(FIRST_CHECK).await;
        loop {
            check_once(&app, auto_on(&app)).await;
            tokio::time::sleep(EVERY).await;
        }
    });
}

/// The database setting behind "Update automatically"; on unless the
/// person turned it off.
const AUTO_KEY: &str = "update_auto";

fn auto_on(app: &AppHandle) -> bool {
    app.try_state::<crate::storage::Storage>().map(|s| s.get_bool_setting(AUTO_KEY, true)).unwrap_or(true)
}

/// What one check came to.
enum Outcome {
    /// Nothing newer.
    Current,
    /// Newer version found and left alone: updating automatically is off.
    Available(String),
    /// Newer version downloaded and installed, waiting for a restart.
    Installed(String, Option<String>),
}

/// One check. With `install` it also downloads and installs what it finds;
/// without, it only says a newer version is there. Every failure is logged
/// and shown as "failed" in the menu, and otherwise ignored: an offline
/// Mac, a Worker hiccup or a bad download must never disturb the app --
/// the next check simply tries again. Only one runs at a time.
async fn check_once(app: &AppHandle, install: bool) {
    let updates = app.state::<Updates>();
    if updates.state.lock().unwrap().ready.is_some() {
        return; // already installed and waiting for a restart
    }
    if updates.running.swap(true, Ordering::SeqCst) {
        return;
    }
    publish(app, |s| s.phase = "checking".into());
    let outcome = check_and_install(app, install).await;
    updates.running.store(false, Ordering::SeqCst);
    match outcome {
        Ok(Outcome::Installed(version, notes)) => {
            println!("[updater] {version} installed; takes effect on restart");
            publish(app, |s| {
                s.phase = "ready".into();
                s.ready = Some(version.clone());
                s.notes = notes.clone();
                s.available = None;
                s.downloading = None;
                s.checked_at = Some(now_ms());
            });
            let state = updates.state.lock().unwrap().clone();
            let _ = app.emit("update-ready", state);
        }
        Ok(Outcome::Available(version)) => publish(app, |s| {
            s.phase = "available".into();
            s.available = Some(version);
            s.downloading = None;
            s.checked_at = Some(now_ms());
        }),
        Ok(Outcome::Current) => publish(app, |s| {
            s.phase = "current".into();
            s.available = None;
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

async fn check_and_install(app: &AppHandle, install: bool) -> Result<Outcome, String> {
    let builder = match this_source() {
        None => return Ok(Outcome::Current),
        // An open build asks only its own feed and trusts only its own key.
        // None of our headers go along: that feed is not ours.
        Some(Source::Feed { url, pubkey }) => {
            let url = url.parse::<tauri::Url>().map_err(|e| format!("bad update feed: {e}"))?;
            app.updater_builder()
                .endpoints(vec![url])
                .map_err(|e| format!("bad update feed: {e}"))?
                .pubkey(pubkey)
        }
        // Three headers ride along: which copy, which version, and whether
        // it is signed in -- the one signal the server has of an installed
        // copy before an account exists. No token, no name.
        Some(Source::Ours) => {
            let signed_in = if crate::backend::session_token().is_some() { "1" } else { "0" };
            app.updater_builder()
                .header("X-Install-Id", install_id(app))
                .and_then(|b| b.header("X-App-Version", app.package_info().version.to_string()))
                .and_then(|b| b.header("X-Signed-In", signed_in))
                // Which system, so a Windows copy is given the Windows release
                // when the two are not the same version (releases.ts).
                .and_then(|b| b.header("X-Os", std::env::consts::OS))
                .map_err(|e| format!("could not set the check's headers: {e}"))?
        }
    };
    let updater = builder.build().map_err(|e| format!("unavailable: {e}"))?;
    let Some(update) = updater.check().await.map_err(|e| format!("check failed: {e}"))? else {
        return Ok(Outcome::Current);
    };
    let version = update.version.clone();
    let notes = update.body.clone();
    if !install {
        println!("[updater] {version} available (running {}), waiting for Update now", update.current_version);
        return Ok(Outcome::Available(version));
    }
    println!("[updater] {version} available (running {}), downloading", update.current_version);
    publish(app, |s| {
        s.phase = "downloading".into();
        s.downloading = Some(version.clone());
    });
    update
        .download_and_install(|_, _| {}, || {})
        .await
        .map_err(|e| format!("{version} download/install failed: {e}"))?;
    Ok(Outcome::Installed(version, notes))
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
    if checks_off() {
        return state;
    }
    let fresh = state.checked_at.is_some_and(|t| now_ms() - t < MENU_FRESH.as_millis() as i64);
    if !(if_stale.unwrap_or(false) && fresh) {
        let app = app.clone();
        tauri::async_runtime::spawn(async move {
            let install = auto_on(&app);
            check_once(&app, install).await
        });
    }
    state
}

/// "Update now": downloads and installs the newer version a check found
/// while updating automatically is off. Returns at once; progress arrives
/// as `update-status` events.
#[tauri::command]
pub fn install_update(app: AppHandle) -> UpdateState {
    let state = app.state::<Updates>().state.lock().unwrap().clone();
    if checks_off() {
        return state;
    }
    let app = app.clone();
    tauri::async_runtime::spawn(async move { check_once(&app, true).await });
    state
}

/// The "Update automatically" switch. Turning it on fetches an update a
/// check already found, as it would have been had the switch been on.
#[tauri::command(async)]
pub fn set_update_auto(app: AppHandle, on: bool) -> UpdateState {
    app.state::<crate::storage::Storage>().set_bool_setting(AUTO_KEY, on);
    publish(&app, |s| s.auto = on);
    let state = app.state::<Updates>().state.lock().unwrap().clone();
    if on && state.available.is_some() && !checks_off() {
        let app = app.clone();
        tauri::async_runtime::spawn(async move { check_once(&app, true).await });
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

#[cfg(test)]
mod tests {
    use super::*;

    fn feed() -> Option<(String, String)> {
        feed_from(Some("https://github.com/someone/fork/releases/latest/download/latest.json"), Some("their-key"))
    }

    #[test]
    fn open_build_without_a_feed_does_not_update() {
        assert_eq!(source(true, None), None);
        assert_eq!(source(true, feed_from(None, None)), None);
        // Half a feed is no feed.
        assert_eq!(source(true, feed_from(Some("https://example.com/latest.json"), Some(""))), None);
        assert_eq!(source(true, feed_from(Some("  "), Some("their-key"))), None);
    }

    #[test]
    fn open_build_with_a_feed_uses_that_feed_and_key() {
        assert_eq!(
            source(true, feed()),
            Some(Source::Feed {
                url: "https://github.com/someone/fork/releases/latest/download/latest.json".into(),
                pubkey: "their-key".into(),
            })
        );
    }

    #[test]
    fn production_is_unchanged() {
        assert_eq!(source(false, None), Some(Source::Ours));
        // A stray feed in a production build changes nothing.
        assert_eq!(source(false, feed()), Some(Source::Ours));
    }
}
