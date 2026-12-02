//! The notch surface -- where Jelly lives on screen.
//!
//! At rest there is nothing to see: the camera notch is just the notch.
//! When something happens, a dark shape grows out of it -- a small island
//! for a moment's worth of status (Jelly speaking a reminder, capture
//! paused or resumed), or the full Talk-to-Jelly panel hanging beneath a
//! widened "stem" for a conversation. Everything happens top-centre, the
//! way the best notch utilities behave, rather than in a corner card.
//!
//! Two windows compose the shape. This module's "notch" window is a fixed
//! transparent panel over the top-centre of the screen; its page draws the
//! resting cap, the transient island, or the stem (the widened menu-bar-
//! level part with curved joins into the menu bar). The existing voice
//! overlay window is placed directly beneath that stem, styled to continue
//! it, so the two read as one panel dropping out of the notch. The notch
//! window ignores the mouse entirely; only the overlay is interactive.
//!
//! Geometry is measured, not guessed: `NSScreen.safeAreaInsets.top` is
//! non-zero exactly when a screen has a notch, and the notch's width is
//! the frame minus the two `auxiliaryTop*Area` strips. Without a notch
//! (external displays, clamshell, older MacBooks) the same shapes float
//! just under the menu bar instead of growing from the cutout.
//!
//! Both windows are placed with AppKit's own screen coordinates on the
//! screen that carries the notch -- not with Tauri positions relative to
//! the primary display. Real bug found live (a photo, 2026-09-12): with a
//! second monitor attached, the resting cap was drawn ~340px to the right
//! of the notch, sitting on the menu bar and covering icons, because the
//! notched display was no longer the one at the coordinate origin. The
//! panel is also snapped back whenever the system moves it (display
//! changes, Space switches -- macOS relocates windows on both).
//!
//! Windows has no notch and no menu bar. The same window is the floating
//! layout there: a small pill centred at the top edge of the main
//! screen's work area, with the Talk panel opening just under that edge.
//! It is placed with Tauri's own positions, follows the cursor by asking
//! where it is a few times a second (Windows has no event for another
//! app's mouse short of a hook that slows every click), and is laid out
//! again when the screen changes.

#[cfg(target_os = "macos")]
use std::sync::atomic::AtomicUsize;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

#[cfg(target_os = "macos")]
use objc2::MainThreadMarker;
#[cfg(target_os = "macos")]
use objc2_app_kit::{NSEvent, NSPanel, NSScreen};
#[cfg(target_os = "macos")]
use objc2_foundation::{NSPoint, NSRect, NSSize};
use tauri::{AppHandle, Emitter, Manager};

use crate::storage::Storage;

pub const WINDOW_LABEL: &str = "notch";

/// The Talk-to-Jelly panel's width -- also the stem's width while it is
/// open. Wider than the old corner card: a panel hanging from the centre
/// of the screen reads as a place, not a toast.
pub const PANEL_WIDTH: f64 = 460.0;
/// How far the compact island grows past the notch on each side -- the
/// Dynamic Island's wings: a glyph on one, the live waveform on the other.
pub const WING_WIDTH: f64 = 76.0;
/// The notch window is wider than the panel so the stem's curved joins
/// and the island have room, and tall enough for the tallest island --
/// the hovered one, with a status line and a row of round buttons under
/// the notch. Real bug found live: at 48px the hover island was cut off
/// at the bottom, corners and all. Transparent and click-through, so the
/// extra height costs nothing.
const WINDOW_WIDTH: f64 = 640.0;
/// Starting room below the menu bar; `grow_to_fit` extends it on demand.
const BODY_HEIGHT: f64 = 132.0;
/// Gap between the menu bar and a floating (no-notch) island or panel.
const FLOATING_TOP_GAP: f64 = 8.0;

const SETTING_KEY: &str = "notch_mode";
const MODES: [&str; 3] = ["auto", "floating", "off"];

/// What the pages need to draw the right shapes. `mode` is the resolved
/// layout ("notch" | "floating" | "off"), not the user's setting.
#[derive(Clone, Debug, Default, serde::Serialize)]
pub struct NotchLayout {
    pub mode: String,
    pub has_notch: bool,
    pub notch_width: f64,
    pub notch_height: f64,
    pub menu_bar_height: f64,
    pub width: f64,
    pub height: f64,
    pub panel_width: f64,
    pub wing_width: f64,
    /// Where the overlay panel's top edge sits (logical px from the top of
    /// the screen): flush under the menu bar when attached to the notch,
    /// a little below it when floating.
    pub panel_top: f64,
}

