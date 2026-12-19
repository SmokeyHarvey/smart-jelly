//! What the admin has switched on and off for every app (the proxy's
//! `/v1/features`, set from the admin panel's Features tab).
//!
//! Off means gone for the reader: the page hides the screen or card, and
//! this side stops the feature itself (`apply`), so hiding a switch can
//! never leave the thing running unseen. A reader's own setting is kept
//! underneath: when the admin turns a feature back on, their choice comes
//! back with it.
//!
//! The last answer is kept in the database, so an app that cannot reach
//! the proxy behaves as it did last time, and one that never has uses the
//! defaults below -- the same list as the proxy's `features.ts`.

use std::collections::BTreeMap;

use tauri::{AppHandle, Emitter, Manager};

use crate::storage::Storage;

pub const DEFAULTS: &[(&str, bool)] = &[
    ("screen_meetings", true),
    ("screen_memory", true),
    ("screen_notepad", true),
    ("screen_episodic", true),
    // Studio: off by default; the admin turns
    // it on per person (the proxy answers per person, see
    // `refresh`). Off also stops the X post reader in `capture.rs`.
    ("screen_studio", false),
    ("settings_usage", true),
    ("settings_billing", true),
    ("settings_connections", true),
    ("onboarding_preview", false),
    ("mcp", true),
    ("apple_notes", true),
    ("meeting_helper", true),
    ("usage_counts", true),
    // Bring your own keys: the onboarding step and the
    // Settings card. Off hides them; a key already saved keeps working.
    ("byok", false),
    // The paid start after onboarding: the plan step and the gate. Always
    // on at the server since 2026-12-11 (owner: "make them subscribe or pay
    // first"); on here too for a first launch that has not reached it.
    ("paywall", true),
    // The relay decides where web searches go (web_search.ts); listed so
    // the two lists stay the same.
    ("context_search", false),
    // Google apps: off for everyone while Google reviews
    // the app; on for the testers listed in the admin panel. Off hides
    // Connect Google, stops syncing and takes away the Google actions.
    ("google_apps", false),
    // "Pick the action first", Phase 0 (2026-10-10): a cloud stand-in
    // labels each Ask Jelly question in the background, staging builds
    // only, to collect examples. Changes no answer (`ask_route.rs`).
    ("ask_route", false),
    // Jev decides what Ask Jelly reads and how much it thinks, while the
    // reads run (ask_decide.rs). Off: the written plan
    // first, as before.
    ("ask_decide", true),
    // Jelly on iMessage: off until it works end to end;
    // on for the testers listed in the admin panel. Off hides Settings ›
    // Connections › Jelly on iMessage; a phone already linked keeps its
    // thread on the Worker.
    ("line", false),
    // Agents with computers: the Agents section
    // in the sidebar. Off hides it; a job already running finishes.
    ("agents", false),
    // Smart Jelly on your phone: Settings › Connected
    // apps › Smart Jelly on your phone, where a phone is paired. A key left
    // out of this list never reaches the page, so the admin's "on" was lost.
    ("phone", false),
    // Jelly's cloud link: cloud agents connect through the person's account. Off
    // keeps the old "coming" note in Settings; the Worker refuses the link.
    ("cloud_link", false),
    // The new plans: Free with
    // free credits in onboarding. Off, the plan step shows the paid plan;
    // the Worker keeps the plans as they were.
    ("new_plans", false),
];

const CACHE_KEY: &str = "admin_features";

