//! Where the reader put a floating window (2026-10-06).
//!
//! The briefing panel, the plan-of-action / note card and the meeting
//! helper card each open at a fixed default spot. Once the reader drags
//! one somewhere else, that is where it opens from then on -- across
//! restarts -- until they double-click its grip to put it back.
//!
//! Stored per window label as "x,y" in logical screen points. The overlay
//! and the sticky card keep their top-left; the helper card keeps its
//! left edge and its BOTTOM, because it grows upward as answers arrive.

use std::collections::HashMap;
use std::sync::Mutex;

use crate::storage::Storage;

/// The windows that can be moved.
pub const MOVABLE: [&str; 3] = ["overlay", "sticky", "card"];

fn spots() -> &'static Mutex<HashMap<String, (f64, f64)>> {
    static S: std::sync::OnceLock<Mutex<HashMap<String, (f64, f64)>>> = std::sync::OnceLock::new();
    S.get_or_init(|| Mutex::new(HashMap::new()))
}

fn key(label: &str) -> String {
    format!("window_spot.{label}")
}

/// "x,y" -> (x, y); anything else is no spot.
pub fn parse(raw: &str) -> Option<(f64, f64)> {
    let (x, y) = raw.split_once(',')?;
    let (x, y) = (x.trim().parse::<f64>().ok()?, y.trim().parse::<f64>().ok()?);
    (x.is_finite() && y.is_finite()).then_some((x, y))
}

/// Reads every saved spot once, at startup.
pub fn load(storage: &Storage) {
    let mut map = spots().lock().unwrap();
    for label in MOVABLE {
        if let Some(spot) = parse(&storage.get_string_setting(&key(label), "")) {
            map.insert(label.to_string(), spot);
        }
    }
}

pub fn get(label: &str) -> Option<(f64, f64)> {
    spots().lock().unwrap().get(label).copied()
}

pub fn set(storage: &Storage, label: &str, spot: (f64, f64)) {
    storage.set_string_setting(&key(label), &format!("{:.1},{:.1}", spot.0, spot.1));
    spots().lock().unwrap().insert(label.to_string(), spot);
}

pub fn clear(storage: &Storage, label: &str) {
    storage.set_string_setting(&key(label), "");
    spots().lock().unwrap().remove(label);
}

/// Keeps a saved spot on the screen it is about to open on: a display
/// unplugged since, or a smaller one, must not open the window off the
/// edge where it cannot be reached to drag back.
pub fn clamp(spot: (f64, f64), size: (f64, f64), screen: (f64, f64)) -> (f64, f64) {
    let x = spot.0.clamp(0.0, (screen.0 - size.0.min(screen.0)).max(0.0));
    let y = spot.1.clamp(24.0, (screen.1 - 60.0).max(24.0));
    (x, y)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spots_parse_and_stay_on_screen() {
        assert_eq!(parse("120.5, 48"), Some((120.5, 48.0)));
        assert_eq!(parse(""), None);
        assert_eq!(parse("a,b"), None);
        assert_eq!(parse("NaN,4"), None);
        // Off the right and bottom edges of a 1440x900 screen.
        assert_eq!(clamp((2000.0, 1200.0), (340.0, 540.0), (1440.0, 900.0)), (1100.0, 840.0));
        // Above the menu bar.
        assert_eq!(clamp((10.0, -5.0), (340.0, 540.0), (1440.0, 900.0)), (10.0, 24.0));
    }

    #[test]
    fn a_spot_survives_a_restart_and_clears() {
        let storage = Storage::in_memory_for_tests();
        set(&storage, "sticky", (300.0, 120.0));
        spots().lock().unwrap().clear();
        load(&storage);
        assert_eq!(get("sticky"), Some((300.0, 120.0)));
        clear(&storage, "sticky");
        assert_eq!(get("sticky"), None);
        spots().lock().unwrap().clear();
        load(&storage);
        assert_eq!(get("sticky"), None);
    }
}