static LAST_LAYOUT: Mutex<Option<NotchLayout>> = Mutex::new(None);
/// The measured screen's frame in AppKit coordinates (origin bottom-left),
/// as (x, y, width, height) -- what every placement below is relative to.
static SCREEN_FRAME: Mutex<Option<(f64, f64, f64, f64)>> = Mutex::new(None);
/// Where the notch panel is supposed to be, so a system-initiated move can
/// be recognised and undone.
static EXPECTED_FRAME: Mutex<Option<(f64, f64, f64, f64)>> = Mutex::new(None);
/// The notch panel's `NSWindow*`, for telling its move notifications apart
/// from every other window's.
#[cfg(target_os = "macos")]
static NOTCH_PANEL_PTR: AtomicUsize = AtomicUsize::new(0);
/// On Windows the two frames above are in the main screen's own points,
/// measured from the desktop's top-left corner, y growing downward; this
/// is how many pixels one of those points is.
#[cfg(windows)]
static SCREEN_SCALE: Mutex<f64> = Mutex::new(1.0);
/// The page draws a floating island one menu-bar band (24) plus a gap
/// below its window's top. Windows has no such band, so the window
/// starts this far above the work area and the pill sits at the edge.
#[cfg(windows)]
const ABSENT_BAND: f64 = 24.0;
/// The painted part of the island, in the panel's own coordinates (x, y
/// from the top-left, width, height) -- the only region that should take
/// the mouse. Reported by the page whenever the shape changes.
static HIT_RECT: Mutex<Option<(f64, f64, f64, f64)>> = Mutex::new(None);
/// Whether the cursor is currently inside `HIT_RECT`.
static POINTER_INSIDE: AtomicBool = AtomicBool::new(false);

/// Called by the page (`set_notch_hit_rect`) with the shape's box. Also
/// how the window follows the island: if a box reaches past the bottom of
/// the transparent canvas, the canvas grows to fit (it never shrinks
/// mid-session -- shrinking would flicker for nothing, and it costs
/// nothing to leave room). Real bug found live: the hovered island was cut
/// off at the bottom by a canvas sized for a shorter state.
pub fn set_hit_rect(app: &AppHandle, x: f64, y: f64, w: f64, h: f64) {
    *HIT_RECT.lock().unwrap() = Some((x, y, w, h));
    let a = app.clone();
    let _ = app.run_on_main_thread(move || {
        grow_to_fit(&a, y + h + CANVAS_MARGIN);
        update_pointer(&a);
    });
}

/// Room below the tallest island for its rounded corners and ears.
const CANVAS_MARGIN: f64 = 16.0;

fn grow_to_fit(app: &AppHandle, needed_height: f64) {
    let Some(mut frame) = *EXPECTED_FRAME.lock().unwrap() else { return };
    if needed_height <= frame.3 {
        return;
    }
    let Some(window) = app.get_webview_window(WINDOW_LABEL) else { return };
    // AppKit frames grow upward from the origin; keep the top edge fixed.
    #[cfg(target_os = "macos")]
    {
        let top = frame.1 + frame.3;
        frame.3 = needed_height.ceil();
        frame.1 = top - frame.3;
    }
    // On Windows the frame is kept by its top edge already.
    #[cfg(windows)]
    {
        frame.3 = needed_height.ceil();
    }
    *EXPECTED_FRAME.lock().unwrap() = Some(frame);
    set_frame(&window, frame);
    if let Some(layout) = LAST_LAYOUT.lock().unwrap().as_mut() {
        layout.height = frame.3;
    }
    println!("[notch] canvas grew to {}px to fit the island", frame.3);
}