/// Every switch: the last answer from the proxy over the defaults.
pub fn all(storage: &Storage) -> BTreeMap<String, bool> {
    let cached: BTreeMap<String, bool> =
        serde_json::from_str(&storage.get_string_setting(CACHE_KEY, "{}")).unwrap_or_default();
    let mut out: BTreeMap<String, bool> = DEFAULTS
        .iter()
        .map(|(k, d)| (k.to_string(), cached.get(*k).copied().unwrap_or(*d)))
        .collect();
    // No account, by choice: no admin is asked, and agents live on this
    // computer and work on the person's own AI (`local_agents.rs`), so they
    // show. Owner, 2026-12-02: "the open app is not showing agents".
    // The same for whatever runs whole on this computer: Google apps (the
    // Mac talks to Google itself, `google_auth.rs`). Owner, 2026-12-11:
    // "the open app should be exactly same as main app just no server over
    // there". Studio is never in the open app, whatever a cache brought
    // over says (owner, 2026-12-12: "remove studio from open smart jelly
    // completely").
    if crate::own_ai::server_off() {
        for key in OPEN_WITHOUT_SERVER {
            out.insert((*key).into(), true);
        }
        for key in NEVER_WITHOUT_SERVER {
            out.insert((*key).into(), false);
        }
    }
    out
}

/// Switches that are on with no account, whatever the admin's default:
/// each feature works with nothing from Smart Jelly's server. The phone
/// works over the home Wi-Fi, with this computer as its relay
/// (phone_lan.rs; owner, 2026-12-12). iMessage, the cloud link and the
/// plans stay as they are: each needs the server.
pub const OPEN_WITHOUT_SERVER: &[&str] = &["agents", "google_apps", "phone"];

/// Switches that are always off with no account: Studio (its screen, the X
/// reader, its tools) is the main app's only.
pub const NEVER_WITHOUT_SERVER: &[&str] = &["screen_studio"];

pub fn enabled(storage: &Storage, key: &str) -> bool {
    all(storage).get(key).copied().unwrap_or(true)
}

/// Makes the running app match the switches: what is off stops, and what
/// is back on resumes if the reader had it on.
pub fn apply(app: &AppHandle) {
    let storage = app.state::<Storage>();
    // With no account the socket is how other apps here reach the memory.
    let mcp_wanted = crate::own_ai::is_on() || (enabled(&storage, "mcp") && storage.get_bool_setting("mcp_enabled", false));
    if mcp_wanted && !crate::mcp_socket::is_running() {
        if let Err(e) = crate::mcp_socket::start(app.clone()) {
            println!("[features] mcp could not start: {e}");
        }
    } else if !mcp_wanted && crate::mcp_socket::is_running() && !enabled(&storage, "mcp") {
        crate::mcp_socket::stop();
        println!("[features] mcp switched off by the admin -- socket closed");
    }
    if !enabled(&storage, "meeting_helper") {
        crate::meeting_helper::stop(app);
    }
}

/// Asks the proxy for the current switches. On a change: keeps it, makes
/// the app match, and tells the page. Returns the switches either way.
pub async fn refresh(app: AppHandle) -> BTreeMap<String, bool> {
    // No account, by choice (own_ai.rs): the server is not asked; the
    // defaults and the last answer hold.
    if crate::own_ai::server_off() {
        return all(&app.state::<Storage>());
    }
    let url = format!("{}/v1/features", crate::backend::proxy_base_public());
    let fetched = async {
        // Signed in, the token goes along: a switch the admin has turned on
        // for this person as a tester comes back on for them alone.
        let mut req = reqwest::Client::new().get(&url).timeout(std::time::Duration::from_secs(10));
        if let Some(token) = crate::backend::session_token() {
            req = req.bearer_auth(token);
        }
        let r = req.send().await.ok()?;
        if !r.status().is_success() {
            return None;
        }
        let v: serde_json::Value = r.json().await.ok()?;
        serde_json::from_value::<BTreeMap<String, bool>>(v.get("features")?.clone()).ok()
    }
    .await;
    let storage = app.state::<Storage>();
    if let Some(flags) = fetched {
        let before = all(&storage);
        storage.set_string_setting(CACHE_KEY, &serde_json::to_string(&flags).unwrap_or_default());
        let after = all(&storage);
        if after != before {
            println!("[features] changed by the admin: {:?}", after.iter().filter(|(k, v)| before.get(*k) != Some(v)).collect::<Vec<_>>());
            apply(&app);
            let _ = app.emit("features-changed", &after);
        }
    }
    all(&storage)
}

