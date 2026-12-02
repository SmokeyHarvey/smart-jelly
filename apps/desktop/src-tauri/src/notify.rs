//! Native macOS notification helper, shared by the capture engine and the
//! privacy guard. Uses Tauri's own notification plugin (real
//! `UNUserNotificationCenter` under the hood) rather than shelling out to
//! `terminal-notifier`/`osascript`, which is what the original
//! `spikes/ax-capture-spike` version did. Two real problems found live
//! with that approach: a bare `osascript -e "display notification"`
//! invocation has no bundle identity of its own, so macOS sometimes
//! attributed the resulting system prompt to "Script Editor" instead of
//! this app; and every call spawned a brand-new subprocess with no way to
//! make a newer notification *replace* an older one, so rapid app-
//! switching stacked up a pile of banners with nothing to dedupe them.

use tauri::{AppHandle, Emitter};

/// A notice for the notch island (see `Notch.tsx`): a glyph on the wing
/// beside the camera, the words on the rows below it. Replaces the native
/// banner while the notch surface is on -- one place for Jelly to speak
/// from, not two banners for the same event.
#[derive(Clone, serde::Serialize)]
struct IslandNotice {
    /// "task" | "guard" | "info" -- picks the wing glyph.
    kind: &'static str,
    title: String,
    body: String,
    /// A chat a click opens.
    #[serde(skip_serializing_if = "Option::is_none")]
    chat_id: Option<String>,
    /// A meeting whose prep a click opens (a meeting brief, `meeting_brief.rs`).
    #[serde(skip_serializing_if = "Option::is_none")]
    prep_task_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    stay_ms: Option<u64>,
    /// Something Jelly got ready unasked (`initiative.rs`): hovering offers
    /// Review, Later and Not needed.
    #[serde(skip_serializing_if = "Option::is_none")]
    ready_id: Option<String>,
}

/// Shows the notice in the island. The only way anything is shown.
///
/// **There is no native-banner fallback any more, and no code in this file
/// can post one** (2026-09-25). Every function here used to try the island
/// and drop to a macOS notification when the notch was not drawing --
/// `show_task_reminder` did not even try, it posted a banner outright,
/// which is the one that arrived unasked. The reader's instruction was
/// plain: the notch, and nothing else.
///
/// Emitted whether or not `notch::surface_active()` is true, rather than
/// checked first: the notch window is the thing that knows whether it can
/// draw, and a stale answer here would silently swallow a notice. A reader
/// who has turned the notch off has chosen not to be told, which is the
/// same choice made explicitly.
pub(crate) fn island(app: &AppHandle, kind: &'static str, title: &str, body: &str) {
    let _ = app.emit(
        "notch-notify",
        IslandNotice { kind, title: title.to_string(), body: body.to_string(), chat_id: None, prep_task_id: None, stay_ms: None, ready_id: None },
    );
}

/// A notice whose click opens a chat, held long enough to be seen (a
/// meeting brief Jelly wrote unasked, `meeting_brief.rs`).
pub(crate) fn island_chat(app: &AppHandle, title: &str, body: &str, chat_id: &str) {
    let _ = app.emit(
        "notch-notify",
        IslandNotice { kind: "info", title: title.to_string(), body: body.to_string(), chat_id: Some(chat_id.to_string()), prep_task_id: None, stay_ms: Some(30_000), ready_id: None },
    );
}

/// Something Jelly got ready without being asked: a click opens its chat
/// with the draft beside it; hovering offers Later and Not needed.
pub(crate) fn island_ready(app: &AppHandle, title: &str, body: &str, chat_id: &str, ready_id: &str) {
    let _ = app.emit(
        "notch-notify",
        IslandNotice {
            kind: "info",
            title: title.to_string(),
            body: body.to_string(),
            chat_id: Some(chat_id.to_string()),
            prep_task_id: None,
            stay_ms: Some(45_000),
            ready_id: Some(ready_id.to_string()),
        },
    );
}

/// A notice whose click opens a meeting's prep (a meeting brief).
pub(crate) fn island_prep(app: &AppHandle, title: &str, body: &str, task_id: &str) {
    let _ = app.emit(
        "notch-notify",
        IslandNotice { kind: "info", title: title.to_string(), body: body.to_string(), chat_id: None, prep_task_id: Some(task_id.to_string()), stay_ms: Some(30_000), ready_id: None },
    );
}