/// The click-through trick every overlay with hover uses. A layer-backed
/// web view is not hit-tested on its alpha by the window server -- real
/// bug found live: with the panel simply accepting the mouse, every menu
/// bar icon under its transparent 640px width stopped taking clicks. So
/// the panel ignores the mouse by default, and flips to accepting it only
/// while the cursor is inside the painted island; a global event monitor
/// watches the cursor while other apps own it, a local one while we do.
/// The page is told on every transition (`notch-pointer`) and treats that
/// as its hover state, since a window that ignores the mouse never gets
/// a mouse-leave of its own.
#[cfg(windows)]
fn update_pointer(app: &AppHandle) {
    let Some(frame) = *EXPECTED_FRAME.lock().unwrap() else { return };
    let rect = *HIT_RECT.lock().unwrap();
    let Ok(at) = app.cursor_position() else { return };
    let scale = *SCREEN_SCALE.lock().unwrap();
    let lx = at.x / scale - frame.0;
    let ly = at.y / scale - frame.1;
    let inside = match rect {
        Some((x, y, w, h)) => lx >= x && lx <= x + w && ly >= y && ly <= y + h,
        None => false,
    };
    if POINTER_INSIDE.swap(inside, Ordering::SeqCst) == inside {
        return;
    }
    if let Some(window) = app.get_webview_window(WINDOW_LABEL) {
        let _ = window.set_ignore_cursor_events(!inside);
    }
    let _ = app.emit("notch-pointer", inside);
}

#[cfg(target_os = "macos")]
fn update_pointer(app: &AppHandle) {
    let Some(frame) = *EXPECTED_FRAME.lock().unwrap() else { return };
    let rect = *HIT_RECT.lock().unwrap();
    let loc = NSEvent::mouseLocation();
    // Panel-local, top-left origin: AppKit's screen y grows upward.
    let lx = loc.x - frame.0;
    let ly = (frame.1 + frame.3) - loc.y;
    let inside = match rect {
        Some((x, y, w, h)) => lx >= x && lx <= x + w && ly >= y && ly <= y + h,
        None => false,
    };
    if POINTER_INSIDE.swap(inside, Ordering::SeqCst) == inside {
        return;
    }
    if let Some(window) = app.get_webview_window(WINDOW_LABEL) {
        if let Ok(ns_window_ptr) = window.ns_window() {
            // SAFETY: the live `NSPanel*` backing the notch window.
            let panel: &NSPanel = unsafe { &*ns_window_ptr.cast::<NSPanel>() };
            panel.setIgnoresMouseEvents(!inside);
        }
    }
    let _ = app.emit("notch-pointer", inside);
}

/// The persisted mode, normalised -- an unknown value falls back to
/// "auto" rather than switching the surface off by accident.
pub fn mode(storage: &Storage) -> String {
    let m = storage.get_string_setting(SETTING_KEY, "auto");
    if MODES.contains(&m.as_str()) {
        m
    } else {
        "auto".to_string()
    }
}

/// Persists a new mode and applies it immediately. Returns the mode that
/// was actually stored (normalised).
pub fn set_mode(app: &AppHandle, storage: &Storage, requested: &str) -> String {
    let m = if MODES.contains(&requested) { requested } else { "auto" };
    storage.set_string_setting(SETTING_KEY, m);
    println!("[notch] mode -> {m}");
    apply(app);
    m.to_string()
}

/// What Jelly calls the user. The `user_name` setting if set; otherwise
/// the first word of the macOS account's full name (`id -F`), read once.
/// Never empty: a blank falls back to nothing rather than a placeholder,
/// and the greeting drops the name.
pub fn user_first_name(storage: &Storage) -> String {
    static ACCOUNT_NAME: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    let saved = storage.get_string_setting("user_name", "");
    let saved = saved.trim();
    if !saved.is_empty() {
        return saved.to_string();
    }
    #[cfg(windows)]
    return ACCOUNT_NAME.get_or_init(windows_first_name).clone();
    #[cfg(not(windows))]
    ACCOUNT_NAME
        .get_or_init(|| {
            std::process::Command::new("id")
                .arg("-F")
                .output()
                .ok()
                .and_then(|o| String::from_utf8(o.stdout).ok())
                .and_then(|s| s.split_whitespace().next().map(|w| w.to_string()))
                .unwrap_or_default()
        })
        .clone()
}

/// The first word of the Windows account's display name ("Nishant" of
/// "Nishant Chinchole"). Empty when the account has none, as a local
/// account often does: the sign-in name is not a name to greet with.
#[cfg(windows)]
fn windows_first_name() -> String {
    use windows::core::PWSTR;
    use windows::Win32::Security::Authentication::Identity::{GetUserNameExW, NameDisplay};
    let mut buf = [0u16; 256];
    let mut len = buf.len() as u32;
    // SAFETY: `len` is the buffer's length in characters going in and
    // the name's length coming out.
    let ok = unsafe { GetUserNameExW(NameDisplay, Some(PWSTR(buf.as_mut_ptr())), &mut len) };
    if !ok {
        return String::new();
    }
    let full = String::from_utf16_lossy(&buf[..(len as usize).min(buf.len())]);
    full.split_whitespace().next().map(|w| w.to_string()).unwrap_or_default()
}