#[tauri::command(async)]
pub fn get_features(storage: tauri::State<Storage>) -> BTreeMap<String, bool> {
    all(&storage)
}

/// Settings calls this when it opens, so an admin change shows without
/// waiting for the next five-minute tick.
#[tauri::command]
pub async fn refresh_features(app: AppHandle) -> BTreeMap<String, bool> {
    refresh(app).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_hold_until_the_admin_says_otherwise() {
        let storage = Storage::in_memory_for_tests();
        assert!(!enabled(&storage, "onboarding_preview"), "a testing screen is off unless switched on");
        assert!(enabled(&storage, "mcp"));
        assert!(!enabled(&storage, "screen_studio"), "Studio stays hidden until the admin launches it");
        storage.set_string_setting(CACHE_KEY, r#"{"mcp":false,"onboarding_preview":true,"made_up":true}"#);
        assert!(!enabled(&storage, "mcp"));
        assert!(enabled(&storage, "onboarding_preview"));
        assert!(!all(&storage).contains_key("made_up"), "only switches this app knows are reported");
        assert!(enabled(&storage, "screen_notepad"), "a switch the admin never set keeps its default");
    }

    #[test]
    fn with_no_account_agents_show_and_signed_in_the_admin_decides() {
        let storage = Storage::in_memory_for_tests();
        assert!(!enabled(&storage, "agents"), "with an account, off until the admin turns it on");
        storage.set_string_setting(CACHE_KEY, r#"{"agents":false}"#);
        crate::own_ai::test_mode(Some(Some(crate::own_ai::ThinksWith::Key)));
        assert!(crate::own_ai::server_off());
        assert!(enabled(&storage, "agents"), "the open build shows agents, whatever an old answer said");
        assert!(!enabled(&storage, "line"), "what needs the server stays as it was");
        crate::own_ai::test_mode(None);
        assert!(!enabled(&storage, "agents"));
    }

    /// Owner, 2026-12-11: "the open app should be exactly same as main app
    /// just no server over there".
    #[test]
    fn with_no_account_what_runs_on_this_computer_is_on() {
        let storage = Storage::in_memory_for_tests();
        storage.set_string_setting(CACHE_KEY, r#"{"google_apps":false,"screen_studio":false}"#);
        assert!(!enabled(&storage, "google_apps") && !enabled(&storage, "screen_studio"), "signed in, the admin decides");
        crate::own_ai::test_mode(Some(Some(crate::own_ai::ThinksWith::Claude)));
        for key in OPEN_WITHOUT_SERVER {
            assert!(DEFAULTS.iter().any(|(k, _)| k == key), "{key} is a switch this app knows");
            assert!(enabled(&storage, key), "{key} is on with no account");
        }
        for key in ["line", "cloud_link", "new_plans", "context_search", "ask_route", "onboarding_preview"] {
            assert!(!enabled(&storage, key), "{key} needs the server or is a test, so it stays off");
        }
        // Studio never shows in the open app, even when a copied cache says on.
        storage.set_string_setting(CACHE_KEY, r#"{"screen_studio":true}"#);
        assert!(!enabled(&storage, "screen_studio"), "no Studio in the open app");
        storage.set_string_setting(CACHE_KEY, r#"{"google_apps":false,"screen_studio":false}"#);
        crate::own_ai::test_mode(None);
        assert!(!enabled(&storage, "google_apps") && !enabled(&storage, "screen_studio"));
    }

    #[test]
    fn a_broken_cache_falls_back_to_the_defaults() {
        let storage = Storage::in_memory_for_tests();
        storage.set_string_setting(CACHE_KEY, "not json");
        assert_eq!(all(&storage).len(), DEFAULTS.len());
        assert!(enabled(&storage, "mcp"));
    }
}
