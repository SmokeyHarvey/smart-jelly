//! Settings › Features: one switch per feature, each the
//! feature's own setting.
//!
//! Five switches: Voice (`tap_cmd_opt`,
//! ⌘⌥ and the Talk buttons), Meeting notetaker (`meeting_notes_enabled`),
//! Pre-meeting notes (`meeting_brief::ENABLED`), Meeting assistance (the
//! live helper's mode) and Real-time graphics (3D and drawn explanations
//! together). Open loops and Dream have
//! no switch here any more; Open loops is always on.
//!
//! `apply_defaults_once` decides the starting state once per person: a new
//! person starts with the four off and graphics on; someone already set up
//! keeps what they had on.

use std::path::Path;

use tauri::State;

use crate::storage::Storage;

/// Open loops: new promises are looked for (on unless turned off).
pub const OPEN_LOOPS: &str = "open_loops_enabled";
/// Circle something and see it as a 3D model.
pub const LOOK_3D: &str = "look_3d_enabled";
/// Boards and diagrams drawn over the screen.
pub const LOOK_DRAWN: &str = "look_drawn_enabled";
/// Set once the off-by-default rule of 2026-11-24 has been applied.
const DEFAULTS_DONE: &str = "feature_defaults_2026_11_24";
/// Set once the rule of 2026-11-25 (four off for new people, graphics on)
/// has been applied.
const DEFAULTS_DONE_25: &str = "feature_defaults_2026_11_25";
/// Voice: tapping or holding ⌘⌥, and the Talk buttons (`toggle_overlay`).
pub const VOICE: &str = "tap_cmd_opt";
/// Meeting notetaker: calls are offered notes, or noted.
pub const NOTETAKER: &str = "meeting_notes_enabled";

pub fn voice_on(storage: &Storage) -> bool {
    storage.get_bool_setting(VOICE, true)
}

pub fn pre_meeting_notes_on(storage: &Storage) -> bool {
    storage.get_int_setting(crate::meeting_brief::ENABLED, 1) != 0
}

pub fn open_loops_on(storage: &Storage) -> bool {
    storage.get_bool_setting(OPEN_LOOPS, true)
}

pub fn look_3d_on(storage: &Storage) -> bool {
    storage.get_bool_setting(LOOK_3D, false)
}

pub fn look_drawn_on(storage: &Storage) -> bool {
    storage.get_bool_setting(LOOK_DRAWN, false)
}

/// Either kind of on-screen explanation is on: circling is offered at all.
pub fn look_any_on(storage: &Storage) -> bool {
    look_3d_on(storage) || look_drawn_on(storage)
}

/// What a person has used before this update, read from what it left.
#[derive(Debug, Default, PartialEq)]
pub struct Used {
    pub live_help: bool,
    pub look_3d: bool,
    pub look_drawn: bool,
}