pub fn set_user_name(storage: &Storage, name: &str) -> String {
    let name = name.trim().chars().take(40).collect::<String>();
    storage.set_string_setting("user_name", &name);
    user_first_name(storage)
}

pub fn last_layout() -> NotchLayout {
    LAST_LAYOUT.lock().unwrap().clone().unwrap_or_default()
}

/// Is the notch surface drawing at all? When it is, conversations live in
/// its island and the panel window is only shown on demand; when it is
/// off, the panel opens immediately as before.
pub fn surface_active() -> bool {
    matches!(last_layout().mode.as_str(), "notch" | "floating")
}

/// Puts the overlay window where the current layout says the panel
/// belongs: centred, hanging from the stem (or floating under the menu
/// bar). Called at build time and on every `resize_overlay`, so the panel
/// only ever grows downward from a fixed top edge.
pub fn place_overlay(window: &tauri::WebviewWindow) {
    // Dragged off the notch by the reader: it stays where they put it.
    if let Some(spot) = crate::window_spots::get("overlay") {
        let _ = window.set_position(tauri::LogicalPosition::new(spot.0, spot.1));
        return;
    }
    let layout = last_layout();
    let Some((sx, sy, sw, sh)) = *SCREEN_FRAME.lock().unwrap() else { return };
    #[cfg(target_os = "macos")]
    let top = if layout.mode != "off" {
        layout.panel_top
    } else {
        // Surface switched off: the panel still opens, just floating.
        layout.menu_bar_height.max(24.0) + FLOATING_TOP_GAP
    };
    let x = (sx + (sw - layout.panel_width) / 2.0).round();
    #[cfg(windows)]
    {
        // `top` counts from the top of the work area here; no band above.
        let _ = sh;
        let top = if layout.mode != "off" { layout.panel_top } else { FLOATING_TOP_GAP };
        let scale = *SCREEN_SCALE.lock().unwrap();
        let _ = window.set_position(tauri::PhysicalPosition::new((x * scale).round() as i32, ((sy + top) * scale).round() as i32));
    }
    #[cfg(target_os = "macos")]
    {
    let Ok(ns_window_ptr) = window.ns_window() else {
        let _ = window.set_position(tauri::LogicalPosition::new(x - sx, top));
        return;
    };
    // SAFETY: the live `NSPanel*` backing the overlay window, valid for as
    // long as the window is. Placing by AppKit's top-left point in screen
    // coordinates puts it on the right display whatever the arrangement.
    let panel: &NSPanel = unsafe { &*ns_window_ptr.cast::<NSPanel>() };
    panel.setFrameTopLeftPoint(NSPoint::new(x, sy + sh - top));
    }
}

/// The primary screen, measured. `menu_bar_height` is the gap between the
/// screen's full frame and its visible frame at the top: the menu bar on a
/// plain screen, the taller notch-height bar on a notched one.
#[cfg(target_os = "macos")]
#[derive(Clone, Copy)]
struct Measurement {
    has_notch: bool,
    notch_width: f64,
    notch_height: f64,
    /// The screen's frame in AppKit coordinates: x, y, width, height.
    frame: (f64, f64, f64, f64),
    menu_bar_height: f64,
}