/// Claims the notification identity for this process, before anything is
/// ever shown.
///
/// macOS attributes a notification to a *bundle*, and `tauri dev` runs the
/// bare binary out of `target/debug` -- no `.app`, no bundle, no identity.
/// tauri-plugin-notification papers over this by calling
/// `set_application("com.apple.Terminal")` whenever `tauri::is_dev()`, so
/// every banner is posted as Terminal. If Terminal has never been granted
/// notification access -- and on a Mac where the app is launched from an
/// IDE it never has -- the banner is dropped with no error: `.show()`
/// still returns `Ok`. That is why "Now watching: X" looks like it stopped
/// working, while the log line right above it keeps printing.
///
/// `mac_notification_sys::set_application` is a `call_once`, so the first
/// caller wins. Claiming it here with our own identifier means dev builds
/// post as "Jellysync AI", with our name and icon, and macOS registers the
/// app in System Settings -> Notifications where it can actually be
/// allowed. In a release build this sets exactly what the plugin would
/// have set, so nothing changes.
///
/// Only claimed when LaunchServices can resolve the identifier, i.e. a
/// build of the app is installed in /Applications. A failed `call_once`
/// still burns the `Once`, which would leave the process with no identity
/// at all -- worse than the Terminal fallback -- so on a machine with
/// nothing installed we leave the plugin's behaviour alone.
///
/// That check must go through `installed_app_url` and never through
/// `mac_notification_sys::get_bundle_identifier`, which looks an app up by
/// *name* by running the AppleScript `get id of application "<name>"`.
/// When the name does not resolve -- which is exactly the case this
/// function exists to detect -- macOS answers the script with the modal
/// "Where is <name>?" application chooser, in front of the user, on every
/// launch. Asking LaunchServices for the bundle id directly cannot prompt.
#[cfg(target_os = "macos")]
pub fn adopt_bundle_identity(app: &AppHandle) {
    let identifier = app.config().identifier.clone();
    if installed_app_url(&identifier).is_none() {
        println!(
            "[notify] nothing installed with bundle id {identifier}, so macOS has no app to \
             attribute banners to -- leaving the notification identity alone"
        );
        return;
    }
    match mac_notification_sys::set_application(&identifier) {
        Ok(()) => println!("[notify] posting as {identifier}"),
        Err(e) => println!("[notify] could not post as {identifier}: {e}"),
    }
}

/// Windows attributes a notification to the app's shortcut identity,
/// which the installer sets and the notification plugin uses as it is:
/// there is nothing to claim here.
#[cfg(windows)]
pub fn adopt_bundle_identity(_app: &AppHandle) {}

/// Where LaunchServices thinks the app with this bundle id lives, if
/// anywhere. Pure lookup: no launch, no AppleScript, no prompt.
#[cfg(target_os = "macos")]
fn installed_app_url(identifier: &str) -> Option<String> {
    use objc2_app_kit::NSWorkspace;
    use objc2_foundation::NSString;
    NSWorkspace::sharedWorkspace()
        .URLForApplicationWithBundleIdentifier(&NSString::from_str(identifier))
        .map(|url| url.path().map(|p| p.to_string()).unwrap_or_default())
}

/// An agent needs the person, finished, or replied while they were in
/// another app: shown in the island like every notice (never a banner),
/// and a click opens that agent's chat. `stay_ms` keeps a "needs you"
/// notice up long enough to be seen.
pub fn show_agent(app: &AppHandle, agent_id: &str, title: &str, body: &str, stay_ms: u64) {
    let _ = app.emit(
        "notch-notify",
        serde_json::json!({ "kind": "agent", "title": title, "body": body, "agent_id": agent_id, "stay_ms": stay_ms }),
    );
}

/// A standalone notification -- always shown as new, never replaces a
/// prior one. Use `show_watching` instead for the high-frequency
/// "Now watching: X" case.
pub fn show(app: &AppHandle, title: &str, body: &str) {
    island(app, "guard", title, body);
}

// `show_watching` lived here and is gone with the banners (2026-09-25).
// It had no callers after the notch took over the disclosure, and the
// only thing it did was post a macOS notification.

/// A task reminder -- deterministic per-task id (offset well clear of
/// `WATCHING_NOTIFICATION_ID`), so re-reminding the *same* task replaces
/// its own prior banner rather than stacking, while two *different* tasks'
/// reminders never collide with each other. A cheap string hash, not
/// cryptographic -- collisions between two different task uuids would
/// just mean one replaces the other's banner, a harmless cosmetic
/// degrade, not a correctness bug.
pub fn show_task_reminder(app: &AppHandle, _task_id: &str, body: &str) {
    island(app, "task", "Reminder", body);
}

/// Fired the moment a *new* task is actually detected (`tasks.rs`'s
/// `maybe_insert`, only on a real insert -- never on a dedup-skip), not
/// when the user asks about it later. Deliberately a quiet OS notification
/// rather than force-opening the voice overlay: detection can fire far
/// more often than an overdue reminder ever does (every closed comms
/// session, every catch-all pass), so popping a floating panel over
/// whatever the user is doing every single time would get noisy fast --
/// the reminder card's active-interruption treatment is reserved for
/// genuinely overdue items, which are naturally rate-limited by
/// `tasks_due_for_reminder`'s backoff. Always shown as new (like `show`),
/// not deduped by id -- each detected task is its own distinct, worth-
/// keeping event, not a repeating status update.
pub fn show_task_detected(app: &AppHandle, body: &str) {
    island(app, "task", "Jelly noticed a task", body);
}

/// The app, remembered at setup, so code with no handle in reach (a
/// socket handshake, a model call) can still tell the window something.
static PLAN_APP: std::sync::OnceLock<tauri::AppHandle> = std::sync::OnceLock::new();

pub fn remember_app_for_limits(app: &tauri::AppHandle) {
    let _ = PLAN_APP.set(app.clone());
}

/// The plan's allowance for something ran out (the relay answered 429
/// with code `plan_limit`): the window shows the stop sheet with the
/// relay's own words, which name the feature and when it comes back.
pub fn plan_limit(message: &str) {
    use tauri::Emitter;
    let Some(app) = PLAN_APP.get() else { return };
    let _ = app.emit("plan-limit", serde_json::json!({ "message": message }));
}