/// Each explanation that was shown is kept as `looks/<chat>.json` with its
/// plan (`look::save_to_ask`): a plan with model parts was 3D, one with a
/// card or a stage was drawn. `last-scene.js` is written for every 3D scene.
pub fn looks_used(dir: &Path) -> (bool, bool) {
    let mut three_d = dir.join("last-scene.js").exists();
    let mut drawn = false;
    let Ok(entries) = std::fs::read_dir(dir) else { return (three_d, drawn) };
    for e in entries.flatten() {
        let path = e.path();
        if path.extension().and_then(|x| x.to_str()) != Some("json") {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(&path) else { continue };
        let Ok(v) = serde_json::from_str::<serde_json::Value>(&text) else { continue };
        let plan = v.get("plan").unwrap_or(&serde_json::Value::Null);
        if plan.get("model").and_then(|m| m.get("parts")).and_then(|p| p.as_array()).is_some_and(|p| !p.is_empty()) {
            three_d = true;
        }
        if plan.get("card").is_some_and(|c| c.is_object()) || plan.get("stage").is_some_and(|s| s.is_object()) {
            drawn = true;
        }
        if three_d && drawn {
            break;
        }
    }
    (three_d, drawn)
}

/// Live help: a helper card was ever shown on a call.
pub fn used(storage: &Storage, looks_dir: &Path) -> Used {
    let (look_3d, look_drawn) = looks_used(looks_dir);
    Used { live_help: storage.helper_cards_count() > 0, look_3d, look_drawn }
}

/// Run at launch, before the keys are read. Each rule runs once per
/// person; after that only the person changes the switches.
pub fn apply_defaults_once(storage: &Storage, looks_dir: &Path) {
    // 2026-11-24: live help off unless it was used. Dream turned on by
    // default the same day; someone already set up keeps it as it was
    // (`dream::keep_for_existing_users`).
    if !storage.get_bool_setting(DEFAULTS_DONE, false) {
        let u = used(storage, looks_dir);
        if !u.live_help {
            storage.set_string_setting(crate::meeting_helper::MODE_SETTING, "quiet");
        }
        crate::dream::keep_for_existing_users(storage);
        storage.set_bool_setting(DEFAULTS_DONE, true);
        println!("[features] 2026-11-24 defaults applied: live help {}", u.live_help);
    }
    // 2026-11-25: Voice, the notetaker and pre-meeting notes start off for
    // a new person (meeting assistance is already off above); someone set
    // up before keeps what they had on. Graphics are on for everyone, and
    // so is Open loops, which has no switch any more.
    if !storage.get_bool_setting(DEFAULTS_DONE_25, false) {
        let existing = storage.get_bool_setting("first_run_complete", false);
        if !existing {
            storage.set_bool_setting(VOICE, false);
            storage.set_bool_setting(NOTETAKER, false);
            storage.set_int_setting(crate::meeting_brief::ENABLED, 0);
        }
        storage.set_bool_setting(LOOK_3D, true);
        storage.set_bool_setting(LOOK_DRAWN, true);
        storage.set_bool_setting(OPEN_LOOPS, true);
        storage.set_bool_setting(DEFAULTS_DONE_25, true);
        println!("[features] 2026-11-25 defaults applied for a{} person", if existing { "n existing" } else { " new" });
    }
}

#[derive(serde::Serialize)]
pub struct LookSwitches {
    pub three_d: bool,
    pub drawn: bool,
}

#[tauri::command(async)]
pub fn open_loops_enabled(storage: State<'_, Storage>) -> bool {
    open_loops_on(&storage)
}

#[tauri::command(async)]
pub fn set_open_loops_enabled(storage: State<'_, Storage>, on: bool) -> bool {
    storage.set_bool_setting(OPEN_LOOPS, on);
    on
}

#[tauri::command(async)]
pub fn look_switches(storage: State<'_, Storage>) -> LookSwitches {
    LookSwitches { three_d: look_3d_on(&storage), drawn: look_drawn_on(&storage) }
}

/// `kind` is "3d", "drawn", or "graphics" for both (the one Real-time
/// graphics switch).
#[tauri::command(async)]
pub fn set_look_switch(storage: State<'_, Storage>, kind: String, on: bool) -> LookSwitches {
    match kind.as_str() {
        "3d" => storage.set_bool_setting(LOOK_3D, on),
        "drawn" => storage.set_bool_setting(LOOK_DRAWN, on),
        _ => {
            storage.set_bool_setting(LOOK_3D, on);
            storage.set_bool_setting(LOOK_DRAWN, on);
        }
    }
    LookSwitches { three_d: look_3d_on(&storage), drawn: look_drawn_on(&storage) }
}

#[tauri::command(async)]
pub fn pre_meeting_notes_enabled(storage: State<'_, Storage>) -> bool {
    pre_meeting_notes_on(&storage)
}

#[tauri::command(async)]
pub fn set_pre_meeting_notes_enabled(storage: State<'_, Storage>, on: bool) -> bool {
    storage.set_int_setting(crate::meeting_brief::ENABLED, on as i64);
    on
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir(name: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("jelly-features-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    /// A new person: Voice, the notetaker, pre-meeting
    /// notes and meeting assistance start off; real-time graphics and Open
    /// loops start on.
    #[test]
    fn new_person_gets_the_four_off_and_graphics_on() {
        let s = Storage::in_memory_for_tests();
        apply_defaults_once(&s, &dir("new"));
        assert!(!voice_on(&s));
        assert!(!s.get_bool_setting(NOTETAKER, true));
        assert!(!pre_meeting_notes_on(&s));
        assert_eq!(s.get_string_setting(crate::meeting_helper::MODE_SETTING, ""), "quiet");
        assert!(look_3d_on(&s) && look_drawn_on(&s));
        assert!(open_loops_on(&s));
        assert!(crate::dream::settings(&s).enabled);
    }

    /// Someone already set up keeps what they had on; graphics come on and
    /// Open loops is on again. Each rule is decided once.
    #[test]
    fn existing_person_keeps_theirs_and_it_runs_once() {
        let s = Storage::in_memory_for_tests();
        s.set_bool_setting("first_run_complete", true);
        s.set_string_setting(crate::meeting_helper::MODE_SETTING, "active");
        s.set_bool_setting(NOTETAKER, true);
        s.set_bool_setting(OPEN_LOOPS, false);
        let d = dir("used");
        apply_defaults_once(&s, &d);
        // No helper card was ever shown: live help goes off (2026-11-24).
        assert_eq!(s.get_string_setting(crate::meeting_helper::MODE_SETTING, ""), "quiet");
        assert!(voice_on(&s) && pre_meeting_notes_on(&s));
        assert!(s.get_bool_setting(NOTETAKER, false));
        assert!(look_3d_on(&s) && look_drawn_on(&s));
        assert!(open_loops_on(&s));
        // Set up before the update and never saved Dream: it stays off.
        assert!(!crate::dream::settings(&s).enabled);
        // What they change afterwards stays changed.
        s.set_bool_setting(VOICE, false);
        s.set_bool_setting(LOOK_DRAWN, false);
        apply_defaults_once(&s, &d);
        assert!(!voice_on(&s));
        assert!(!look_drawn_on(&s));
    }

    #[test]
    fn a_3d_scene_counts_as_3d() {
        let d = dir("scene");
        std::fs::write(d.join("b.json"), r#"{"plan":{"model":{"parts":[{"id":"p"}]}}}"#).unwrap();
        assert_eq!(looks_used(&d), (true, false));
        assert_eq!(looks_used(&d.join("missing")), (false, false));
    }
}