#[cfg(target_os = "macos")]
fn measure(mtm: MainThreadMarker) -> Option<Measurement> {
    // The screen with a notch, if any is attached -- the built-in display
    // keeps its notch when a monitor is plugged in, and that is where the
    // surface belongs even if the monitor has become the primary. Failing
    // that, `screens[0]`, which is always the screen carrying the menu
    // bar (`mainScreen` is whichever has keyboard focus: wrong here).
    let screens = NSScreen::screens(mtm);
    let mut notched: Option<objc2::rc::Retained<NSScreen>> = None;
    for s in screens.iter() {
        if s.safeAreaInsets().top > 0.0 {
            notched = Some(s);
            break;
        }
    }
    let screen: objc2::rc::Retained<NSScreen> = match notched {
        Some(s) => s,
        None => screens.firstObject()?,
    };
    let frame = screen.frame();
    let visible = screen.visibleFrame();
    let insets = screen.safeAreaInsets();
    let has_notch = insets.top > 0.0;
    let notch_width = if has_notch {
        let left = screen.auxiliaryTopLeftArea();
        let right = screen.auxiliaryTopRightArea();
        (frame.size.width - left.size.width - right.size.width).max(0.0)
    } else {
        0.0
    };
    // AppKit's origin is bottom-left, so the top edge is origin.y + height.
    let menu_bar_height =
        (frame.origin.y + frame.size.height) - (visible.origin.y + visible.size.height);
    Some(Measurement {
        has_notch,
        notch_width,
        notch_height: insets.top,
        frame: (frame.origin.x, frame.origin.y, frame.size.width, frame.size.height),
        menu_bar_height: menu_bar_height.max(0.0),
    })
}

/// Re-measures the screen and re-lays out both windows, from any thread.
pub fn apply(app: &AppHandle) {
    let a = app.clone();
    let _ = app.run_on_main_thread(move || apply_on_main(&a));
}

/// The main screen's work area (the screen without the taskbar) in its
/// own points, and how many pixels a point is.
#[cfg(windows)]
fn measure(window: &tauri::WebviewWindow) -> Option<((f64, f64, f64, f64), f64)> {
    let monitor = window.primary_monitor().ok().flatten()?;
    let scale = monitor.scale_factor();
    let area = monitor.work_area();
    Some((
        (area.position.x as f64 / scale, area.position.y as f64 / scale, area.size.width as f64 / scale, area.size.height as f64 / scale),
        scale,
    ))
}

#[cfg(windows)]
fn apply_on_main(app: &AppHandle) {
    let Some(window) = app.get_webview_window(WINDOW_LABEL) else {
        println!("[notch] no \"{WINDOW_LABEL}\" window -- did setup() build it?");
        return;
    };
    let setting = mode(&app.state::<Storage>());
    // No notch and no menu bar: every measure the page reads is zero,
    // which is the floating layout it already knows how to draw.
    let mut layout = NotchLayout { panel_width: PANEL_WIDTH, wing_width: WING_WIDTH, ..Default::default() };
    let mut show = false;
    if let Some((frame, scale)) = measure(&window) {
        *SCREEN_FRAME.lock().unwrap() = Some(frame);
        *SCREEN_SCALE.lock().unwrap() = scale;
        let (sx, sy, sw, _) = frame;
        layout.mode = if setting == "off" { "off" } else { "floating" }.to_string();
        layout.panel_top = FLOATING_TOP_GAP;
        layout.width = WINDOW_WIDTH.min(sw);
        layout.height = ABSENT_BAND + FLOATING_TOP_GAP + BODY_HEIGHT;
        if layout.mode != "off" {
            let expected = ((sx + (sw - layout.width) / 2.0).round(), sy - ABSENT_BAND, layout.width, layout.height);
            *EXPECTED_FRAME.lock().unwrap() = Some(expected);
            set_frame(&window, expected);
            show = true;
        }
    } else {
        layout.mode = "off".to_string();
    }
    if show {
        present_silently(&window);
    } else {
        *EXPECTED_FRAME.lock().unwrap() = None;
        let _ = window.hide();
    }
    println!("[notch] layout: {} window={}x{} panel top={}", layout.mode, layout.width, layout.height, layout.panel_top);
    *LAST_LAYOUT.lock().unwrap() = Some(layout.clone());
    if let Some(overlay) = app.get_webview_window("overlay") {
        place_overlay(&overlay);
    }
    let _ = app.emit("notch-layout", layout);
}

