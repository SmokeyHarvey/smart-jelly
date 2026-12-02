//! "Try Smart Jelly Pro" (board 342, owner 2026-12-02): the open build
//! suggests the hosted app once, at least a day after its first launch,
//! and once more two weeks after that, then never again.
//!
//! Nothing is sent anywhere when it shows or is pressed: its links open in
//! the browser. When it was shown is kept in the settings, so a restart
//! does not show it again.

use tauri::State;

use crate::storage::Storage;

/// When the open build first launched, in ms. Recorded once.
const FIRST_LAUNCH_KEY: &str = "open_first_launch_at";
/// How many times it has been shown: 0, 1 or 2.
const SHOWN_KEY: &str = "try_pro_shown";
/// When it was last shown, in ms.
const SHOWN_AT_KEY: &str = "try_pro_shown_at";

const DAY_MS: i64 = 24 * 3_600_000;
/// Not on the first day: the person should have seen the app work first.
const FIRST_AFTER_MS: i64 = DAY_MS;
/// It comes back once, two weeks after it was put away.
const AGAIN_AFTER_MS: i64 = 14 * DAY_MS;
const AT_MOST: i64 = 2;

fn due(open_build: bool, first_launch: i64, shown: i64, shown_at: i64, now: i64) -> bool {
    if !open_build || first_launch <= 0 || now - first_launch < FIRST_AFTER_MS {
        return false;
    }
    match shown {
        0 => true,
        1 => now - shown_at >= AGAIN_AFTER_MS,
        _ => false,
    }
}

/// Records the open build's first launch, if it is not recorded yet.
pub fn note_first_launch(storage: &Storage) {
    if crate::own_ai::open_build() && storage.get_int_setting(FIRST_LAUNCH_KEY, 0) <= 0 {
        storage.set_int_setting(FIRST_LAUNCH_KEY, crate::jobs::now_ms());
    }
}

/// Whether to show it now: asked on launch and when the window comes back
/// to the front.
#[tauri::command(async)]
pub fn try_pro_due(storage: State<'_, Storage>) -> bool {
    if !crate::own_ai::open_build() {
        return false;
    }
    note_first_launch(&storage);
    due(
        true,
        storage.get_int_setting(FIRST_LAUNCH_KEY, 0),
        storage.get_int_setting(SHOWN_KEY, 0),
        storage.get_int_setting(SHOWN_AT_KEY, 0),
        crate::jobs::now_ms(),
    )
}

/// It is on screen: counted now, so quitting while it shows still counts.
#[tauri::command(async)]
pub fn try_pro_shown(storage: State<'_, Storage>) {
    let shown = storage.get_int_setting(SHOWN_KEY, 0);
    storage.set_int_setting(SHOWN_KEY, (shown + 1).min(AT_MOST));
    storage.set_int_setting(SHOWN_AT_KEY, crate::jobs::now_ms());
}

#[cfg(test)]
mod tests {
    use super::*;

    const T0: i64 = 1_800_000_000_000;

    #[test]
    fn only_in_the_open_build_and_not_on_the_first_day() {
        assert!(!due(false, T0, 0, 0, T0 + 2 * DAY_MS));
        assert!(!due(true, 0, 0, 0, T0 + 2 * DAY_MS));
        assert!(!due(true, T0, 0, 0, T0 + DAY_MS - 1));
        assert!(due(true, T0, 0, 0, T0 + DAY_MS));
    }

    #[test]
    fn comes_back_once_after_two_weeks_then_never() {
        let shown_at = T0 + 2 * DAY_MS;
        assert!(!due(true, T0, 1, shown_at, shown_at + 13 * DAY_MS));
        assert!(due(true, T0, 1, shown_at, shown_at + 14 * DAY_MS));
        assert!(!due(true, T0, 2, shown_at, shown_at + 400 * DAY_MS));
    }
}