#[cfg(target_os = "macos")]
fn apply_on_main(app: &AppHandle) {
    let Some(mtm) = MainThreadMarker::new() else {
        println!("[notch] apply_on_main called off the main thread -- skipping");
        return;
    };
    let Some(window) = app.get_webview_window(WINDOW_LABEL) else {
        println!("[notch] no \"{WINDOW_LABEL}\" window -- did setup() build it?");
        return;
    };
    let setting = mode(&app.state::<Storage>());
    let measured = measure(mtm);

    let mut layout = NotchLayout { panel_width: PANEL_WIDTH, wing_width: WING_WIDTH, ..Default::default() };
    let mut show = false;
    if let Some(m) = measured {
        *SCREEN_FRAME.lock().unwrap() = Some(m.frame);
        let (sx, sy, sw, sh) = m.frame;
        layout.has_notch = m.has_notch;
        layout.notch_width = m.notch_width;
        layout.notch_height = m.notch_height;
        layout.menu_bar_height = m.menu_bar_height;
        // The stem occupies the whole menu-bar band; on a notched screen
        // that band is the notch's own height, so the two agree.
        let stem_height = m.menu_bar_height.max(m.notch_height).max(24.0);
        match setting.as_str() {
            "off" => layout.mode = "off".to_string(),
            "auto" if m.has_notch && m.notch_width > 0.0 => {
                layout.mode = "notch".to_string();
                layout.panel_top = stem_height;
            }
            _ => {
                layout.mode = "floating".to_string();
                layout.panel_top = stem_height + FLOATING_TOP_GAP;
            }
        }
        layout.width = WINDOW_WIDTH.min(sw);
        layout.height = stem_height + FLOATING_TOP_GAP + BODY_HEIGHT;
        if layout.mode != "off" {
            // AppKit frame, top edge flush with the screen's top edge,
            // centred on this screen -- whichever display it is.
            let expected = (
                (sx + (sw - layout.width) / 2.0).round(),
                sy + sh - layout.height,
                layout.width,
                layout.height,
            );
            *EXPECTED_FRAME.lock().unwrap() = Some(expected);
            set_frame(&window, expected);
            show = true;
        }
    } else {
        layout.mode = "off".to_string();
    }

    if show {
        present_silently(&window);
    } else {
        *EXPECTED_FRAME.lock().unwrap() = None;
        let _ = window.hide();
    }
    println!(
        "[notch] layout: {} (notch={} {}x{}, menu bar {}) window={}x{} panel top={}",
        layout.mode,
        layout.has_notch,
        layout.notch_width,
        layout.notch_height,
        layout.menu_bar_height,
        layout.width,
        layout.height,
        layout.panel_top
    );
    *LAST_LAYOUT.lock().unwrap() = Some(layout.clone());
    if let Some(overlay) = app.get_webview_window("overlay") {
        place_overlay(&overlay);
    }
    let _ = app.emit("notch-layout", layout);
}

/// Shows the panel without making it key and without activating Jellysync.
/// `window.show()` would go through `makeKeyAndOrderFront:`, which on a
/// non-activating panel still takes keyboard focus away from whatever the
/// user is typing in. `orderFrontRegardless()` doesn't. Being a
/// non-activating panel, a click on the island never brings Jellysync to
/// the front either.
#[cfg(windows)]
fn set_frame(window: &tauri::WebviewWindow, (x, y, w, h): (f64, f64, f64, f64)) {
    let scale = *SCREEN_SCALE.lock().unwrap();
    // Both in pixels, so neither depends on which screen Windows thinks
    // the window is on before it has been moved there.
    let _ = window.set_size(tauri::PhysicalSize::new((w * scale).round() as u32, (h * scale).round() as u32));
    let _ = window.set_position(tauri::PhysicalPosition::new((x * scale).round() as i32, (y * scale).round() as i32));
}

/// Puts the pill back if something moved it.
#[cfg(windows)]
fn snap_back(app: &AppHandle) {
    let Some(expected) = *EXPECTED_FRAME.lock().unwrap() else { return };
    let Some(window) = app.get_webview_window(WINDOW_LABEL) else { return };
    let Ok(at) = window.outer_position() else { return };
    let scale = *SCREEN_SCALE.lock().unwrap();
    let drift = (at.x as f64 - expected.0 * scale).abs().max((at.y as f64 - expected.1 * scale).abs());
    if drift > 1.5 {
        println!("[notch] panel was moved by {drift:.0}px -- snapping back");
        set_frame(&window, expected);
    }
}

#[cfg(target_os = "macos")]
fn set_frame(window: &tauri::WebviewWindow, (x, y, w, h): (f64, f64, f64, f64)) {
    let Ok(ns_window_ptr) = window.ns_window() else {
        let _ = window.set_size(tauri::LogicalSize::new(w, h));
        return;
    };
    NOTCH_PANEL_PTR.store(ns_window_ptr as usize, Ordering::SeqCst);
    // SAFETY: the live `NSPanel*` backing this Tauri window.
    let panel: &NSPanel = unsafe { &*ns_window_ptr.cast::<NSPanel>() };
    panel.setFrame_display(NSRect::new(NSPoint::new(x, y), NSSize::new(w, h)), true);
}

/// Undoes a move the system made to the notch panel (display arrangement
/// changes and Space switches both relocate windows). A no-op when the
/// panel is already where it should be, which is what makes it safe to
/// call from the move notification the snap itself will post.
#[cfg(target_os = "macos")]
fn snap_back(app: &AppHandle) {
    let Some(expected) = *EXPECTED_FRAME.lock().unwrap() else { return };
    let Some(window) = app.get_webview_window(WINDOW_LABEL) else { return };
    let Ok(ns_window_ptr) = window.ns_window() else { return };
    // SAFETY: as in `set_frame`.
    let panel: &NSPanel = unsafe { &*ns_window_ptr.cast::<NSPanel>() };
    let f = panel.frame();
    let drift = (f.origin.x - expected.0).abs().max((f.origin.y - expected.1).abs());
    if drift > 0.5 {
        println!("[notch] panel was moved by {drift:.0}px -- snapping back to the notch");
        set_frame(&window, expected);
    }
}

/// Orders the panel front again without changing its layout, when it is
/// meant to be showing. From any thread; the AppKit calls happen on the
/// main one. Used after a Space switch and when something new lands in
/// the island (a meeting offer), so the reader sees it wherever they are.
pub fn re_present(app: &AppHandle) {
    let a = app.clone();
    let _ = app.run_on_main_thread(move || re_present_on_main(&a));
}

fn re_present_on_main(app: &AppHandle) {
    if EXPECTED_FRAME.lock().unwrap().is_none() {
        return;
    }
    let Some(window) = app.get_webview_window(WINDOW_LABEL) else { return };
    present_silently(&window);
}

#[cfg(windows)]
fn present_silently(window: &tauri::WebviewWindow) {
    // Click-through unless the cursor is inside the painted island --
    // see `update_pointer`, which is the only thing that flips this.
    let _ = window.set_ignore_cursor_events(!POINTER_INSIDE.load(Ordering::SeqCst));
    crate::win_panel::show_quietly(window);
}

#[cfg(target_os = "macos")]
fn present_silently(window: &tauri::WebviewWindow) {
    let Ok(ns_window_ptr) = window.ns_window() else {
        let _ = window.show();
        return;
    };
    // SAFETY: the live `NSPanel*` backing this Tauri window (converted from
    // `NSWindow` at startup by `convert_to_nonactivating_panel`), valid for
    // as long as the window is.
    let panel: &NSPanel = unsafe { &*ns_window_ptr.cast::<NSPanel>() };
    // Click-through unless the cursor is inside the painted island -- see
    // `update_pointer`, which is the only thing that flips this.
    panel.setIgnoresMouseEvents(!POINTER_INSIDE.load(Ordering::SeqCst));
    panel.setOpaque(false);
    panel.setBackgroundColor(Some(&objc2_app_kit::NSColor::clearColor()));
    panel.orderFrontRegardless();
}

/// First layout plus a re-layout whenever the screen configuration changes
/// (external display plugged or unplugged, lid closed, resolution change,
/// a Space going fullscreen -- every one of these can add or remove the
/// notch or move the menu bar).
#[cfg(windows)]
pub fn install(app: AppHandle) {
    apply(&app);
    std::thread::spawn(move || {
        let mut ticks: u32 = 0;
        let mut seen: Option<((f64, f64, f64, f64), f64)> = None;
        loop {
            std::thread::sleep(std::time::Duration::from_millis(50));
            ticks = ticks.wrapping_add(1);
            if EXPECTED_FRAME.lock().unwrap().is_some() {
                update_pointer(&app);
            }
            // Every two seconds: a screen plugged in or out, a new
            // resolution or scale, or a taskbar that moved changes the
            // work area, and the pill is laid out again; a window that
            // was moved is put back.
            if ticks % 40 == 0 {
                let Some(window) = app.get_webview_window(WINDOW_LABEL) else { continue };
                let now = measure(&window);
                if seen.is_some() && now != seen {
                    println!("[notch] the screen changed -- re-laying out");
                    apply(&app);
                } else {
                    snap_back(&app);
                }
                seen = now;
            }
        }
    });
    println!("[notch] watching the screen and the cursor");
}

#[cfg(target_os = "macos")]
pub fn install(app: AppHandle) {
    apply(&app);

    use block2::RcBlock;
    use objc2_app_kit::{
        NSApplicationDidChangeScreenParametersNotification, NSWindowDidMoveNotification, NSWorkspace,
        NSWorkspaceActiveSpaceDidChangeNotification,
    };
    use objc2_foundation::{NSNotification, NSNotificationCenter};
    use std::ptr::NonNull;

    let center = NSNotificationCenter::defaultCenter();

    // Displays changed: re-measure everything.
    let a = app.clone();
    let on_screens = RcBlock::new(move |_note: NonNull<NSNotification>| {
        println!("[notch] screen parameters changed -- re-laying out");
        apply(&a);
    });
    // Our panel moved (macOS does this on its own after display or Space
    // changes): put it back. Only our panel -- every window's move lands
    // here, and the object is how they are told apart.
    let a = app.clone();
    let on_move = RcBlock::new(move |note: NonNull<NSNotification>| {
        // SAFETY: the notification is live for the duration of the block.
        let object = unsafe { note.as_ref() }.object();
        let ours = object
            .map(|o| objc2::rc::Retained::as_ptr(&o) as usize == NOTCH_PANEL_PTR.load(Ordering::SeqCst))
            .unwrap_or(false);
        if ours {
            snap_back(&a);
        }
    });
    // Space switched: put the panel back where it belongs AND order it
    // front again. Joining all Spaces is declared, but a panel ordered
    // front once on the desktop was not seen over a full-screen Meet on
    // 2026-09-22 while the meeting offer sat in it unanswered; ordering
    // again after the switch is what a Spotlight-style panel does too.
    let a = app.clone();
    let on_space = RcBlock::new(move |_note: NonNull<NSNotification>| {
        snap_back(&a);
        re_present_on_main(&a);
    });

    // Cursor tracking for click-through (see `update_pointer`). The global
    // monitor sees the cursor while another app has it; the local one
    // while this app does (a global monitor never sees its own app's
    // events). Both just re-evaluate where the cursor is.
    let a = app.clone();
    let on_global_mouse = RcBlock::new(move |_e: NonNull<NSEvent>| update_pointer(&a));
    let a = app.clone();
    let on_local_mouse = RcBlock::new(move |e: NonNull<NSEvent>| -> *mut NSEvent {
        update_pointer(&a);
        e.as_ptr()
    });
    let mouse_mask = objc2_app_kit::NSEventMask::MouseMoved
        | objc2_app_kit::NSEventMask::LeftMouseDragged
        | objc2_app_kit::NSEventMask::LeftMouseUp;

    // SAFETY: standard notification-observer registrations; each block
    // matches the expected `Fn(NonNull<NSNotification>)` shape and outlives
    // the app (blocks and tokens are intentionally leaked below).
    unsafe {
        let t1 = center.addObserverForName_object_queue_usingBlock(
            Some(NSApplicationDidChangeScreenParametersNotification),
            None,
            None,
            &on_screens,
        );
        let t2 = center.addObserverForName_object_queue_usingBlock(Some(NSWindowDidMoveNotification), None, None, &on_move);
        // NSWorkspace posts its notifications on its OWN center.
        let t3 = NSWorkspace::sharedWorkspace().notificationCenter().addObserverForName_object_queue_usingBlock(
            Some(NSWorkspaceActiveSpaceDidChangeNotification),
            None,
            None,
            &on_space,
        );
        let m1 = NSEvent::addGlobalMonitorForEventsMatchingMask_handler(mouse_mask, &on_global_mouse);
        let m2 = NSEvent::addLocalMonitorForEventsMatchingMask_handler(mouse_mask, &on_local_mouse);
        std::mem::forget(t1);
        std::mem::forget(t2);
        std::mem::forget(t3);
        std::mem::forget(m1);
        std::mem::forget(m2);
    }
    std::mem::forget(on_screens);
    std::mem::forget(on_move);
    std::mem::forget(on_space);
    std::mem::forget(on_global_mouse);
    std::mem::forget(on_local_mouse);
    println!("[notch] observers installed (screens, moves, spaces, cursor)");
}
