//! Look and explain. Holding ⌥A (a tap still opens Talk) brings up a
//! clear layer over the screen: the person circles what they mean and asks
//! out loud. Only the circled area is pictured. gpt-6.2-sol answers with a
//! drawing plan (what to say, where to point, a card that builds step by
//! step), the layer draws it in time with Talk's voice, and the whole
//! explanation is kept as an Ask Jelly chat.
//!
//! Nothing is read until the key is held; never-read apps are never
//! pictured; while Jelly takes its own picture the layer shows only its
//! board, so a circle on the board asks about the board (screenshots see
//! the layer).

#[cfg(target_os = "macos")]
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

#[cfg(target_os = "macos")]
use objc2_app_kit::{NSEvent, NSPanel, NSScreen, NSWindowSharingType};
#[cfg(target_os = "macos")]
use objc2_foundation::MainThreadMarker;
use tauri::{AppHandle, Emitter, Manager};

pub const WINDOW_LABEL: &str = "look";
/// How long ⌥A is held before the layer comes up (a tap is Talk's).
const HOLD_MS: u64 = 350;
/// A circled area answers questions for this long.
const REGION_FRESH: Duration = Duration::from_secs(300);

/// ⌥A is down right now.
static HOLD: AtomicBool = AtomicBool::new(false);
/// The layer is up (circling, thinking or drawing).
static ACTIVE: AtomicBool = AtomicBool::new(false);
/// The cursor draws (⌥A held, nothing circled yet).
static CIRCLING: AtomicBool = AtomicBool::new(false);
/// An explanation is being worked out.
static THINKING: AtomicBool = AtomicBool::new(false);

#[derive(Clone)]
pub struct Region {
    /// Global screen points, top-left origin (the layer's own coordinates).
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
    pub jpeg: Vec<u8>,
    pub img_w: u32,
    pub img_h: u32,
    pub app: String,
    /// The app in front when the area was circled: the drawing shows only
    /// while it still is.
    pub pid: i32,
    pub at: Instant,
}

static REGION: Mutex<Option<Region>> = Mutex::new(None);
/// The card's place on the layer, so the mouse can reach it (its close
/// button) while every other click goes through to the apps underneath.
static CARD_RECT: Mutex<Option<(f64, f64, f64, f64)>> = Mutex::new(None);
static POINTER_IN_CARD: AtomicBool = AtomicBool::new(false);
/// The main (menu bar) screen's height in points, for turning AppKit's
/// bottom-up cursor position into the layer's top-down one. Read on the
/// main thread when the layer is placed.
static PRIMARY_H: Mutex<f64> = Mutex::new(0.0);
static PRIMARY_W: Mutex<f64> = Mutex::new(0.0);
/// Where the cursor went while ⌥A was held (layer points), and when the
/// circling began: whatever they said from then on is the question.
static PATH: Mutex<Vec<(f64, f64)>> = Mutex::new(Vec::new());
static CIRCLE_AT: Mutex<Option<Instant>> = Mutex::new(None);
/// Let go, the area is being pictured: a question Talk passes on now is
/// kept for it, never answered from the area circled before.
static PICTURING: AtomicBool = AtomicBool::new(false);
static PENDING_Q: Mutex<Option<String>> = Mutex::new(None);
/// Talk set a question aside while ⌘⌥ was held and nothing was circled yet:
/// let go without a circle and it is handed back to be answered as usual
/// (live 2026-11-03: "Looking, sir", then Ask Jelly closed with no answer).
static HELD_ASK: AtomicBool = AtomicBool::new(false);

#[cfg(target_os = "macos")]
fn panel(app: &AppHandle) -> Option<&'static NSPanel> {
    let w = app.get_webview_window(WINDOW_LABEL)?;
    let ptr = w.ns_window().ok()?;
    // SAFETY: the live NSPanel backing the look window (converted at build).
    Some(unsafe { &*ptr.cast::<NSPanel>() })
}

/// Windows: the layer is an always-on-top window that is shown without
/// taking the keyboard. Its methods carry the Mac panel's names so the
/// code that shows, hides and un-clicks it reads one way.
#[cfg(windows)]
struct Layer(tauri::WebviewWindow);

/// Screen pixels per layer point on the main screen. The layer draws in
/// points; the cursor and the picture are in pixels.
#[cfg(windows)]
static SCALE: Mutex<f64> = Mutex::new(1.0);

#[cfg(windows)]
fn panel(app: &AppHandle) -> Option<Layer> {
    app.get_webview_window(WINDOW_LABEL).map(Layer)
}

#[cfg(windows)]
#[allow(non_snake_case)]
impl Layer {
    fn hwnd(&self) -> Option<windows::Win32::Foundation::HWND> {
        self.0.hwnd().ok().map(|h| windows::Win32::Foundation::HWND(h.0 as *mut core::ffi::c_void))
    }

    fn setIgnoresMouseEvents(&self, ignores: bool) {
        let _ = self.0.set_ignore_cursor_events(ignores);
    }

    fn orderOut(&self, _sender: Option<()>) {
        let _ = self.0.hide();
    }

    /// Shown above everything without coming to the front as an app:
    /// whatever the person was typing in keeps the keyboard.
    fn orderFrontRegardless(&self) {
        use windows::Win32::UI::WindowsAndMessaging::{SetWindowPos, ShowWindow, HWND_TOPMOST, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SW_SHOWNOACTIVATE};
        let Some(hwnd) = self.hwnd() else { return };
        // SAFETY: plain calls on our own live window.
        unsafe {
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            let _ = SetWindowPos(hwnd, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
        }
    }
}

/// Sizes the layer to the main screen, above other windows, ignoring the
/// mouse until it is needed, and never taking the keyboard on a click.
#[cfg(windows)]
pub fn install(app: &AppHandle) {
    use windows::Win32::UI::WindowsAndMessaging::{GetWindowLongW, SetWindowLongW, GWL_EXSTYLE, WS_EX_NOACTIVATE};
    let Some(p) = panel(app) else { return };
    if let Ok(Some(screen)) = p.0.primary_monitor() {
        let scale = screen.scale_factor().max(0.1);
        let (size, at) = (*screen.size(), *screen.position());
        *SCALE.lock().unwrap() = scale;
        *PRIMARY_W.lock().unwrap() = size.width as f64 / scale;
        *PRIMARY_H.lock().unwrap() = size.height as f64 / scale;
        let _ = p.0.set_position(tauri::PhysicalPosition::new(at.x, at.y));
        let _ = p.0.set_size(tauri::PhysicalSize::new(size.width, size.height));
    }
    p.setIgnoresMouseEvents(true);
    let _ = p.0.set_always_on_top(true);
    if let Some(hwnd) = p.hwnd() {
        // SAFETY: reads and sets one style word of our own window.
        unsafe {
            let style = GetWindowLongW(hwnd, GWL_EXSTYLE);
            SetWindowLongW(hwnd, GWL_EXSTYLE, style | WS_EX_NOACTIVATE.0 as i32);
        }
    }
}

/// Sizes the layer to the main screen, above full-screen apps, and ignoring
/// the mouse until it is needed.
#[cfg(target_os = "macos")]
pub fn install(app: &AppHandle) {
    let Some(p) = panel(app) else { return };
    if let Some(mtm) = MainThreadMarker::new() {
        // The first screen holds the menu bar and the global origin.
        if let Some(screen) = NSScreen::screens(mtm).firstObject() {
            let frame = screen.frame();
            *PRIMARY_H.lock().unwrap() = frame.size.height;
            *PRIMARY_W.lock().unwrap() = frame.size.width;
            p.setFrame_display(frame, false);
        }
    }
    // Seen in screenshots and screen shares, so the board can be
    // screenshotted. Hidden only while Jelly takes its own
    // picture of the circled area (`picture_area`).
    p.setSharingType(NSWindowSharingType::ReadOnly);
    p.setIgnoresMouseEvents(true);
    p.setLevel(1000); // above menus and full-screen video
    // A panel made non-activating after it was built can still activate the
    // app on a click (AppKit keeps the old window-server flag); this
    // private switch sets it for real. Asked only when it exists.
    unsafe {
        let sel = objc2::sel!(_setPreventsActivation:);
        let responds: bool = objc2::msg_send![p, respondsToSelector: sel];
        if responds {
            let _: () = objc2::msg_send![p, _setPreventsActivation: true];
        }
    }
}

fn set_mouse(app: &AppHandle, takes: bool) {
    let app2 = app.clone();
    let _ = app.run_on_main_thread(move || {
        if let Some(p) = panel(&app2) {
            p.setIgnoresMouseEvents(!takes);
        }
    });
}

fn show(app: &AppHandle) {
    let app2 = app.clone();
    let _ = app.run_on_main_thread(move || {
        install(&app2);
        if let Some(p) = panel(&app2) {
            if CIRCLING.load(Ordering::SeqCst) || !AWAY.load(Ordering::SeqCst) {
                p.orderFrontRegardless();
            }
        }
    });
}

/// Puts the layer away and forgets the drawing (not the circled area, which
/// follow-ups reuse).
pub fn clear(app: &AppHandle) {
    // Whatever was being worked out or said stops with it.
    cancel_explanations();
    ACTIVE.store(false, Ordering::SeqCst);
    BOARD_UP.store(false, Ordering::SeqCst);
    AWAY.store(false, Ordering::SeqCst);
    CIRCLING.store(false, Ordering::SeqCst);
    *CARD_RECT.lock().unwrap() = None;
    let _ = app.emit("look-mode", serde_json::json!({ "mode": "idle" }));
    let app2 = app.clone();
    let _ = app.run_on_main_thread(move || {
        if let Some(p) = panel(&app2) {
            p.setIgnoresMouseEvents(true);
            p.orderOut(None);
        }
    });
}

/// ⌥A went down (lib.rs `ptt_pressed`): after HOLD_MS still down, the layer
/// comes up and the cursor draws.
pub fn hold_started(app: &AppHandle) {
    HOLD.store(true, Ordering::SeqCst);
    let app = app.clone();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(HOLD_MS));
        if !HOLD.load(Ordering::SeqCst) {
            return;
        }
        // Both kinds of explanation switched off (Settings › Features,
        // 2026-11-24): holding only asks, nothing is circled.
        if !crate::user_features::look_any_on(&app.state::<crate::storage::Storage>()) {
            return;
        }
        ACTIVE.store(true, Ordering::SeqCst);
        CIRCLING.store(true, Ordering::SeqCst);
        *CARD_RECT.lock().unwrap() = None;
        PATH.lock().unwrap().clear();
        AWAY.store(false, Ordering::SeqCst);
        *CIRCLE_AT.lock().unwrap() = Some(Instant::now());
        show(&app);
        // The layer never takes the mouse while circling: the cursor is
        // followed here, and a click on the layer brought Smart Jelly to the
        // front.
        set_mouse(&app, false);
        let _ = app.emit("look-mode", serde_json::json!({ "mode": "circle" }));
        crate::modifier_chord::log("[look] circling");
        crate::agent::note_circling();
        follow_cursor(app);
    });
}

/// The cursor, in layer points (top-left origin).
#[cfg(windows)]
fn cursor() -> (f64, f64) {
    let mut at = windows::Win32::Foundation::POINT::default();
    // SAFETY: writes one POINT.
    let _ = unsafe { windows::Win32::UI::WindowsAndMessaging::GetCursorPos(&mut at) };
    let scale = *SCALE.lock().unwrap();
    (at.x as f64 / scale, at.y as f64 / scale)
}

/// The cursor, in layer points (top-left origin).
#[cfg(target_os = "macos")]
fn cursor() -> (f64, f64) {
    let loc = NSEvent::mouseLocation();
    let h = *PRIMARY_H.lock().unwrap();
    (loc.x, if h > 0.0 { h - loc.y } else { loc.y })
}

/// While ⌥A is held the cursor draws, button down or not (drawing only on
/// a drag meant moving the cursor drew nothing). Each new point goes to
/// the layer.
fn follow_cursor(app: AppHandle) {
    std::thread::spawn(move || {
        let mut last = (f64::NAN, f64::NAN);
        while CIRCLING.load(Ordering::SeqCst) {
            let (x, y) = cursor();
            if last.0.is_nan() || (x - last.0).abs() + (y - last.1).abs() >= 2.0 {
                last = (x, y);
                PATH.lock().unwrap().push((x, y));
                let _ = app.emit("look-path", serde_json::json!({ "x": x, "y": y }));
            }
            std::thread::sleep(Duration::from_millis(16));
        }
    });
}

/// How far round its own middle a path goes, in radians.
fn swept(path: &[(f64, f64)], cx: f64, cy: f64) -> f64 {
    let mut total = 0.0;
    let mut last: Option<f64> = None;
    for &(x, y) in path {
        // Right at the middle the angle jumps about; those points say nothing.
        if (x - cx).hypot(y - cy) < 3.0 {
            continue;
        }
        let a = (y - cy).atan2(x - cx);
        if let Some(l) = last {
            let mut d = a - l;
            while d > std::f64::consts::PI {
                d -= 2.0 * std::f64::consts::PI;
            }
            while d < -std::f64::consts::PI {
                d += 2.0 * std::f64::consts::PI;
            }
            total += d;
        }
        last = Some(a);
    }
    total.abs()
}

/// A circle goes most of the way round (2026-11-02: moving the
/// cursor to the tour's Next button while holding ⌘⌥ was taken as circling
/// 487x300, and Look explained over the tour). A move, an L or a U-turn
/// sweeps half to three quarters of a turn; even a sloppy circle sweeps
/// more than this.
const CIRCLE_SWEEP: f64 = 1.6 * std::f64::consts::PI;

/// The area the cursor went round, padded and kept on the screen; None for
/// a cursor that barely moved or only moved somewhere without going round.
fn path_area(path: &[(f64, f64)]) -> Option<(f64, f64, f64, f64)> {
    if path.len() < 4 {
        return None;
    }
    let (mut x0, mut y0, mut x1, mut y1) = (f64::MAX, f64::MAX, f64::MIN, f64::MIN);
    for &(x, y) in path {
        x0 = x0.min(x);
        y0 = y0.min(y);
        x1 = x1.max(x);
        y1 = y1.max(y);
    }
    if x1 - x0 < 24.0 || y1 - y0 < 24.0 {
        return None;
    }
    if swept(path, (x0 + x1) / 2.0, (y0 + y1) / 2.0) < CIRCLE_SWEEP {
        return None;
    }
    let pad = 8.0;
    let (x, y) = ((x0 - pad).max(0.0), (y0 - pad).max(0.0));
    Some((x, y, x1 + pad - x, y1 + pad - y))
}

/// ⌥A came up (lib.rs `ptt_released`). Nothing circled: the layer goes; the
/// held question goes to Talk as before. Circled: the layer stays for the
/// answer, letting clicks through.
pub fn hold_ended(app: &AppHandle) {
    HOLD.store(false, Ordering::SeqCst);
    if !CIRCLING.swap(false, Ordering::SeqCst) {
        return;
    }
    let area = path_area(&PATH.lock().unwrap());
    // How the cursor moved, in the shortcuts log: "circling does not work
    // sometimes" (a report on Windows) can be answered from it.
    {
        let path = PATH.lock().unwrap();
        let (x0, x1) = path.iter().fold((f64::MAX, f64::MIN), |a, p| (a.0.min(p.0), a.1.max(p.0)));
        let (y0, y1) = path.iter().fold((f64::MAX, f64::MIN), |a, p| (a.0.min(p.1), a.1.max(p.1)));
        let turn = if path.is_empty() { 0.0 } else { swept(&path, (x0 + x1) / 2.0, (y0 + y1) / 2.0) / (2.0 * std::f64::consts::PI) };
        crate::modifier_chord::log(&format!("[look] let go: {} point(s), {:.0}x{:.0}, {:.2} of a turn, {}", path.len(), (x1 - x0).max(0.0), (y1 - y0).max(0.0), turn, if area.is_some() { "a circle" } else { "not a circle" }));
    }
    let Some((x, y, w, h)) = area else {
        if BOARD_UP.load(Ordering::SeqCst) || THINKING.load(Ordering::SeqCst) {
            // Held to ask a follow-up by voice: the board stays (it once
            // vanished whenever ⌥A was held again), and so
            // does an explanation still being worked out ("is it ready?").
            println!("[look] let go without circling: the board stays");
            set_mouse(app, false);
            // Still being worked out: its "Drawing it…" note comes back.
            let mode = if BOARD_UP.load(Ordering::SeqCst) { "render" } else { "thinking" };
            let _ = app.emit("look-mode", serde_json::json!({ "mode": mode }));
            start_pointer_watch(app.clone());
        } else {
            println!("[look] let go without circling anything (no loop drawn)");
            clear(app);
            if HELD_ASK.swap(false, Ordering::SeqCst) {
                let since = CIRCLE_AT.lock().unwrap().unwrap_or_else(Instant::now);
                let said = crate::agent::said_since(since).unwrap_or_default();
                println!("[look] nothing circled: the held question goes back to Talk");
                crate::agent::answer_uncircled(&said);
            }
        }
        return;
    };
    set_mouse(app, false);
    HELD_ASK.store(false, Ordering::SeqCst);
    let since = CIRCLE_AT.lock().unwrap().unwrap_or_else(Instant::now);
    PICTURING.store(true, Ordering::SeqCst);
    *PENDING_Q.lock().unwrap() = None;
    let app = app.clone();
    std::thread::spawn(move || {
        let pictured = circle(&app, x, y, w, h);
        PICTURING.store(false, Ordering::SeqCst);
        if pictured.is_err() {
            return;
        }
        if let Some(q) = PENDING_Q.lock().unwrap().take() {
            explain(&app, &q);
            return;
        }
        // Asked while holding (push-to-talk): the words come in as ⌥A goes
        // up, or just after. Answered here, so Talk never reads the whole
        // window for it (live 2026-10-30: it called whats_in_front).
        let waited = Instant::now();
        while waited.elapsed() < Duration::from_millis(3_000) {
            if let Some(q) = crate::agent::said_since(since) {
                println!("[look] question heard while circling: {q}");
                explain(&app, &q);
                return;
            }
            std::thread::sleep(Duration::from_millis(150));
        }
        // Circled but nothing asked while holding: nothing is drawn, and
        // the area is forgotten (visuals only for a
        // circle AND a question in the same hold).
        println!("[look] circled but nothing was asked: put away");
        *REGION.lock().unwrap() = None;
        clear(&app);
    });
}

/// Whether Talk should leave the screen to the layer: circling, working
/// out an answer, or just circled.
pub fn busy() -> bool {
    CIRCLING.load(Ordering::SeqCst) || circled()
}

/// An area really was circled (being pictured, worked out, or just now),
/// not only the key held.
pub fn circled() -> bool {
    PICTURING.load(Ordering::SeqCst) || THINKING.load(Ordering::SeqCst) || REGION.lock().unwrap().as_ref().is_some_and(|r| r.at.elapsed() < Duration::from_secs(20))
}

/// ⌘⌥ is held and nothing is circled yet: whether they will circle is not
/// known until they let go, so the question waits for that.
pub fn holding_without_circle() -> bool {
    CIRCLING.load(Ordering::SeqCst) && !circled()
}

/// Talk set the question aside until the key comes up (agent.rs).
pub fn hold_question() {
    HELD_ASK.store(true, Ordering::SeqCst);
}

/// A self-test for the developer, never for the person: a file
/// `look-demo.txt` in the data folder ("x,y,w,h" then the question) runs
/// one look a few seconds after launch, with screenshots of it so it can
/// be checked. The file is removed as it is read.
pub fn demo_if_asked(app: &AppHandle) {
    // A test hook for staging and open builds, never production (the owner
    // asked for the open build to run it, 2026-12-18).
    if crate::storage::build_env().is_none() {
        return;
    }
    let path = crate::app_paths::db_dir().join("look-demo.txt");
    let Ok(text) = std::fs::read_to_string(&path) else { return };
    let _ = std::fs::remove_file(&path);
    let mut lines = text.lines();
    let nums: Vec<f64> = lines.next().unwrap_or("").split(',').filter_map(|n| n.trim().parse().ok()).collect();
    let question = lines.collect::<Vec<_>>().join(" ");
    // "topic" on the first line: nothing circled (show_how_it_works).
    let topic = text.lines().next().is_some_and(|l| l.trim() == "topic");
    if nums.len() != 4 && !topic {
        return;
    }
    let app = app.clone();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_secs(8));
        println!("[look] self-test: {nums:?} {question}");
        // Pictures of the whole screen while it plays, for checking.
        std::thread::spawn(|| {
            let dir = crate::app_paths::db_dir().join("look-demo");
            let _ = std::fs::create_dir_all(&dir);
            for n in 0..70 {
                std::thread::sleep(Duration::from_millis(1_500));
                #[cfg(target_os = "macos")]
                let _ = Command::new("/usr/sbin/screencapture").args(["-x", "-t", "jpg"]).arg(dir.join(format!("{n:02}.jpg"))).status();
                #[cfg(windows)]
                if let Ok(shot) = screen_shot() {
                    let _ = std::fs::write(dir.join(format!("{n:02}.jpg")), shot);
                }
            }
        });
        ACTIVE.store(true, Ordering::SeqCst);
        if topic {
            show_topic(&app, &question);
            // Asked again while it is built, as Talk does when a person
            // waits: it must say it is coming, not start a second one.
            std::thread::sleep(Duration::from_secs(6));
            println!("[look] self-test second call: {}", show_topic(&app, &question));
        } else if circle(&app, nums[0], nums[1], nums[2], nums[3]).is_ok() {
            // The app just launched and was in front: not the app to follow.
            if let Some(r) = REGION.lock().unwrap().as_mut() {
                r.pid = 0;
            }
            explain(&app, &question);
        }
    });
}

/// Whether a circled area is waiting for its question (for Talk's prompt).
pub fn circled_app() -> Option<String> {
    REGION.lock().unwrap().as_ref().filter(|r| r.at.elapsed() < REGION_FRESH).map(|r| r.app.clone())
}

/// The app whose window is under a point (front to back; the layer and
/// Jelly's other panels float above the normal windows and are not in the
/// list), for what the circle is of, with its process.
fn app_at(x: f64, y: f64) -> (String, i32) {
    crate::screen_look::windows()
        .into_iter()
        .find(|w| w.width > 0.0 && x >= w.x && x <= w.x + w.width && y >= w.y && y <= w.y + w.height && !w.app.is_empty() && w.app != "Window Server")
        .map(|w| (w.app, w.pid))
        .unwrap_or_else(|| ("the screen".to_string(), 0))
}

#[cfg(windows)]
fn front_pid() -> i32 {
    crate::capture::win_ax::front_pid()
}

/// Whether the system lets Jelly picture the screen. Windows asks no
/// permission for it.
#[cfg(windows)]
fn may_picture() -> bool {
    true
}

#[cfg(target_os = "macos")]
fn may_picture() -> bool {
    objc2_core_graphics::CGPreflightScreenCaptureAccess()
}

#[cfg(target_os = "macos")]
fn front_pid() -> i32 {
    objc2::rc::autoreleasepool(|_| objc2_app_kit::NSWorkspace::sharedWorkspace().frontmostApplication().map(|a| a.processIdentifier())).unwrap_or(0)
}

/// A board is on the screen (until closed): circling again keeps it, and a
/// follow-up knows what it said.
static BOARD_UP: AtomicBool = AtomicBool::new(false);
static LAST_BOARD: Mutex<Option<String>> = Mutex::new(None);

/// What Jelly itself has drawn over their screen now, in a few words, or
/// None. Talk could not see its own board, picture or references and said
/// "there aren't any visuals" while they were up.
pub fn drawn_now() -> Option<String> {
    if !BOARD_UP.load(Ordering::SeqCst) && !PICTURING.load(Ordering::SeqCst) {
        return None;
    }
    let board = LAST_BOARD.lock().unwrap().clone().unwrap_or_default();
    let title = board.split(": ").next().unwrap_or("").trim().to_string();
    Some(if title.is_empty() {
        "an explanation Jelly drew (a board or 3D model, with a picture and real references beside it)".to_string()
    } else {
        format!("Jelly's explanation \"{title}\" (a board or 3D model, with a picture of what it looks like and real references beside it)")
    })
}

static FOLLOWING_APP: AtomicBool = AtomicBool::new(false);
/// The circled app is not in front: the layer stays hidden.
static AWAY: AtomicBool = AtomicBool::new(false);

/// The drawing belongs to the app it explains (it once stayed
/// over the next app switched to). While the layer is up it hides when
/// another app comes to the front and comes back with the circled one.
/// Jelly's own windows coming forward change nothing.
fn follow_app(app: AppHandle) {
    if FOLLOWING_APP.swap(true, Ordering::SeqCst) {
        return;
    }
    std::thread::spawn(move || {
        let me = std::process::id() as i32;
        let mut away = AWAY.load(Ordering::SeqCst);
        while ACTIVE.load(Ordering::SeqCst) {
            let target = REGION.lock().unwrap().as_ref().map(|r| r.pid).unwrap_or(0);
            let front = front_pid();
            if target > 0 && front > 0 && front != me && !CIRCLING.load(Ordering::SeqCst) {
                let now_away = front != target;
                if now_away != away {
                    away = now_away;
                    AWAY.store(now_away, Ordering::SeqCst);
                    println!("[look] {}", if now_away { "another app in front: drawing hidden" } else { "back to the circled app: drawing shown" });
                    let app2 = app.clone();
                    let _ = app.run_on_main_thread(move || {
                        if let Some(p) = panel(&app2) {
                            if now_away {
                                p.orderOut(None);
                            } else {
                                p.orderFrontRegardless();
                            }
                        }
                    });
                }
            }
            std::thread::sleep(Duration::from_millis(250));
        }
        FOLLOWING_APP.store(false, Ordering::SeqCst);
    });
}

/// The size a picture is kept at: no wider than `max_w`, same shape.
#[cfg_attr(not(windows), allow(dead_code))]
fn fit_width(w: u32, h: u32, max_w: u32) -> (u32, u32) {
    if w <= max_w || w == 0 {
        return (w, h);
    }
    (max_w, ((h as u64 * max_w as u64 + w as u64 / 2) / w as u64).max(1) as u32)
}

/// A picture of one area of the screen, JPEG, no wider than 1,600 pixels,
/// with its size in pixels. Copied straight off the screen, as the Mac's
/// own tool does: what is pictured is what the person sees there.
#[cfg(windows)]
fn picture_area(x: f64, y: f64, w: f64, h: f64) -> Result<(Vec<u8>, u32, u32), String> {
    use windows::Win32::Graphics::Gdi::*;
    let scale = *SCALE.lock().unwrap();
    let (sx, sy) = ((x * scale).round() as i32, (y * scale).round() as i32);
    let (sw, sh) = (((w * scale).round() as i32).max(8), ((h * scale).round() as i32).max(8));
    let (ow, oh) = fit_width(sw as u32, sh as u32, 1600);
    let mut pixels = vec![0u8; ow as usize * oh as usize * 4];
    // SAFETY: every handle made here is released here; `pixels` holds
    // exactly the rows and bytes the header asks for.
    let copied = unsafe {
        let screen = GetDC(None);
        if screen.is_invalid() {
            return Err("the picture could not be taken".into());
        }
        let mem = CreateCompatibleDC(Some(screen));
        let bitmap = CreateCompatibleBitmap(screen, ow as i32, oh as i32);
        let before = SelectObject(mem, bitmap.into());
        // Smooth scaling, so small text stays readable when shrunk.
        SetStretchBltMode(mem, HALFTONE);
        let _ = SetBrushOrgEx(mem, 0, 0, None);
        let drawn = StretchBlt(mem, 0, 0, ow as i32, oh as i32, Some(screen), sx, sy, sw, sh, ROP_CODE(SRCCOPY.0 | CAPTUREBLT.0)).as_bool();
        // A bitmap is read back only when no drawing surface holds it.
        SelectObject(mem, before);
        let mut info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: ow as i32,
                // Negative: rows from the top down.
                biHeight: -(oh as i32),
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let rows = if drawn { GetDIBits(mem, bitmap, 0, oh, Some(pixels.as_mut_ptr() as *mut core::ffi::c_void), &mut info, DIB_RGB_COLORS) } else { 0 };
        let _ = DeleteObject(bitmap.into());
        let _ = DeleteDC(mem);
        ReleaseDC(None, screen);
        rows == oh as i32
    };
    if !copied {
        return Err("the picture could not be taken".into());
    }
    let mut jpeg = Vec::new();
    jpeg_encoder::Encoder::new(&mut jpeg, 75)
        .encode(&pixels, ow as u16, oh as u16, jpeg_encoder::ColorType::Bgra)
        .map_err(|_| "the picture could not be taken".to_string())?;
    if jpeg.len() < 1_000 {
        return Err("the picture came out empty".into());
    }
    Ok((jpeg, ow, oh))
}

/// A picture of one area of the screen, JPEG, no wider than 1,600 pixels,
/// with its size in pixels.
#[cfg(target_os = "macos")]
fn picture_area(x: f64, y: f64, w: f64, h: f64) -> Result<(Vec<u8>, u32, u32), String> {
    let dir = std::env::temp_dir().join(format!("jelly-look-{}", std::process::id()));
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let path = dir.join("area.jpg");
    let rect = format!("-R{},{},{},{}", x.round(), y.round(), w.round().max(8.0), h.round().max(8.0));
    let ok = Command::new("/usr/sbin/screencapture").args(["-x", "-t", "jpg", &rect]).arg(&path).status().map(|s| s.success()).unwrap_or(false);
    if !ok || !path.exists() {
        return Err("the picture could not be taken".into());
    }
    let _ = Command::new("/usr/bin/sips").args(["-Z", "1600", "-s", "formatOptions", "75"]).arg(&path).output();
    let dims = Command::new("/usr/bin/sips").args(["-g", "pixelWidth", "-g", "pixelHeight"]).arg(&path).output().map(|o| String::from_utf8_lossy(&o.stdout).to_string()).unwrap_or_default();
    let num = |key: &str| dims.lines().find(|l| l.contains(key)).and_then(|l| l.split(':').nth(1)).and_then(|v| v.trim().parse::<u32>().ok()).unwrap_or(0);
    let (iw, ih) = (num("pixelWidth"), num("pixelHeight"));
    let bytes = std::fs::read(&path).map_err(|e| e.to_string());
    let _ = std::fs::remove_file(&path);
    let bytes = bytes?;
    if bytes.len() < 1_000 || iw == 0 || ih == 0 {
        return Err("the picture came out empty".into());
    }
    Ok((bytes, iw, ih))
}

/// The whole main screen, for the staging self-test (#shot) to see what a
/// look drew.
pub fn screen_shot() -> Result<Vec<u8>, String> {
    let (w, h) = (*PRIMARY_W.lock().unwrap(), *PRIMARY_H.lock().unwrap());
    picture_area(0.0, 0.0, if w > 0.0 { w } else { 1512.0 }, if h > 0.0 { h } else { 982.0 }).map(|(b, ..)| b)
}

/// The layer drew a circle around (x, y, w, h), in screen points.
#[tauri::command(async)]
pub fn look_circled(app: AppHandle, x: f64, y: f64, w: f64, h: f64) -> Result<String, String> {
    let what = circle(&app, x, y, w, h)?;
    crate::agent::note_circled(&what);
    Ok(what)
}

/// Pictures the circled area and keeps it for the question.
fn circle(app: &AppHandle, x: f64, y: f64, w: f64, h: f64) -> Result<String, String> {
    if w < 16.0 || h < 16.0 {
        return Err("too small".into());
    }
    if !may_picture() {
        let _ = app.emit("look-mode", serde_json::json!({ "mode": "error", "text": "Jelly needs Screen Recording to look: Settings, Permissions." }));
        return Err("no screen recording".into());
    }
    let (what, _) = app_at(x + w / 2.0, y + h / 2.0);
    // The app in front when it was circled: the drawing hides once another
    // comes forward (a circled window can be visible without being front).
    let pid = front_pid();
    if crate::guard::never_read_app(&what) {
        let _ = app.emit("look-mode", serde_json::json!({ "mode": "error", "text": format!("{what} is one of the apps Jelly never reads.") }));
        return Err("never read".into());
    }
    // The layer shows only the board while the area is pictured: a circle
    // drawn on Jelly's own board asks about the board, and the dim, line,
    // pointer and marks are never in
    // what it reads.
    let _ = app.emit("look-mode", serde_json::json!({ "mode": "picturing" }));
    std::thread::sleep(Duration::from_millis(160));
    let pictured = picture_area(x, y, w, h);
    let (jpeg, img_w, img_h) = pictured.inspect_err(|e| {
        println!("[look] picture failed: {e}");
        let _ = app.emit("look-mode", serde_json::json!({ "mode": "error", "text": "Jelly couldn't see that area. Try again." }));
    })?;
    println!("[look] circled {w:.0}x{h:.0} in {what} ({} KB, {img_w}x{img_h})", jpeg.len() / 1024);
    *REGION.lock().unwrap() = Some(Region { x, y, w, h, jpeg, img_w, img_h, app: what.clone(), pid, at: Instant::now() });
    follow_app(app.clone());
    CIRCLING.store(false, Ordering::SeqCst);
    let _ = app.emit("look-mode", serde_json::json!({ "mode": "listening", "region": { "x": x, "y": y, "w": w, "h": h } }));
    Ok(what)
}

/// Where the card sits on the layer, so it can take the mouse.
#[tauri::command(async)]
pub fn look_card_rect(app: AppHandle, x: f64, y: f64, w: f64, h: f64) {
    let first = CARD_RECT.lock().unwrap().is_none();
    *CARD_RECT.lock().unwrap() = if w > 0.0 && h > 0.0 { Some((x, y, w, h)) } else { None };
    if first {
        println!("[look] board at {x:.0},{y:.0} {w:.0}x{h:.0} (active {}, circling {}, watching {})", ACTIVE.load(Ordering::SeqCst), CIRCLING.load(Ordering::SeqCst), WATCHING.load(Ordering::SeqCst));
    }
    start_pointer_watch(app);
}

/// A part of the 3D model was clicked: Jelly explains that part,
/// going deeper from the model on the screen.
#[tauri::command(async)]
pub fn look_ask_part(app: AppHandle, part: String, model: String) {
    println!("[look] asked about the {part} of the {model}");
    let q = format!("Tell me about the {part} of the {model}: what it is, what it does, and how it works with the parts around it. Keep the 3D model and light up this part.");
    explain(&app, &q);
}

/// An error inside the layer, written to the log (its console is not seen).
#[tauri::command(async)]
pub fn look_log(text: String) {
    println!("[look] layer: {}", text.chars().take(600).collect::<String>());
}

/// The card's close button, Esc on the layer, or the end of a drawing.
#[tauri::command(async)]
pub fn look_close(app: AppHandle) {
    println!("[look] closed from the board");
    clear(&app);
}

static WATCHING: AtomicBool = AtomicBool::new(false);

/// While a card is up: the layer takes the mouse only with the cursor on
/// the card, so the apps underneath keep every other click.
fn start_pointer_watch(app: AppHandle) {
    if WATCHING.swap(true, Ordering::SeqCst) {
        return;
    }
    std::thread::spawn(move || {
        while ACTIVE.load(Ordering::SeqCst) && !CIRCLING.load(Ordering::SeqCst) {
            let rect = *CARD_RECT.lock().unwrap();
            let inside = rect.is_some_and(|(x, y, w, h)| {
                let (cx, cy) = cursor();
                cx >= x && cx <= x + w && cy >= y && cy <= y + h
            });
            if POINTER_IN_CARD.swap(inside, Ordering::SeqCst) != inside {
                println!("[look] pointer {} the board", if inside { "over" } else { "off" });
                set_mouse(&app, inside);
            }
            std::thread::sleep(Duration::from_millis(80));
        }
        WATCHING.store(false, Ordering::SeqCst);
    });
}

/// The design skill: how to draw an explanation that is read at a glance.
pub const DESIGN_SKILL: &str = crate::named_prompt!("look.design_skill", include_str!("look_design_skill.md"));

/// The whole system prompt: what to send, then how to draw it well. The
/// same bytes every time, so it is cached.
pub fn look_system() -> String {
    format!("{LOOK_SYSTEM}{}\n\n{SCENE_IN_PLAN}\n\n{SCENE_GUIDE}\n\n{DESIGN_SKILL}", library_text())
}

/// The free 3D models we host (CC0 or public domain, checked one by one;
/// models3d.ts on the server): name and what it is, as the planner sees
/// them. Kept in step with what is uploaded under models3d/library/.
pub const LIBRARY: &[(&str, &str)] = &[
    ("astronaut", "an astronaut in a white spacesuit, realistic"),
    ("space_shuttle", "the Space Shuttle orbiter, realistic"),
    ("saturn_v", "the Saturn V moon rocket, realistic"),
    ("satellite", "an Earth-observation satellite with its solar panel, realistic"),
    ("earth", "the planet Earth with clouds, realistic"),
    ("heart", "a human heart, realistic anatomy"),
    ("person", "a man standing, simple low-poly"),
    ("car", "a sedan car, simple low-poly"),
    ("helicopter", "a helicopter, simple low-poly"),
    ("ship", "a cruise ship, simple low-poly"),
    ("dog", "a dog, low-poly"),
    ("cat", "a cat, blocky low-poly"),
    ("horse", "a horse, low-poly"),
    ("bird", "a bird, low-poly"),
    ("shark", "a shark, low-poly"),
    ("tree", "a tree, low-poly"),
];

fn library_text() -> String {
    if LIBRARY.is_empty() {
        return String::new();
    }
    let list = LIBRARY.iter().map(|(n, d)| format!("{n} ({d})")).collect::<Vec<_>>().join("; ");
    format!("\n\n{}", library_block(&list))
}

/// The library as the planner reads it, named, with the list as its value.
fn library_block(list: &str) -> String {
    crate::prompts::named("look.model_library", &[("list", list)], &format!("MODEL LIBRARY: free real models, ready at once. For an asset that is one of these, send \"model\": \"<name>\" instead of a \"prompt\" (a prompt may not be possible): {list}."))
}

/// The last scene written (its model's title and code): a follow-up about
/// the same model reuses it instead of writing it again.
static LAST_SCENE: Mutex<Option<(String, String, String)>> = Mutex::new(None);
/// The layer's word on the scene it was given: 0 waiting, 1 drawn, 2 failed.
static SCENE_STATE: AtomicU8 = AtomicU8::new(0);

/// A real 3D model for a scene (a figure built from shapes reads as a toy):
/// this Mac's own copy, or made through Smart Jelly's server (Tripo), which
/// keeps one per description for everyone. None when it cannot be had.
fn fetch_model(prompt: &str) -> Option<Vec<u8>> {
    use sha2::{Digest, Sha256};
    let library = prompt.strip_prefix("lib:");
    let dir = crate::app_paths::db_dir().join("models3d");
    let path = match library {
        Some(name) => dir.join("library").join(format!("{name}.glb")),
        None => {
            let norm = prompt.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase();
            dir.join(format!("{:x}.glb", Sha256::digest(norm.as_bytes())))
        }
    };
    if let Ok(b) = std::fs::read(&path) {
        if b.starts_with(b"glTF") {
            return Some(b);
        }
    }
    let token = crate::backend::session_token()?;
    let base = crate::backend::proxy_base_public();
    let started = Instant::now();
    let got = crate::rt::block_on(async {
        let res = reqwest::Client::new()
            .post(format!("{base}/v1/models3d"))
            .bearer_auth(&token)
            .header("x-jelly-purpose", "look_model")
            .json(&match library {
                Some(name) => serde_json::json!({ "library": name }),
                None => serde_json::json!({ "prompt": prompt }),
            })
            .timeout(Duration::from_secs(110))
            .send()
            .await
            .map_err(|e| e.to_string())?;
        let status = res.status().as_u16();
        let cache = res.headers().get("x-jelly-cache").and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
        let bytes = res.bytes().await.map_err(|e| e.to_string())?.to_vec();
        Ok::<_, String>((status, cache, bytes))
    });
    match got {
        Ok((200, cache, bytes)) if bytes.starts_with(b"glTF") => {
            println!("[look] model \"{prompt}\" ({cache}) {} KB in {} ms", bytes.len() / 1024, started.elapsed().as_millis());
            if let Some(parent) = path.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            let _ = std::fs::write(&path, &bytes);
            Some(bytes)
        }
        Ok((status, _, bytes)) => {
            println!("[look] model \"{prompt}\" not made ({status}): {}", String::from_utf8_lossy(&bytes[..bytes.len().min(200)]));
            None
        }
        Err(e) => {
            println!("[look] model \"{prompt}\" not reached: {e}");
            None
        }
    }
}

/// Writes the 3D scene for a plan's model as code (real gears and
/// pianos, showing how the thing really works): the plan
/// says what is said and which parts light up and move; the scene is the
/// real object, built and animated to match. None when it fails.
fn write_scene(question: &str, plan: &serde_json::Value) -> Option<String> {
    let model = plan.get("model")?;
    let parts: Vec<String> = model.get("parts")?.as_array()?.iter().map(|p| format!("- {} \"{}\" ({} at {})", p.get("id").and_then(|x| x.as_str()).unwrap_or(""), p.get("name").and_then(|x| x.as_str()).unwrap_or(""), p.get("shape").and_then(|x| x.as_str()).unwrap_or(""), p.get("pos").map(|x| x.to_string()).unwrap_or_default())).collect();
    let segs: Vec<String> = plan.get("segments").and_then(|x| x.as_array()).map(|a| a.iter().enumerate().map(|(i, sg)| {
        let mut line = format!("{i}. says \"{}\"; lights up {}", sg.get("say").and_then(|x| x.as_str()).unwrap_or(""), sg.get("show").map(|x| x.to_string()).unwrap_or_else(|| "[]".into()));
        for k in ["moves", "apart", "view"] {
            if let Some(v) = sg.get(k) { line.push_str(&format!("; {k} {v}")); }
        }
        line
    }).collect()).unwrap_or_default();
    let prompt = format!(
        "THEIR QUESTION: {}\nTHE MODEL: {}\nITS PARTS (use these ids with kit.part; the positions are the planner's rough layout, improve them to the real one):\n{}\nTHE SENTENCES, in order (seg = the index):\n{}",
        question,
        model.get("title").and_then(|x| x.as_str()).unwrap_or(""),
        parts.join("\n"),
        segs.join("\n"),
    );
    let started = Instant::now();
    let raw = crate::openai::generate_text(&scene_system(), &prompt, "look_scene").ok()?;
    let code = raw.trim().trim_start_matches("```javascript").trim_start_matches("```js").trim_start_matches("```").trim_end_matches("```").trim().to_string();
    println!("[look] scene written in {} ms: {} lines", started.elapsed().as_millis(), code.lines().count());
    (code.contains("kit.part") && code.len() > 200).then_some(code)
}

/// A picture of the scene as drawn, with the code it was drawn from.
static SNAPSHOT: Mutex<Option<(String, Vec<u8>)>> = Mutex::new(None);

/// The scene's own picture of itself, a moment after it was drawn.
#[tauri::command(async)]
pub fn look_scene_snapshot(data: String, code: String) {
    use base64::Engine;
    let b64 = data.split_once(',').map(|(_, b)| b).unwrap_or(&data);
    if let Ok(jpeg) = base64::engine::general_purpose::STANDARD.decode(b64) {
        *SNAPSHOT.lock().unwrap() = Some((code, jpeg));
    }
}

/// Jelly looks at the scene it drew and makes it right, so an unusual
/// ask does not get a poor drawing: the picture of it as drawn is judged against what was asked
/// and how the real thing looks; when it falls short, the scene is
/// rewritten once and drawn again. A rewrite that fails to draw gives the
/// first scene back.
fn review_scene(app: AppHandle, my: u64, question: String, plan: serde_json::Value, title: String, code: String, assets: serde_json::Map<String, serde_json::Value>) {
    std::thread::spawn(move || {
        let alive = || GEN.load(Ordering::SeqCst) == my && ACTIVE.load(Ordering::SeqCst);
        let t = Instant::now();
        let jpeg = loop {
            if let Some(j) = SNAPSHOT.lock().unwrap().take_if(|(c, _)| *c == code).map(|(_, j)| j) {
                break j;
            }
            if t.elapsed() > Duration::from_secs(10) || !alive() {
                println!("[look] scene not reviewed: no picture of it");
                return;
            }
            std::thread::sleep(Duration::from_millis(150));
        };
        let looks = plan.get("looks_like").and_then(|l| l.get("picture")).and_then(|p| p.as_str()).unwrap_or("");
        let say: Vec<String> = plan.get("segments").and_then(|s| s.as_array()).map(|a| a.iter().enumerate().map(|(i, s)| format!("{i}: {}", s.get("say").and_then(|x| x.as_str()).unwrap_or(""))).collect()).unwrap_or_default();
        let ids: Vec<String> = plan.get("model").and_then(|m| m.get("parts")).and_then(|p| p.as_array()).map(|a| a.iter().filter_map(|p| p.get("id").and_then(|x| x.as_str()).map(str::to_string)).collect()).unwrap_or_default();
        let prompt = format!(
            "WHAT THEY ASKED: {question}\nWHAT IT REALLY LOOKS LIKE: {}\nWHAT JELLY SAYS WHILE IT SHOWS (f.seg, sentence):\n{}\nPART IDS (keep every one, with kit.part): {}\nASSETS AVAILABLE (kit.asset): {}\n\nTHE SCENE'S CODE:\n{code}\n\nThe picture is this scene as it is drawn on their screen now.",
            if looks.is_empty() { "(not given)" } else { looks },
            say.join("\n"),
            ids.join(", "),
            assets.keys().cloned().collect::<Vec<_>>().join(", "),
        );
        let started = Instant::now();
        let Ok(raw) = crate::openai::generate_json_with_image(&review_system(), &prompt, &jpeg, "look_scene_review") else {
            println!("[look] scene review could not run");
            return;
        };
        let v: serde_json::Value = serde_json::from_str(raw.get(raw.find('{').unwrap_or(0)..=raw.rfind('}').unwrap_or(raw.len().saturating_sub(1))).unwrap_or("{}")).unwrap_or_default();
        let good = v.get("good").and_then(|g| g.as_bool()).unwrap_or(true);
        let problems: Vec<String> = v.get("problems").and_then(|p| p.as_array()).map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect()).unwrap_or_default();
        let better = v.get("scene").and_then(|x| x.as_str()).map(|c| c.trim().trim_start_matches("```javascript").trim_start_matches("```js").trim_start_matches("```").trim_end_matches("```").trim().to_string()).unwrap_or_default();
        println!("[look] scene reviewed in {} ms: {}{}", started.elapsed().as_millis(), if good { "looks right" } else { "redrawing" }, if problems.is_empty() { String::new() } else { format!(" ({})", problems.join("; ")) });
        if good || !better.contains("kit.part") || better.len() < 200 || !alive() {
            return;
        }
        if LAST_SCENE.lock().unwrap().as_ref().is_some_and(|(t, ..)| *t != title) {
            return;
        }
        SCENE_STATE.store(0, Ordering::SeqCst);
        let _ = app.emit("look-scene", serde_json::json!({ "title": title, "code": better, "assets": assets, "backdrop": BACKDROP.load(Ordering::SeqCst) }));
        let waited = Instant::now();
        while SCENE_STATE.load(Ordering::SeqCst) == 0 && waited.elapsed() < Duration::from_secs(16) && alive() {
            std::thread::sleep(Duration::from_millis(80));
        }
        if SCENE_STATE.load(Ordering::SeqCst) == 1 {
            println!("[look] better scene on screen ({} lines)", better.lines().count());
            let _ = std::fs::write(crate::app_paths::db_dir().join("looks").join("last-scene.js"), &better);
            if let Some(last) = LAST_SCENE.lock().unwrap().as_mut() {
                last.1 = better;
            }
        } else if alive() {
            println!("[look] the better scene did not draw; the first one is back");
            SCENE_STATE.store(0, Ordering::SeqCst);
            let _ = app.emit("look-scene", serde_json::json!({ "title": title, "code": code, "assets": assets, "backdrop": BACKDROP.load(Ordering::SeqCst) }));
        }
    });
}

const REVIEW_INTRO: &str = crate::named_prompt!("look.review_intro", "You wrote a 3D scene for Jelly's spoken explanation, and the picture shows it as drawn now on the person's screen. Look at it as they will, at a glance, and judge it hard:\n\
- Does it look like the real thing (as it is in its source, film or real life): its shape and proportions, its colours, materials and light, its scale against what is around it, the details people recognise it by? A toy of boxes, flat slabs and floating rings is wrong.\n\
- Is it composed like a good film still or technical illustration: the subject in view, large enough, not cut off, not lost in fog, darkness or glare, the camera where a person would stand, the horizon level?\n\
- Is anything broken: parts floating apart, holes, pieces inside each other, a camera under the ground, a wrong colour, an empty frame, the subject tiny or off centre, a part being explained out of view?\n\
- Flat grey in the picture is see-through: the scene floats over their screen there, by design. Never add a background, sky, backdrop or sphere behind the scene for it; with kit.style({ space: true }) the space around the subject is meant to be clear.\n\
If it already looks right, answer {\"good\": true}. Otherwise answer {\"good\": false, \"problems\": [\"the 3 to 6 most visible problems, worst first, each a short line\"], \"scene\": \"the WHOLE corrected code\"}: fix every problem using the kit (worlds, oceans, terrain, planets, clouds, particles, assets, kit.fly), keep every part id with kit.part and the timing on f.seg, and keep what already works. JSON only.");

fn review_system() -> String {
    format!("{SCENE_INTRO}\n\n{SCENE_GUIDE}\n\n{REVIEW_INTRO}\n\n{DESIGN_SKILL}")
}

/// The layer drew the scene, or could not (then the parts model stays).
#[tauri::command(async)]
pub fn look_scene_status(ok: bool, why: String) {
    println!("[look] scene {}{}", if ok { "drawn" } else { "failed: " }, why);
    SCENE_STATE.store(if ok { 1 } else { 2 }, Ordering::SeqCst);
}

/// How a 3D scene is written: what the kit gives and how to build the
/// real thing. Shared by the planner (which writes the scene with its
/// plan) and the standalone scene writer.
pub const SCENE_GUIDE: &str = crate::named_prompt!("look.scene_guide", "WHAT YOU HAVE\n\
- kit.part(id, object3D): a part the plan names (labelled, lit while said, clickable). Use EXACTLY the plan's ids, every one of them. Returns the object.\n\
- kit.add(object3D): anything else (detail, a base, decoration).\n\
- kit.mat(kind, color?): materials. kinds: paint, steel, metal, aluminium, brass, gold, copper, bronze, ruby, glass, rubber, plastic, wood, enamel, glow. Real colours on what is explained, quiet grey on the rest.\n\
- kit.gear({ radius, teeth, thickness, hole, spokes, toothDepth, material }): a gear with real teeth, lying flat (axis y), centred.\n\
- kit.spiral({ inner, outer, turns, width, material }): a flat spiral (hairspring), axis y. kit.helix({ radius, length, turns, width, material }): a coil spring, axis y.\n\
- kit.ring(outer, inner, height, material): a ring (case, bezel, bearing), axis y.\n\
- kit.dial({ radius, ticks, majorEvery, numerals, start, sweep, face, tickColor, numeralColor, numeralSize }): a clock, watch, gauge, speedometer or compass face with every tick and numeral placed exactly, lying flat (axis y), 12 o'clock toward -z. ALWAYS use it for any dial: never place ticks or numbers yourself, because hand-placed ticks come out crooked.\n\
- kit.hand({ length, width, tail, shape: \"baton\" | \"sword\" | \"needle\", material }): a clock or gauge hand pivoted at its own centre, pointing at 12. Put its centre on the dial's centre pin.\n\
- kit.clockwise(object, degrees): turns a flat part clockwise as seen from above, by degrees from 12 o'clock. ALWAYS turn hands, dials and knobs with it, also in kit.onFrame (a tick: kit.clockwise(second, Math.floor(f.t) * 6)); clockwise is a NEGATIVE rotation about y, and turning by hand is how a second hand ends up running backwards.\n\
- kit.roundedBox(width, height, depth, radius, material): rounded bodies, keys, devices (height is y).\n\
- kit.arrow([x,y,z], [x,y,z], { color, radius, bend }): a flow or force arrow.\n\
- kit.text(string, { size, color, bold, flat }): text in the scene (note names, dial numbers); flat: true lies on the x-z plane.\n\
- kit.style({ space: true }): for things made of light (a black hole, a star, the sun, a nebula, a galaxy, fire, lightning, neon, a laser): a glow round everything bright, no outline, no shadow, just the thing over their screen (sky: true draws space and stars around it; it is shown only when their own words asked for that, see \"backdrop\"). Call it first.\n\
- kit.blackHole({ size, tilt, spin, brightness }): a black hole rendered as it really looks, light traced and bent by its gravity, the way the best film renderings show it: the shadow, the photon ring, the hot disk with its brighter approaching side, and its image arching over and under the shadow. ALWAYS use it for any black hole; never build one from rings. It returns { group, shadow, disk, ring, lensed }: name them with kit.part (kit.part(\"shadow\", bh.shadow)). View it nearly edge on: kit.view([0, 0.1, 1]).\n\
- kit.asset(id, { size, turn }): the real model made for one of your \"assets\", standing on y = 0, centred, its largest side \"size\" long, turned \"turn\" degrees about y; a plain stand-in of that size when it could not be made. Name it with kit.part, move and animate it like any object. NEVER build a person, animal, vehicle or spacecraft from capsules and boxes: ask for it as an asset.\n\
- WORLDS (a place, a landscape, the sea, a planet's surface, weather, a scene from a film):\n\
\x20\x20- kit.world({ sky, sun, fog, size, stars, exposure }): call it FIRST for any place. The whole frame becomes the picture, like a film still: a real sky all round with its sun and haze, fog toward the horizon, light and reflections from that sky, no outline. sky: \"day\" | \"dusk\" | \"night\" | \"overcast\" | \"storm\" | \"alien\", or { top, horizon, ground } colours; sun: [x, y, z] toward the sun (low for dawn and dusk; behind the viewer lights what they look at, in front of them makes silhouettes and glare); fog 0 to 1; size: how big the part of the world the view is about is, in your units (the view is framed on it, not on the sea or land that runs to the horizon).\n\
\x20\x20- kit.ocean({ size, waveHeight, waveLength, color, choppy, speed, foam }): open water to the horizon with real moving waves, ripples, glints and foam. Returns { mesh, heightAt(x, z) } to float things on it. Make size 10 to 20 times the world size.\n\
\x20\x20- kit.terrain({ size, height, roughness, colors: { low, mid, high, peak }, shape(x, z), valley, seed }): land with real relief, painted by height and steepness (grass, rock, snow; give sand, red rock, ice for deserts, Mars, ice worlds). By default the middle is a lower valley with the relief rising round it; shape returns your own height 0 to 1 (a crater rim, a ridge, a river valley). Returns { mesh, heightAt(x, z) } to set things on the ground. Make size 8 to 12 times the world size and height a third to the whole world size for hills, more for mountains.\n\
\x20\x20- kit.surface({ size, segments, height(x, z, t), moving, water, color, roughness, opacity, ripple, foam }): any surface from a height function, reshaped every frame when moving (a wave wall rolling in, a dune, lava, cloth). Return a height below the ground or sea where it should not show, so it only rises where the feature is.\n\
\x20\x20- kit.planet({ radius, kind: \"rocky\" | \"ocean\" | \"earth\" | \"ice\" | \"desert\" | \"lava\" | \"gas\", colors, atmosphere, clouds, rings: { inner, outer, color }, seed }): a whole planet or moon on its own over their screen; with kit.style({ space: true }), not kit.world.\n\
\x20\x20- kit.clouds({ count, area: [x, y, z], center, color, opacity, puff, wind: [x, z] }): soft clouds, mist and smoke banks (storm clouds dark grey, sunset clouds tinted by it).\n\
\x20\x20- kit.particles({ kind: \"rain\" | \"snow\" | \"dust\" | \"sparks\" | \"embers\" | \"bubbles\" | \"stars\", count, area, center, color, size, speed }): weather and other many small moving things.\n\
\x20\x20- kit.noise(x, y, z) and kit.fbm(x, y, z, octaves): smooth natural noise, for shaping rocks, dunes, crests, bark and anything organic instead of perfect geometric shapes.\n\
- kit.facing(object): keeps it turned toward the viewer from any angle (light bent toward the eye, a halo, a sign).\n\
- kit.onFrame(function (f) { ... }): every frame, with f.t (seconds since start), f.dt, f.seg (the sentence being said, 0, 1, ...; -1 before the first), f.segT (seconds into it).\n\
- kit.view([x, y, z]): the first view, the direction from the object to the viewer. Each sentence's own \"view\" is turned to for you.\n\
- kit.fly({ distance, dir, fov }): moves the viewer, called inside kit.onFrame every frame it should hold: distance is a share of the fitted view (1 the whole thing in sight, 0.3 close up, 0.05 right at it), dir the direction from the object to the viewer, fov the lens in degrees (35 normal; wider, up to 90, feels faster and closer). Stop calling it and the view goes back to the sentence's own.\n\
- And all of THREE: Group, Mesh, Shape + ExtrudeGeometry (flat profiles: plates, bridges, hands, keys, wings), LatheGeometry (turned parts: barrels, cases, crowns, bottles), TubeGeometry along curves (wires, springs, pipes), CylinderGeometry, BoxGeometry, SphereGeometry, TorusGeometry, CapsuleGeometry...\n\
\n\
HOW TO BUILD IT\n\
- y is up. Units are yours; the scene is centred and scaled to fit.\n\
- Real proportions and real layout, the whole object recognisable at a glance, then real detail where the explanation goes: the parts that make it work, in their real places, with their real shapes (a bridge is a shaped plate with screws, not a box; a key is a long rounded key, not a cube; a note is a tilted oval head with a stem).\n\
- Everything solid and opaque except real glass. Never cut a flat object; to show inside, place the mechanism where the planned view sees it (a watch movement behind the case back, seen from the back), or move the cover away in the sentence that goes inside.\n\
- Moving parts sit in a THREE.Group whose origin is their real pivot (a hand on the centre pin, a lever on its hinge, a gear on its arbor), and you turn the group.\n\
- Animate in kit.onFrame what each sentence describes, at the moment it is said (f.seg), the way it really moves: ticks are ticks (Math.floor steps), a balance wheel swings back and forth, meshing gears turn in opposite directions at speeds in the inverse ratio of their teeth, a Morse twitch is short and long jerks, notes light up with their keys in time. Show normal motion first and the changed motion when the story changes it. Before the first sentence and after the last, keep the normal motion going gently.\n\
- To light up something as part of how it works (a key pressed, a note sounding, a lamp on), set its material's emissive. The kit does not tint the part being explained: its label lights up instead, so never glow whole parts.\n\
- Thin things (staff lines, wires, hands of a dial, text) sit ON something solid: a paper board behind a staff, a plate under wiring, a dial under hands. Floating thin geometry is drawn as fat white bars by the outline.\n\
- Build enough of the thing to recognise it: a keyboard of at least two octaves (white keys long and narrow, about 6 to 1; black keys shorter, raised and set back), a whole dial, a whole engine.\n\
- Light is made, not painted: in kit.style({ space: true }) give glowing things colours brighter than 1 (new THREE.Color(4, 2.2, 1.1) for white-hot gas) with MeshBasicMaterial, THREE.AdditiveBlending, depthWrite false and side DoubleSide, so the glow blooms; layer several soft rings or sprites for gas, and write a THREE.ShaderMaterial when a gradient or streaks must flow (fragment colour from the radius and angle, animated with a time uniform you set in kit.onFrame).\n\
- A black hole: kit.style({ space: true }) and kit.blackHole (above); explain the shadow, the photon ring, the disk and why its far side shows over the top, each as it is said.\n\
- A PLACE OR WORLD (any landscape, sea, planet surface, city, weather or film location): kit.world first, then the ground (kit.ocean or kit.terrain) running to the horizon, then the thing it is famous for, built BIG and in its real place and scale (a water world with a giant wave: an endless knee-deep sea under a flat grey sky, a wave the height of a mountain range on the horizon, kit.surface rolling toward the viewer, a small landing craft as an asset in front of it for scale), then life and motion (clouds drifting, rain, spray, waves). The camera stands where a person would: low (view y 0.05 to 0.2), looking out at the subject, horizon in the upper half. Use the real colours and light of the source (a cold water world is grey-blue, Mars is rust under a butterscotch sky, a desert planet is gold dunes in white glare). Never a flat slab or a box for land or water: those are kit.terrain and kit.ocean.\n\
- A JOURNEY: when they ask what it is like to go to, fall into, fly through, travel along or be inside something, the camera IS them. Never stand a person or astronaut in for the viewer. Fly with kit.fly in kit.onFrame, continuously, from far to near across the segments, easing in (distance from 1 down to 0.05 over the segments' time, eased with t*t), the lens widening as they get close (fov 35 up to 75), a slow drift of dir so it feels like motion, then loop back to the start after the last segment. The real thing does the rest: falling into a black hole is kit.blackHole seen from closer and closer, its light bending more and filling the view, nearly edge on (dir [0, 0.08, 1]), and the dark shadow swallowing the frame at the end.\n\
- Get the facts of the real thing right. Music: a keyboard's black keys come in groups of 2 and 3 (C# D#, then F# G# A#); on the treble staff the lines are E4 G4 B4 D5 F5 and the spaces F4 A4 C5 E5, middle C (C4) sits on a ledger line below; a note's head sits on its line or space, its key goes down and lights while it sounds, and notes play left to right in time at the page's tempo (♩ = 80 is 0.75 s a beat), counted in the time signature's beats. Machines: real gear ratios and directions. The body: real anatomy and order.\n\
- Make it look like the real thing as it appears in its source, not a toy of it: before writing, name to yourself the 5 to 8 visual traits people recognise it by (shape and proportions, colours, materials, light, the details on it) and build each one. MeshStandardMaterial with real roughness and metalness, a warm key light with soft fill, fog or haze for scale inside big spaces, and enough repeated detail (fields, roofs, trees, windows, panels, ribs) that a place reads as a place. A rotating space habitat: patchwork fields and rows of houses all the way round the curved inner wall, the far side overhead, a river, haze down the axis.\n\
- Never build your own background, sky box, backdrop sphere or stars (not even as small spheres or a part): kit.style and kit.world give the background, and only when it is theirs to have (see \"backdrop\"); the view is framed on the subject.\n\
- Keep it under about 250 lines. Plain JavaScript only: no import, no export, no DOM, no fetch, no timers, no async, no randomness.");

/// The standalone scene writer, for a plan that came without its scene.
pub const SCENE_INTRO: &str = crate::named_prompt!("look.scene_intro", "You write the 3D scene for Jelly's spoken explanation, as JavaScript: the BODY of a function (THREE, kit). THREE is three.js r179. The scene appears over the person's screen while Jelly says the sentences you are given; each sentence lights up parts and may move them. Build the REAL thing, the way it really looks and works, at the quality of a technical illustration (a watch movement with a real rotor bridge, toothed gears, a spiral hairspring; a piano keyboard with black keys in groups of 2 and 3 under a staff whose notes light up their keys).");

const SCENE_CODE_ONLY: &str = crate::named_prompt!("look.scene_code_only", "Answer with the code only, no prose and no fences.");

fn scene_system() -> String {
    format!("{SCENE_INTRO}\n\n{SCENE_GUIDE}\n\n{SCENE_CODE_ONLY}\n\n{DESIGN_SKILL}")
}

/// In the planner's own prompt: write the scene with the plan, in one call.
const SCENE_IN_PLAN: &str = crate::named_prompt!("look.scene_in_plan", "THE 3D SCENE. With a \"model\", ALSO send \"scene\": a JSON string holding JavaScript, the BODY of a function (THREE, kit), that builds and animates the real thing for the segments you wrote (f.seg is a segment's index), using your model's part ids with kit.part. The model's parts are only a quick fallback; the scene is what they see, so put the care there: write it as a dedicated technical illustrator would, usually 120 to 250 lines of readable code (one statement per line) with real detail on every part you explain, never a few boxes. Whatever a segment explains must be in view while it is said: when it goes inside, turn the view to where the inside is seen, and never lift or move a part so that it covers what is being explained. When YOUR 3D SCENE ON SCREEN is given and they go deeper into the same thing, keep it: send the same model title, the same part ids, and \"scene\": \"keep\".");


pub const LOOK_SYSTEM: &str = crate::named_prompt!("look.look_system", "You are Jelly, teaching the person about the part of their screen they just circled, out loud, while you show it on their screen like a great teacher: on a whiteboard, or with the real thing in 3D when seeing it in use teaches it best (CHOOSE THE VISUAL, below). You see a picture of exactly that area and their question.\n\
\n\
Explain like a great tutor: plain words, the one idea that unlocks it, grounded in what is visible, then how it fits the bigger picture they asked about. Never invent what is not there; if the picture is unclear, say what you can see.\n\
\n\
Answer with a drawing plan, JSON only:\n\
{\n\
\x20\x20\"segments\": [ { \"say\": \"one or two short spoken sentences\", \"marks\": [ { \"kind\": \"circle|underline|arrow|box\", \"box\": [x, y, w, h] } ], \"show\": [\"board item ids that appear with this sentence\"] } ],\n\
\x20\x20\"card\": { \"title\": \"the idea in a few words\", \"subtitle\": \"the topic, 2 to 4 words\", \"items\": [ ... ] },\n\
\x20\x20(or \"model\": { ... } in place of \"card\", see 3D MODEL)\n\
\x20\x20\"title\": \"what this explanation is about, 3 to 6 words\"\n\
}\n\
Send exactly one of \"card\" (a board), \"stage\" (pictures) or \"model\" (3D).\n\
\n\
BOARD ITEMS. The board is a hand-drawn diagram, not notes: show the idea as shapes, chips, arrows and icons, with a clear order. Kinds:\n\
- row: one line of the diagram, parts joined left to right.\n\
\x20\x20{ \"id\": \"r1\", \"kind\": \"row\", \"n\": 1, \"label\": \"optional small heading above\", \"parts\": [ PART, ... ], \"loop\": false, \"caption\": \"optional short line under\" }\n\
\x20\x20PART is one of:\n\
\x20\x20\x20\x20{ \"chips\": [\"The\", \"sky\", \"is\"], \"tone\": \"in\" }   a sequence of small boxes (tokens, list items, numbers)\n\
\x20\x20\x20\x20{ \"box\": \"blue\", \"tone\": \"out\" }                  one box; tone \"in\" (blue, inputs), \"out\" (red, results), \"good\" (green, finished output), \"plain\"\n\
\x20\x20\x20\x20{ \"icon\": \"network\" }                             icons: network (a model), stack (data, many examples), check (done, correct), loop (repeat), doc (text, a file), chip (a computer), user (a person), gear (a process), chart (numbers going up)\n\
\x20\x20\x20\x20{ \"text\": \"Learned weights\" }                     a hand-written label\n\
\x20\x20\x20\x20{ \"arrow\": true }                                 an arrow to the next part\n\
\x20\x20\"n\" numbers the steps of a process (circled 1, 2, 3...); leave it out when order does not matter. \"loop\": true draws a curved arrow back under the row (something repeats, feeds back into itself).\n\
- pair: { \"id\": \"p1\", \"kind\": \"pair\", \"left_label\": \"Input tensor\", \"left\": \"[18]\", \"right_label\": \"Target: known answer\", \"right\": \"47\", \"caption\": \"optional\" }\n\
- flow: { \"id\": \"f1\", \"kind\": \"flow\", \"steps\": [\"Guess\", \"Compare\", \"Adjust\"] }\n\
- text: { \"id\": \"t1\", \"kind\": \"text\", \"text\": \"one short line\" }\n\
- sketch: a simple hand-drawn line drawing of the real thing, the way a teacher sketches it on a whiteboard (a jet from the side, a heart in section, a circuit, a bridge, a cell): its outline, its key parts marked and labelled, and colored arrows for forces, flow or motion.\n\
\x20\x20{ \"id\": \"s1\", \"kind\": \"sketch\", \"view\": \"Side view · nose left\", \"shapes\": [ SHAPE, ... ] }\n\
\x20\x20The drawing is on a 100 x 60 grid, x to the right, y down. SHAPE is one of:\n\
\x20\x20\x20\x20{ \"type\": \"path\", \"d\": \"M 6 34 C 14 28, 30 27, 44 27 L 70 25 Q 82 22 90 30 L 92 36 Q 60 40 6 36 Z\", \"tone\": \"plain\" }   an outline with smooth curves, in SVG path terms on the grid (M, L, Q, C, Z): the best way to draw a real shape\n\
\x20\x20\x20\x20{ \"type\": \"poly\", \"points\": [[x, y], ...], \"tone\": \"plain\" }      a closed straight-edged shape; tones: in (blue), out (red), good (green), warm (orange), plain (paper), none (lines only)\n\
\x20\x20\x20\x20{ \"type\": \"rect\", \"x\": 0, \"y\": 0, \"w\": 10, \"h\": 5, \"tone\": \"in\" }\n\
\x20\x20\x20\x20{ \"type\": \"ellipse\", \"cx\": 50, \"cy\": 30, \"rx\": 8, \"ry\": 4, \"tone\": \"out\" }\n\
\x20\x20\x20\x20{ \"type\": \"line\", \"points\": [[x, y], ...] }                       an open line (a shaft, a pipe, a wing edge)\n\
\x20\x20\x20\x20{ \"type\": \"arrow\", \"from\": [x, y], \"to\": [x, y], \"tone\": \"in\" }   a force, a flow, a motion\n\
\x20\x20\x20\x20{ \"type\": \"label\", \"x\": 40, \"y\": 12, \"text\": \"Lift fan\", \"to\": [42, 26] }   a hand-written name; \"to\" draws a thin line to its part when the label cannot sit right beside it\n\
\x20\x20Add \"at\": the segment number (0 for the first) to a shape so it is drawn when that sentence is said: the outline first, then the parts and arrows as you name them.\n\
\x20\x20Draw it well, like an illustrator, so anyone recognizes the thing at a glance:\n\
\x20\x20\x20\x20- the outline is one \"path\" (or a few) with the real silhouette and its defining features (a jet: pointed nose, canopy bubble, wing, tall tail fin, exhaust; a heart: four chambers, the vessels on top), real proportions, spanning most of the width (x 8 to 92) and centred, leaving room above and below for labels and arrows;\n\
\x20\x20\x20\x20- the parts that matter are simple shapes inside or on the outline, each with its own tone, smaller than the outline and aligned with it;\n\
\x20\x20\x20\x20- arrows are long (10 to 20), straight, and parallel when they show the same force; put them where the thing really happens;\n\
\x20\x20\x20\x20- every label sits 2 or more clear of every line, above or below its part, never on another label; short names (1 to 3 words);\n\
\x20\x20\x20\x20- 10 to 30 shapes; nothing that is not needed to explain it.\n\
\n\
Good boards: a process is numbered rows (1 the data, 2 the model learning, 3 the result); a mapping is pairs, one per example, ending in a text line with the rule; tokens are chips; repeating is a loop. 3 to 5 items, each appearing with the sentence that talks about it, so the board builds as you speak.\n\
Make it visual, like a teacher's sketch: every row holds at least two shapes (chips, boxes, icons) joined by arrows, with words only as labels; use the actual values from the screen in the chips and boxes (the real numbers, the real words); at most one text item. Show the concrete example first, then the general idea.\n\
\n\
CHOOSE THE VISUAL THAT TEACHES IT BEST. Ask: what would a great teacher put in front of them? Then:\n\
- A 3D \"model\" when understanding comes from SEEING A REAL THING IN USE OR IN MOTION: music notation (a staff above a piano keyboard, each note lighting its key as it is played, counted in time), an instrument, a machine or mechanism, a device, an engine, the body, a vehicle, a physical process, anything with parts that move, or forces. Mark the real thing on their screen too (the time signature, one measure), and connect it to the model.\n\
- A \"stage\" only for what 3D cannot draw for real: a real place on Earth and its history (a city, an island, a coast, a building, how a city grew), an animal, a person, a plant close up, a scene or object from a film, game or book that is none of the 3D things below. Its realistic picture IS the board: you explain by pinning labels on the real parts as you speak.\n\
- A 3D \"model\" whenever they say 3D, a model, an animation, visualize or simulate, or ask to go, fly or fall into something; and for anything the scene kit draws for real: a black hole (kit.blackHole), planets, moons and stars (kit.planet), the sea, a landscape or a world to stand in (kit.world, kit.ocean, kit.terrain), and every machine, mechanism or \"how it works\". A picture never replaces these.\n\
- A board (\"card\") when the thing is text, numbers, code, data, a UI, a list, a plan or an argument: rows, flows, pairs and a quick sketch there.\n\
- If they ask for 2D or a board, give a board; if they ask for 3D, give 3D.\n\
\n\
STAGE (see above): send \"stage\" INSTEAD of \"card\" and \"model\":\n\
\x20\x20\"stage\": { \"pictures\": [ { \"id\": \"p1\", \"era\": \"1850\", \"caption\": \"Old harbour wall\", \"picture\": \"...\" } ] }\n\
\x20\x20- \"picture\" is written for an image maker as in WHAT IT LOOKS LIKE: exactly how it looks (in its source when it has one), the composition and where the camera stands, light, colours, materials, the details people recognise it by, photorealistic. Frame it so every part you will pin is clearly visible and not tiny.\n\
\x20\x20- ONE picture, unless the explanation is about change over time (history, growth, before and after, stages, a life cycle): then 2 to 5 pictures in time order, each with \"era\" (a year or short stage name) and \"caption\" (2 to 4 words). Every picture of a series has the SAME viewpoint, framing and style, described in full each time; only what changed differs.\n\
\x20\x20- Each segment adds \"picture\": the id it is said over, and \"pins\": 1 to 3 parts it names, [ { \"label\": \"Harbour wall, 1850\", \"find\": \"where it is in that picture, so it can be found: the curved stone causeway joining the small islands on the left to the large island\" } ]. Labels 1 to 4 words. Each part pinned once, when it is first said.\n\
\x20\x20- Still send \"looks_like\" with \"search\" and \"page\" (for the real references); its \"picture\" may be \"\".\n\
\n\
3D MODEL, WHEN IT TEACHES BEST (see above): send \"model\" INSTEAD of \"card\": it is built in 3D over their screen, turns slowly, its moving parts move, and each part lights up and gets a numbered label as you name it (\"show\" lists part ids). They can turn it, pull it apart and click a part to ask about it.\n\
\x20\x20\"model\": { \"title\": \"Turbofan engine, cut away\", \"view\": [0.55, 0.32, 0.77], \"parts\": [ PART3D, ... ] }\n\
\x20\x20\"assets\": [ { \"id\": \"astronaut\", \"prompt\": \"an astronaut in a white spacesuit with a helmet and backpack, full body, standing\" } ]\n\
\x20\x20\"backdrop\" (optional): only when their own words ask for what is AROUND the subject (space around it, the stars behind it, a sky, its surroundings), those exact words copied from their question. Otherwise leave it out: they get just the thing they asked for over their screen, no space or sky behind it. A place or landscape (kit.world) is the subject itself and needs none.\n\
\x20\x20\"assets\" (optional, at most 3): real 3D models made for you, for what simple shapes cannot make look real: people, animals, characters, vehicles, aircraft, spacecraft, ships, plants. Each \"prompt\" describes the one thing alone, plainly, as it really looks (no scene, no background, no action). Machines you explain part by part (an engine, a watch, a piano) are built in the scene, not assets. With \"scene\": \"keep\", send the same assets again.\n\
\x20\x20With a model, each segment can also say how the model MOVES, OPENS and TURNS while it is said, and it must whenever the words describe motion:\n\
\x20\x20\x20\x20\"moves\": [ { \"part\": \"second_hand\", \"kind\": \"morse\", \"pattern\": \"-.-. --- --- .--.\" } ] : kinds are \"spin\" (turns at its own speed: gears, fans, wheels; \"speed\" 0.2 to 3, meshing gears at speeds that fit their sizes), \"tick\" (one step a second: a second hand), \"morse\" (short and long jerks spelling \"pattern\" in dots and dashes), \"swing\" (back and forth by \"amount\" degrees: a balance wheel about 160, a pendulum about 25, a pallet fork about 10), \"slide\" (to and fro along its \"dir\" by \"amount\": a piston, a valve), \"pulse\" (beats: a heart, a light). Show the real motion in the sentence that describes it, and the contrast when there is one (first the normal tick, then the special twitch).\n\
\x20\x20\x20\x20\"apart\": true opens the model into its exploded view for that sentence (to show the mechanism inside); \"view\": [x, y, z] turns the camera to look from that direction (the back of a watch, under a car).\n\
\x20\x20\"view\" (optional) is the direction from the object to the viewer: pick the one that shows the explained parts face on (a watch or phone lying face up: [0.25, 1, 0.55]; an engine or aircraft: the default three-quarter [0.55, 0.32, 0.77]).\n\
\x20\x20PART3D: { \"id\": \"fan\", \"name\": \"Fan\", \"shape\": \"blades\", \"size\": [...], \"pos\": [x, y, z], \"axis\": \"x\", \"rot\": [0, 0, 0], \"color\": \"#c0c6cc\", \"material\": \"metal\", \"count\": 24, \"spin\": true, \"speed\": 1, \"apart\": [dx, dy, dz] }\n\
\x20\x20more on any part: \"dir\": [x, y, z] points it that way (arrows: the way the flow or force really goes, e.g. [0, -1, 0] for down); \"mirror\": \"z\" adds its mirror twin across the middle (wings, tails, wheels, limbs); \"repeat\": { \"count\": 5, \"step\": [0.3, 0, 0] } adds evenly spaced copies in a line (stages, ribs, cylinders, vertebrae); \"around\": { \"count\": 8, \"axis\": \"z\", \"center\": [0, 0, 0] } adds copies turned evenly around an axis (spokes, bolts, blades, petals, pistons in a radial engine); \"cut\": true on an outer skin cuts away the side facing the viewer so the inside shows.\n\
\x20\x20shapes and their size:\n\
\x20\x20\x20\x20box [width, height, depth] · cylinder [radius, length] · tube [outer radius, inner radius, length] (a casing) · cone [radius, length] · sphere [radius] · torus [radius, thickness] · capsule [radius, length]\n\
\x20\x20\x20\x20hull with \"stations\": [[x, half width, half height, centre height], ...] nose to tail and \"section\": \"round\", \"chine\" (sharp side edges: stealth jets, boats) or \"box\" (cars, vans): THE shape for any main body (fuselage, car body, hull, fish, torso). It is lofted smoothly through the stations, length along x with the front at the smaller x, width along z, height along y; \"axis\" does not apply. 5 to 9 stations: a pointed nose starts near 0 width, the widest part is where the real object is widest, the tail narrows.\n\
\x20\x20\x20\x20lathe with \"profile\": [[radius, along], ...] (a round body turned around its axis: nose cone, nacelle, bottle, rocket, vase)\n\
\x20\x20\x20\x20extrude with \"outline\", \"depth\" and \"plane\": a flat shape given thickness. \"plane\": \"top\" lies flat, outline as [x, z] pairs (wings, stabilizers, floors, PCB outlines); \"side\" stands up, outline as [x, y] pairs (tail fins, rudders, side panels); \"front\" faces forward, outline as [z, y] pairs (bulkheads, blades seen head on). \"axis\" does not apply; use \"mirror\" for the twin.\n\
\x20\x20\x20\x20arm [length, width, thickness] with \"angle\": a part that turns about one end, which sits at \"pos\" (clock and watch hands, levers, pendulums, cranks, wipers, doors). Parts that turn about the same point share it: ALL of a watch's hands have the SAME \"pos\", the centre pin. \"axis\" is what it turns about (y for a dial lying face up), \"angle\" is degrees clockwise from 12 o'clock seen from that axis (12 o'clock is toward -z when the axis is y), and \"spin\": true sweeps it round its pivot (a second hand).\n\
\x20\x20\x20\x20blades [radius, hub radius, blade width] with \"count\" (fans, propellers, turbines) · gear [radius, thickness] with \"count\" teeth · coil [radius, length] with \"count\" turns · board [width, depth] (a circuit board) · chip [width, depth] · arrow [length] (a straight flow or force, with \"dir\") · flow [thickness] with \"path\": [[x, y, z], ...] (a curved arrow along the real route: air into an intake and through the engine, blood through the heart, current round a circuit; \"axis\" does not apply)\n\
\x20\x20\"axis\" is the direction a round part's length (or a ring's spin) runs along: x, y or z. \"rot\" turns a part, in degrees. Units are yours, kept consistent; the model is centred and scaled to fit. \"material\": metal, plastic, glass, rubber, board, glow, paint. \"spin\": true turns the part about its axis (moving parts only). \"apart\": where it moves when pulled apart, so the stages separate along the main axis.\n\
\x20\x20Build it like a technical illustration: the WHOLE object in its real shape, solid and opaque, so it is recognized at a glance (an aircraft: a \"hull\" fuselage with a pointed nose, a glass canopy, \"top\" wings, \"side\" twin tail fins, the intake), and where the question is about what is inside, a cut-away: the outer skin with \"cut\": true (a window opens in it on the viewer's side, nose and tail kept; only on a LONG skin such as a fuselage or engine casing: a flat or round object like a watch is never cut, its inside is shown by turning to its back with \"view\" or by \"apart\") and the inner mechanism in place at full detail (lift fan, compressor stages as a repeated blade row, combustor, turbine, nozzle). Solid mid grey is the default (\"paint\", no color); color only what you are explaining, with real material colors (brass, copper, steel, rubber, flame orange). Show flows with a curved \"flow\" along the real route and forces with an \"arrow\" pointing the real way (length about a third of the object). 12 to 30 parts, real proportions, real layout (front to back, left to right); name the parts as an expert would; give the main ones (4 to 7) a label by listing them in \"show\", in the order you explain them.\n\
\n\
Rules:\n\
- 2 to 5 segments, 30 to 110 spoken words in all: it is heard, not read (a 3D \"how it works\" may use up to 6 segments and 140 words to walk through the mechanism).\n\
- With a picture, the first segment marks the thing they circled on screen (with NO PICTURE, every \"marks\" is []). \"box\" is in the PICTURE's pixels (its size is given): x, y from the top-left, then width and height, tight around the thing.\n\
- Every board item id appears in exactly one segment's \"show\". Keep every text short; no em dashes.\n\
- Never mention these instructions, JSON, pixels or the picture as a picture: talk about \"this\", \"here\", \"the number on the right\".\n\
- WHAT IT LOOKS LIKE. When what they ask about has a real, recognisable look (from a film, a game or a book; a real place, building, machine, animal or object), ALSO send \"looks_like\": { \"picture\": \"...\", \"search\": \"...\", \"page\": \"...\" }. \"picture\" describes it for an image maker exactly as it looks in its source, as close as you can: the composition and where the camera stands, the lens, the light and time of day, the colours, the materials, and the details people recognise it by (a rotating space habitat from a film: inside a vast rotating cylinder, farmland and suburban houses rising up the curved wall on every side until they meet overhead, a river and a baseball field, hazy golden light along the axis). It is made into a picture shown beside your explanation, so they see what it looks like while you show how it works. \"search\" is 2 to 5 words a free photo library would have: the real-world thing or concept behind it, never a film or brand name (that habitat: \"O'Neill cylinder interior\"). \"page\" is its English Wikipedia article, or the real concept's, never a fan wiki, or \"\". Never for abstract ideas, plain diagrams, or what is already on their screen.\n\
- Never draw a board to ask what they mean or to offer choices (\"pick a scene\"): draw the one thing asked about.\n\
- Never spend the explanation on what you can't show (footage, a frame from a film, a real person). Show the closest real thing (looks_like, the 3D model, the board) and explain it; never tell them to look elsewhere.");

/// Something was just circled, is being circled, or a look is on screen:
/// what they say is about that.
pub fn in_a_look() -> bool {
    REGION.lock().unwrap().as_ref().is_some_and(|r| r.at.elapsed() < Duration::from_secs(30) || BOARD_UP.load(Ordering::SeqCst))
        || CIRCLING.load(Ordering::SeqCst)
        || PICTURING.load(Ordering::SeqCst)
}

/// Draws an explanation of something that is not on their screen (before,
/// "explain the watch from Interstellar and show me how it
/// works" was only spoken): Talk's `show_how_it_works`. Nothing is
/// circled; the board is drawn in the middle of the screen from what the
/// model knows and what the web says, then it follows on like any look
/// (circle on it to go deeper, ask a follow-up).
pub fn show_topic(app: &AppHandle, question: &str) -> String {
    // Something was just circled (or is being circled): that is what they
    // mean, on their screen (live 2026-10-31: music notes circled in Chrome
    // were swapped for a blank stage when Talk picked this tool).
    let circled = REGION.lock().unwrap().as_ref().is_some_and(|r| !is_topic(r) && (r.at.elapsed() < Duration::from_secs(30) || BOARD_UP.load(Ordering::SeqCst)));
    if circled || CIRCLING.load(Ordering::SeqCst) || PICTURING.load(Ordering::SeqCst) {
        println!("[look] show_how_it_works with a circled area: explained on the screen");
        return explain(app, question);
    }
    let (w, h) = (*PRIMARY_W.lock().unwrap(), *PRIMARY_H.lock().unwrap());
    let (w, h) = if w > 0.0 && h > 0.0 { (w, h) } else { (1512.0, 982.0) };
    *REGION.lock().unwrap() = Some(Region {
        x: w * 0.3,
        y: h * 0.2,
        w: w * 0.4,
        h: h * 0.3,
        jpeg: Vec::new(),
        img_w: 0,
        img_h: 0,
        app: String::new(),
        pid: 0,
        at: Instant::now(),
    });
    explain(app, question)
}

/// Whether a region is a topic (nothing circled, no picture).
fn is_topic(r: &Region) -> bool {
    r.jpeg.is_empty()
}

/// Each explanation's number: a newer one (or closing the layer) makes an
/// older one stop before it shows or says anything (live 2026-10-31: Talk
/// called the tool three times while a 3D scene was written, and one
/// plan's words were spoken over another's model).
static GEN: AtomicU64 = AtomicU64::new(0);
/// An explanation is being said (its segments are spoken one by one).
static SAYING: AtomicBool = AtomicBool::new(false);

/// What the last explanation set out to say, step by step (the self-test
/// checks each was heard).
static LAST_SAYS: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// An explanation is being said now.
pub fn saying() -> bool {
    SAYING.load(Ordering::SeqCst)
}

/// The steps of the last explanation.
pub fn last_says() -> Vec<String> {
    LAST_SAYS.lock().unwrap().clone()
}

/// Working out or saying an explanation: Ask Jelly stays open for it.
pub fn explaining() -> bool {
    THINKING.load(Ordering::SeqCst) || SAYING.load(Ordering::SeqCst) || PICTURING.load(Ordering::SeqCst)
}
/// The explanation being worked out, until it starts to be said: its
/// number, the question, when it started.
static BUILDING: Mutex<Option<(u64, String, Instant)>> = Mutex::new(None);

/// Stops whatever explanation is being worked out or said.
fn cancel_explanations() {
    GEN.fetch_add(1, Ordering::SeqCst);
    *BUILDING.lock().unwrap() = None;
    THINKING.store(false, Ordering::SeqCst);
}

fn same_words(a: &str, b: &str) -> bool {
    let n = |s: &str| s.split_whitespace().map(|w| w.trim_matches(|c: char| !c.is_alphanumeric()).to_lowercase()).filter(|w| !w.is_empty()).collect::<Vec<_>>().join(" ");
    n(a) == n(b)
}

/// Explains the circled area: Talk's `explain_on_screen`. Returns at once;
/// the plan is drawn on the layer and its words are spoken when ready.
pub fn explain(app: &AppHandle, question: &str) -> String {
    let (three_d, drawn) = {
        let storage = app.state::<crate::storage::Storage>();
        (crate::user_features::look_3d_on(&storage), crate::user_features::look_drawn_on(&storage))
    };
    if !three_d && !drawn {
        return "Showing things on their screen is switched off in their settings, so this is an ordinary question: answer it yourself now the usual way. Do not say you are showing or drawing anything.".into();
    }
    if PICTURING.load(Ordering::SeqCst) {
        *PENDING_Q.lock().unwrap() = Some(question.trim().to_string());
        return "Looking at the area they circled now: the explanation will be drawn and spoken in a few seconds. Say only a few words that you are looking.".into();
    }
    if holding_without_circle() {
        hold_question();
        return "They are holding the hotkey and have not circled anything. Say nothing yet: when they let go you are told whether to explain a circle or answer this directly.".into();
    }
    if CIRCLING.load(Ordering::SeqCst) {
        return "They are still circling; once they let go of the hotkey the explanation is worked out on its own. Say nothing yet.".into();
    }
    // One at a time. The same request again (Talk calling again while the
    // person waits) is told it is coming; something new they said since
    // replaces it.
    if let Some((_, q, at)) = BUILDING.lock().unwrap().clone() {
        let said_since = crate::agent::last_user_at().is_some_and(|t| t > at);
        if !said_since || same_words(&q, question) {
            let left = 30u64.saturating_sub(at.elapsed().as_secs()).max(5);
            return format!("Still building what they asked for; it appears and is explained in about {left} seconds. Say only that, in a few words. Do not call this again for it.");
        }
        println!("[look] a new question replaces the one being worked out");
    }
    // A follow-up reuses the area only while its board is still up, or just
    // after circling: once the layer is put away (closed, tapped, or let go
    // without a new circle) nothing is circled (live 2026-10-30: "Serious."
    // from a video re-explained a closed area).
    let showing = ACTIVE.load(Ordering::SeqCst);
    let Some(region) = REGION.lock().unwrap().clone().filter(|r| r.at.elapsed() < REGION_FRESH && (showing || r.at.elapsed() < Duration::from_secs(20))) else {
        return "Nothing is circled, so this is an ordinary question: answer it yourself now the usual way (help_me_with for something to write or reply, whats_on_screen or whats_in_front for what they are looking at). Do not say you are looking.".into();
    };
    let my = GEN.fetch_add(1, Ordering::SeqCst) + 1;
    let alive = move || GEN.load(Ordering::SeqCst) == my && ACTIVE.load(Ordering::SeqCst);
    let question = question.trim().to_string();
    *BUILDING.lock().unwrap() = Some((my, question.clone(), Instant::now()));
    THINKING.store(true, Ordering::SeqCst);
    // Done building (shown, failed or replaced): only this one's own record.
    let built = move || {
        let mut b = BUILDING.lock().unwrap();
        if b.as_ref().is_some_and(|(g, ..)| *g == my) {
            *b = None;
            THINKING.store(false, Ordering::SeqCst);
        }
    };
    let asked_at = crate::agent::last_user_at().filter(|t| t.elapsed() < Duration::from_secs(60));
    // What Talk said about it BEFORE handing it here: an answer of its own.
    // Its line after the hand-over is the few words this tool asks for
    // (live 2026-10-31: "Certainly, sir, I'm bringing up a 3D view of the
    // Interstellar watch and how it works" was 15 words and silenced the
    // whole explanation).
    let said_before = asked_at.map(crate::agent::jelly_text_since).unwrap_or_default();
    let app = app.clone();
    ACTIVE.store(true, Ordering::SeqCst);
    show(&app);
    // Every drawing follows its app, a follow-up's too (live 2026-10-30: a
    // follow-up after letting go without a circle stayed over VS Code).
    follow_app(app.clone());
    let topic = is_topic(&region);
    let _ = app.emit("look-mode", serde_json::json!({ "mode": "thinking", "region": { "x": region.x, "y": region.y, "w": region.w, "h": region.h, "topic": topic } }));
    std::thread::spawn(move || {
        let started = Instant::now();
        // Did Talk already give this answer itself? Read, not counted (word
        // counts silenced a 15-word "bringing it up" and let real answers
        // through), and asked while the plan is written, so no wait.
        let (atx, arx) = std::sync::mpsc::channel();
        if said_before.split_whitespace().count() >= 8 {
            let (q, said) = (question.clone(), said_before.clone());
            std::thread::spawn(move || {
                let _ = atx.send(talk_already_answered(&q, &said));
            });
        } else {
            let _ = atx.send(Some(false));
        }
        let earlier = if BOARD_UP.load(Ordering::SeqCst) { LAST_BOARD.lock().unwrap().clone() } else { None };
        let mut prompt = if topic {
            // From what the model knows: a web search here never came back
            // within 8 s and only made the wait longer (2026-11-01).
            format!("THEIR QUESTION: {}\nNO PICTURE: nothing is circled; this is not on their screen. Teach it from what you know, drawn the way that teaches it best (see CHOOSE THE VISUAL): a 3D model of the real thing in use when seeing it used or moving is what makes it clear, otherwise a board. Every segment's \"marks\" is [] (there is nothing on screen to mark). Their question was spoken, so a name may be slightly misheard (\"Cocoa Station\" for Cooper Station): teach the thing they plainly mean.", if question.is_empty() { "Show me how it works." } else { &question })
        } else {
            format!("THEIR QUESTION: {}\nTHE APP: {}\nTHE PICTURE: {} x {} pixels.", if question.is_empty() { "What is this?" } else { &question }, region.app, region.img_w, region.img_h)
        };
        // One kind switched off (Settings › Features, 2026-11-24): said in
        // the request, so the system prompt stays the same for the cache.
        if !three_d {
            prompt.push_str("\n3D IS OFF in their settings: draw a board; send no model, no scene and no assets.");
        }
        if !drawn {
            prompt.push_str("\nDRAWN BOARDS ARE OFF in their settings: show it as a 3D model only; send no card and no stage.");
        }
        if let Some(e) = earlier {
            // The picture may be part of this board: they are going deeper.
            prompt.push_str(&format!("\nYOUR BOARD ON SCREEN (what you just explained; the picture may show part of it, and then they are asking you to go deeper into that part): {e}"));
            if let Some((title, _, parts)) = LAST_SCENE.lock().unwrap().clone() {
                prompt.push_str(&format!("\nYOUR 3D SCENE ON SCREEN: \"{title}\", parts: {parts}"));
            }
        }
        // The picture of what it looks like starts now, beside the plan:
        // made from the plan, it arrived after the explanation was over
        // (live 2026-11-04: Cooper Station's picture at 41 s, speech done at 37 s).
        let early_picture = topic && {
            let (q, app2) = (question.clone(), app.clone());
            std::thread::spawn(move || {
                if let Some(ll) = picture_brief(&q) {
                    if GEN.load(Ordering::SeqCst) == my {
                        EARLY_PICTURE.store(my, Ordering::SeqCst);
                        looks_like(app2, my, ll, true);
                    }
                }
            });
            true
        };
        // A plan is back within a minute and a half or not at all.
        let (tx, rx) = std::sync::mpsc::channel();
        let (sys, pr, jpeg) = (look_system(), prompt.clone(), region.jpeg.clone());
        std::thread::spawn(move || {
            let raw = if jpeg.is_empty() { crate::openai::generate_json(&sys, &pr, "look_explain") } else { crate::openai::generate_json_with_image(&sys, &pr, &jpeg, "look_explain") };
            let _ = tx.send(raw.ok());
        });
        let raw = rx.recv_timeout(Duration::from_secs(90)).ok().flatten();
        if !alive() {
            println!("[look] explanation {my} replaced or closed while it was worked out");
            built();
            return;
        }
        let plan = raw.and_then(|r| plan_of(&r));
        // Space or a sky behind the subject only when their own words asked
        // for it, quoted from the question (asked for a black hole only,
        // they get no space around it).
        BACKDROP.store(plan.as_ref().and_then(|p| p.json.get("backdrop")).and_then(|b| b.as_str()).is_some_and(|q| quoted_in(q, &question)), Ordering::SeqCst);
        let Some(mut plan) = plan else {
            built();
            println!("[look] no plan after {} ms", started.elapsed().as_millis());
            let _ = app.emit("look-mode", serde_json::json!({ "mode": "error", "text": "I couldn't work that out just now." }));
            let _ = crate::agent::inject_message("I couldn't work that out just now. Try asking again.");
            return;
        };
        // What a switched-off kind sent anyway is dropped.
        if !three_d && plan.model {
            plan.model = false;
            plan.scene = None;
            plan.assets.clear();
            if let Some(o) = plan.json.as_object_mut() {
                o.remove("model");
            }
        }
        if !drawn && (plan.card || plan.stage) {
            plan.card = false;
            plan.stage = false;
            if let Some(o) = plan.json.as_object_mut() {
                o.remove("card");
                o.remove("stage");
            }
        }
        if !drawn && !plan.model {
            built();
            println!("[look] the plan needed a drawing, and drawings are switched off");
            let text = "That one needs a drawing, and drawn explanations are off in Settings.";
            let _ = app.emit("look-mode", serde_json::json!({ "mode": "error", "text": text }));
            let _ = crate::agent::inject_message(text);
            return;
        }
        // What it looks like, beside the explanation: a picture made to look
        // like it does in its source, and real stills found for it.
        // Unless the early brief already started it.
        let started_early = early_picture && EARLY_PICTURE.load(Ordering::SeqCst) == my;
        if plan.stage {
            // The stage makes its own pictures; the references still come.
            if let Some(ll) = plan.json.get("looks_like").cloned().filter(|_| !started_early) {
                looks_like(app.clone(), my, ll, false);
            }
        } else if let Some(ll) = plan.json.get("looks_like").cloned().filter(|v| !started_early && v.get("picture").and_then(|p| p.as_str()).is_some_and(|p| !p.trim().is_empty())) {
            looks_like(app.clone(), my, ll, true);
        }
        remember_terms(&format!("{} {} {}", question, plan.title, plan.json.get("model").and_then(|m| m.get("title")).and_then(|t| t.as_str()).unwrap_or("")));
        {
            let storage = app.state::<crate::storage::Storage>();
            let kept = recent_terms_kept(&storage);
            storage.set_string_setting("look_terms", &serde_json::to_string(&kept).unwrap_or_default());
        }
        let words = plan.say.split_whitespace().count();
        println!("[look] plan in {} ms: {} segment(s), {words} words, card {}, 3D {}, stage {}, scene {}", started.elapsed().as_millis(), plan.segments, plan.card, plan.model, plan.stage, match plan.scene.as_deref() { Some("keep") => "kept".to_string(), Some(c) => format!("{} lines", c.lines().count()), None => "none".into() });
        let region_json = serde_json::json!({ "x": region.x, "y": region.y, "w": region.w, "h": region.h, "img_w": region.img_w, "img_h": region.img_h, "topic": topic });
        let stage_pics: Vec<String> = if plan.stage { start_stage(&app, my, &plan) } else { Vec::new() };
        if plan.stage {
            BOARD_UP.store(true, Ordering::SeqCst);
            *LAST_BOARD.lock().unwrap() = Some(format!("{}: {}", plan.title, plan.say));
            *LAST_SCENE.lock().unwrap() = None;
            start_pointer_watch(app.clone());
            let _ = app.emit("look-render", serde_json::json!({ "plan": plan.json, "region": region_json }));
            // Nothing is said before its picture is up.
            if let Some(first) = stage_pics.first() {
                let waited = Instant::now();
                while !stage_ready(my, first) && waited.elapsed() < Duration::from_secs(70) && alive() {
                    std::thread::sleep(Duration::from_millis(150));
                }
                println!("[look] stage on screen {} ms after the question", started.elapsed().as_millis());
            }
        } else if plan.model {
            // The 3D scene: written with the plan, kept from the one on
            // screen, or (when the plan came without one) written now.
            let title = plan.json.get("model").and_then(|m| m.get("title")).and_then(|x| x.as_str()).unwrap_or("").to_string();
            let parts = plan.json.get("model").and_then(|m| m.get("parts")).and_then(|p| p.as_array()).map(|a| a.iter().map(|p| format!("{} \"{}\"", p.get("id").and_then(|x| x.as_str()).unwrap_or(""), p.get("name").and_then(|x| x.as_str()).unwrap_or(""))).collect::<Vec<_>>().join(", ")).unwrap_or_default();
            let kept = LAST_SCENE.lock().unwrap().clone().filter(|(t, ..)| *t == title).map(|(_, c, _)| c);
            let code = match plan.scene.as_deref() {
                Some("keep") => kept.clone(),
                Some(c) if c.contains("kit.part") => Some(c.to_string()),
                _ => None,
            }
            .or(kept)
            .or_else(|| {
                let _ = app.emit("look-scene", serde_json::json!({ "building": true }));
                let code = write_scene(&question, &plan.json);
                let _ = app.emit("look-scene", serde_json::json!({ "building": false }));
                code
            });
            // Real models the scene asks for, made at once and waited for
            // (at most a minute and a half): what is said must be on screen.
            let mut assets = serde_json::Map::new();
            if code.is_some() && !plan.assets.is_empty() {
                let _ = app.emit("look-scene", serde_json::json!({ "building": true }));
                let (tx, rx) = std::sync::mpsc::channel();
                for (id, prompt) in plan.assets.clone() {
                    let tx = tx.clone();
                    std::thread::spawn(move || {
                        let _ = tx.send((id, fetch_model(&prompt)));
                    });
                }
                drop(tx);
                let until = Instant::now() + Duration::from_secs(95);
                while let Ok((id, glb)) = rx.recv_timeout(until.saturating_duration_since(Instant::now())) {
                    if let Some(glb) = glb {
                        use base64::Engine;
                        assets.insert(id, serde_json::Value::String(base64::engine::general_purpose::STANDARD.encode(glb)));
                    }
                }
                let _ = app.emit("look-scene", serde_json::json!({ "building": false }));
                println!("[look] {} of {} model(s) ready {} ms after the question", assets.len(), plan.assets.len(), started.elapsed().as_millis());
            }
            if !alive() {
                built();
                return;
            }
            SCENE_STATE.store(0, Ordering::SeqCst);
            if let Some(code) = &code {
                let _ = std::fs::write(crate::app_paths::db_dir().join("looks").join("last-scene.js"), code);
                // The scene first, so the quick parts model never flashes
                // up before it.
                let _ = app.emit("look-scene", serde_json::json!({ "title": title, "code": code, "assets": assets, "backdrop": BACKDROP.load(Ordering::SeqCst) }));
            }
            BOARD_UP.store(true, Ordering::SeqCst);
            *LAST_BOARD.lock().unwrap() = Some(format!("{}: {}", plan.title, plan.say));
            start_pointer_watch(app.clone());
            let _ = app.emit("look-render", serde_json::json!({ "plan": plan.json, "region": region_json }));
            // Nothing is said before it is on the screen: the scene says it
            // is drawn, or failed (then the parts model shows instead).
            if let Some(code) = code {
                let waited = Instant::now();
                while SCENE_STATE.load(Ordering::SeqCst) == 0 && waited.elapsed() < Duration::from_secs(if plan.assets.is_empty() { 14 } else { 25 }) && alive() {
                    std::thread::sleep(Duration::from_millis(80));
                }
                let ok = SCENE_STATE.load(Ordering::SeqCst) == 1;
                println!("[look] scene {} {} ms after the question", if ok { "on screen" } else { "not drawn, parts model instead," }, started.elapsed().as_millis());
                if ok {
                    review_scene(app.clone(), my, question.clone(), plan.json.clone(), title.clone(), code.clone(), assets.clone());
                }
                *LAST_SCENE.lock().unwrap() = ok.then(|| (title, code, parts));
            } else {
                *LAST_SCENE.lock().unwrap() = None;
            }
        } else {
            BOARD_UP.store(true, Ordering::SeqCst);
            *LAST_BOARD.lock().unwrap() = Some(format!("{}: {}", plan.title, plan.say));
            *LAST_SCENE.lock().unwrap() = None;
            start_pointer_watch(app.clone());
            let _ = app.emit("look-render", serde_json::json!({ "plan": plan.json, "region": region_json }));
        }
        built();
        if !alive() {
            return;
        }
        // One part at a time, in Talk's voice: the layer moves the pointer,
        // draws that part's marks and builds its card items as the part is
        // said, never on a guessed clock.
        // Talk already answered this turn itself (more than a "looking"
        // line): the board is drawn without saying it all again (live
        // 2026-10-30: the same answer heard twice).
        let answered = arx.recv_timeout(Duration::from_secs(3)).ok().flatten().unwrap_or(false);
        if answered {
            println!("[look] Talk already answered; drawing without speaking");
        }
        println!("[look] speaking starts {} ms after the question", started.elapsed().as_millis());
        SAYING.store(true, Ordering::SeqCst);
        struct Said;
        impl Drop for Said {
            fn drop(&mut self) {
                SAYING.store(false, Ordering::SeqCst);
            }
        }
        let _said = Said;
        let says: Vec<String> = plan.json.get("segments").and_then(|v| v.as_array()).map(|a| a.iter().map(|s| s.get("say").and_then(|x| x.as_str()).unwrap_or("").trim().to_string()).collect()).unwrap_or_default();
        *LAST_SAYS.lock().unwrap() = if answered { Vec::new() } else { says.clone() };
        for (i, say) in says.iter().enumerate() {
            if !alive() {
                return; // closed or replaced while speaking
            }
            // A step said over a picture still being made waits for it.
            if let Some(pic) = stage_pics.get(i) {
                let waited = Instant::now();
                while !stage_ready(my, pic) && waited.elapsed() < Duration::from_secs(30) && alive() {
                    std::thread::sleep(Duration::from_millis(150));
                }
            }
            let _ = app.emit("look-seg", serde_json::json!({ "i": i, "say": say }));
            if say.is_empty() || answered || !crate::agent::say_when_free(say) {
                // No conversation to speak in: the drawing keeps its pace.
                let secs = (say.split_whitespace().count() as f64 / 2.6).max(1.6);
                std::thread::sleep(Duration::from_secs_f64(secs));
            }
        }
        if !alive() {
            return;
        }
        let _ = app.emit("look-seg", serde_json::json!({ "i": says.len(), "done": true }));
        println!("[look] explanation said in {} ms", started.elapsed().as_millis());
        save_to_ask(&app, &question, &plan, &region);
    });
    "Working it out now: a board appears in about 10 seconds, a 3D model in about half a minute, and it is explained on their screen when it is up. Tell them in a few words that it is on its way (for 3D, that it takes about half a minute); do not answer it yourself and do not call this again for it.".into()
}

/// The names of what was just drawn ("Cooper Station", "Interstellar"),
/// newest first: words Talk's listener should expect next (agent::keyterms).
static LOOK_TERMS: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

pub fn recent_terms() -> Vec<String> {
    LOOK_TERMS.lock().unwrap().clone()
}

/// The same, kept across launches: a restart forgot "Cooper Station" and
/// it was heard as "Cupertino station" (2026-11-04).
pub fn recent_terms_kept(storage: &crate::storage::Storage) -> Vec<String> {
    let mut t = recent_terms();
    for k in serde_json::from_str::<Vec<String>>(&storage.get_string_setting("look_terms", "[]")).unwrap_or_default() {
        if !t.iter().any(|x| x.eq_ignore_ascii_case(&k)) {
            t.push(k);
        }
    }
    t.truncate(8);
    t
}

/// Keeps a drawn thing's name for the listener: proper names only (a word
/// with a capital past the first), at most six.
fn remember_terms(text: &str) {
    let words: Vec<&str> = text.split(|c: char| !c.is_alphanumeric() && c != '\'').filter(|w| !w.is_empty()).collect();
    let mut found: Vec<String> = Vec::new();
    let mut run: Vec<&str> = Vec::new();
    for (i, w) in words.iter().enumerate() {
        if i > 0 && w.chars().next().is_some_and(|c| c.is_uppercase()) {
            run.push(w);
        } else {
            if !run.is_empty() {
                found.push(run.join(" "));
            }
            run.clear();
        }
    }
    if !run.is_empty() {
        found.push(run.join(" "));
    }
    let mut t = LOOK_TERMS.lock().unwrap();
    for f in found.into_iter().filter(|f| f.chars().count() >= 4) {
        t.retain(|x| !x.eq_ignore_ascii_case(&f));
        t.insert(0, f);
    }
    t.truncate(6);
}

/// Which look already has its picture started by `picture_brief`.
static EARLY_PICTURE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
/// The early picture itself, for the look it was made for: a one-picture
/// stage uses it rather than making another (it started with the question).
static EARLY_BYTES: Mutex<Option<(u64, Vec<u8>)>> = Mutex::new(None);
/// The stage pictures ready for the look being explained, by id.
static STAGE_READY: Mutex<(u64, Vec<String>)> = Mutex::new((0, Vec::new()));

/// Starts the stage: the realistic
/// picture is the board, and labels are pinned on the real parts as they
/// are said. Each picture is made (the early one reused for a single
/// picture), its parts are found in it, and it is sent to the layer the
/// moment it is ready. Returns the picture id each segment is said over.
fn start_stage(app: &AppHandle, my: u64, plan: &Plan) -> Vec<String> {
    let v = &plan.json;
    let text = |x: &serde_json::Value, k: &str| x.get(k).and_then(|t| t.as_str()).unwrap_or("").trim().to_string();
    let pictures: Vec<serde_json::Value> = v.get("stage").and_then(|s| s.get("pictures")).and_then(|p| p.as_array()).cloned().unwrap_or_default().into_iter().filter(|p| text(p, "picture").len() > 20).take(5).collect();
    let ids: Vec<String> = pictures.iter().enumerate().map(|(i, p)| { let id = text(p, "id"); if id.is_empty() { format!("p{}", i + 1) } else { id } }).collect();
    let segs: Vec<serde_json::Value> = v.get("segments").and_then(|s| s.as_array()).cloned().unwrap_or_default();
    let seg_pics: Vec<String> = segs.iter().map(|s| { let p = text(s, "picture"); if ids.contains(&p) { p } else { ids[0].clone() } }).collect();
    let pins_of = |s: &serde_json::Value| -> Vec<(String, String)> {
        s.get("pins").and_then(|p| p.as_array()).map(|a| a.iter().filter_map(|p| Some((p.get("label")?.as_str()?.trim().to_string(), p.get("find").and_then(|f| f.as_str()).unwrap_or("").trim().to_string()))).filter(|(l, _)| !l.is_empty()).take(3).collect()).unwrap_or_default()
    };
    let steps: Vec<serde_json::Value> = segs.iter().zip(&seg_pics).map(|(s, p)| serde_json::json!({ "picture": p, "pins": pins_of(s).into_iter().map(|(l, _)| l).collect::<Vec<_>>() })).collect();
    let _ = app.emit("look-stage", serde_json::json!({
        "title": plan.title,
        "timeline": ids.len() > 1,
        "pictures": pictures.iter().zip(&ids).map(|(p, id)| serde_json::json!({ "id": id, "era": text(p, "era"), "caption": text(p, "caption") })).collect::<Vec<_>>(),
        "steps": steps,
    }));
    *STAGE_READY.lock().unwrap() = (my, Vec::new());
    for (i, (p, id)) in pictures.iter().zip(ids.iter()).enumerate() {
        let finds: Vec<(String, String)> = segs.iter().zip(&seg_pics).filter(|(_, sp)| *sp == id).flat_map(|(s, _)| pins_of(s)).collect();
        let (app, id, prompt, single) = (app.clone(), id.clone(), text(p, "picture"), ids.len() == 1 && i == 0);
        std::thread::spawn(move || {
            let started = Instant::now();
            let current = || GEN.load(Ordering::SeqCst) == my;
            // The early picture, when this is the only one and it is on its way.
            let mut bytes: Option<Vec<u8>> = None;
            if single {
                while current() && EARLY_PICTURE.load(Ordering::SeqCst) == my && started.elapsed() < Duration::from_secs(40) {
                    if let Some(b) = EARLY_BYTES.lock().unwrap().as_ref().filter(|(g, _)| *g == my).map(|(_, b)| b.clone()) {
                        bytes = Some(b);
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(250));
                }
            }
            let bytes = match bytes {
                Some(b) => Ok(b),
                None => crate::screen_look::photo_said(&format!("{prompt}. Photorealistic, like a real photograph or a frame from the film: natural light, rich real detail, wide composition with every named part clearly visible. No text, letters, labels, arrows, logos or watermarks.")).map(|(b, _)| b),
            };
            if !current() {
                return;
            }
            match bytes {
                Ok(bytes) => {
                    let pins = locate_pins(&bytes, &finds);
                    if !current() {
                        return;
                    }
                    use base64::Engine;
                    let src = format!("data:image/jpeg;base64,{}", base64::engine::general_purpose::STANDARD.encode(&bytes));
                    println!("[look] stage picture {id} ready in {} ms, {} of {} part(s) found", started.elapsed().as_millis(), pins.iter().filter(|p| p.get("x").is_some_and(|x| x.is_number())).count(), finds.len());
                    let _ = app.emit("look-stage-picture", serde_json::json!({ "id": id, "src": src, "pins": pins }));
                }
                Err(why) => {
                    println!("[look] stage picture {id} not made: {why}");
                    let _ = app.emit("look-stage-picture", serde_json::json!({ "id": id, "failed": true }));
                }
            }
            let mut ready = STAGE_READY.lock().unwrap();
            if ready.0 == my {
                ready.1.push(id);
            }
        });
    }
    seg_pics
}

/// Whether the stage picture `id` is ready for look `my`.
fn stage_ready(my: u64, id: &str) -> bool {
    let ready = STAGE_READY.lock().unwrap();
    ready.0 == my && ready.1.iter().any(|x| x == id)
}

/// Where each named part is in the picture, found by a model that looks at
/// it: fractions of its width and height, or no place when it is not seen.
fn locate_pins(jpeg: &[u8], finds: &[(String, String)]) -> Vec<serde_json::Value> {
    if finds.is_empty() {
        return Vec::new();
    }
    let prompt = format!("PARTS TO FIND:\n{}", finds.iter().map(|(l, f)| format!("- {l}: {f}")).collect::<Vec<_>>().join("\n"));
    let raw = match crate::openai::generate_json_with_image(PIN_SYSTEM, &prompt, jpeg, "look_pins") {
        Ok(r) => r,
        Err(e) => {
            println!("[look] parts not found: {}", e.0);
            return finds.iter().map(|(l, _)| serde_json::json!({ "label": l })).collect();
        }
    };
    let found: Vec<serde_json::Value> = raw
        .get(raw.find('{').unwrap_or(0)..=raw.rfind('}').unwrap_or(0))
        .and_then(|t| serde_json::from_str::<serde_json::Value>(t).ok())
        .and_then(|v| v.get("pins").and_then(|p| p.as_array()).cloned())
        .unwrap_or_default();
    // The same part, however its label came back: exact, then by its words.
    let words = |s: &str| s.to_lowercase().split(|c: char| !c.is_alphanumeric()).filter(|w| w.len() > 2).map(str::to_string).collect::<Vec<_>>();
    let out: Vec<serde_json::Value> = finds
        .iter()
        .enumerate()
        .map(|(i, (label, _))| {
            let lw = words(label);
            let hit = found
                .iter()
                .find(|p| p.get("label").and_then(|l| l.as_str()).is_some_and(|l| l.trim().eq_ignore_ascii_case(label)))
                .or_else(|| found.iter().find(|p| p.get("label").and_then(|l| l.as_str()).is_some_and(|l| { let w = words(l); !lw.is_empty() && lw.iter().filter(|x| w.contains(x)).count() * 2 >= lw.len() })))
                .or_else(|| (found.len() == finds.len()).then(|| &found[i]));
            // Fractions, or percentages when that is what came back.
            let coord = |k: &str| hit.and_then(|p| p.get(k)).and_then(|x| x.as_f64()).map(|x| if x > 1.0 && x <= 100.0 { x / 100.0 } else { x }).filter(|x| (0.0..=1.0).contains(x));
            match (coord("x"), coord("y")) {
                (Some(x), Some(y)) => serde_json::json!({ "label": label, "x": x, "y": y }),
                _ => serde_json::json!({ "label": label }),
            }
        })
        .collect();
    if out.iter().all(|p| p.get("x").is_none()) {
        println!("[look] parts not placed; the model said: {}", raw.chars().take(300).collect::<String>());
    }
    out
}

const PIN_SYSTEM: &str = crate::named_prompt!("look.pin_system", "You find named parts in a picture so labels can be pinned on them. For each part, give the point at its centre as fractions of the picture's width and height from the top-left corner (x from 0 to 1, y from 0 to 1). When a part is small or not drawn clearly, give the point where it most likely is in this picture: it is a teaching picture, and the best place beats no label. Give no x and y only when the picture does not show that area at all. Answer with each label exactly as given before its colon, nothing after it. JSON only: {\"pins\": [{\"label\": \"...\", \"x\": 0.42, \"y\": 0.55}]}");

const PICTURE_BRIEF_SYSTEM: &str = crate::named_prompt!("look.picture_brief_system", "Someone asked to be shown something. If it has a real, recognisable look (from a film, a game or a book; a real place, building, machine, animal or object), answer {\"picture\": \"...\", \"search\": \"...\", \"page\": \"...\"}: picture describes it for an image maker exactly as it looks in its source, as close as you can (composition and camera position, lens, light and time of day, colours, materials, and the details people recognise it by); search is 2 to 5 words a free photo library would have: the real-world thing or concept behind it, never a film or brand name (a rotating space station from a film: \"O'Neill cylinder interior\"; a film's black hole: \"black hole illustration\"); page is its English Wikipedia article (or the real concept's, such as the O'Neill cylinder article), never a fan wiki, or \"\". A question may be misheard (\"the Eye Full Tower\" is the Eiffel Tower): describe what they plainly mean. If it is an abstract idea, a process with no single look, or unclear, answer {\"picture\": \"\"}. JSON only.");

/// A quick description of what it looks like, from the question alone, so
/// the picture is made while the explanation is planned.
/// Whether the subject may have space or a sky behind it (see "backdrop").
static BACKDROP: AtomicBool = AtomicBool::new(false);

/// `quote` really is in `question`: the same words in the same order,
/// ignoring case and punctuation.
fn quoted_in(quote: &str, question: &str) -> bool {
    let plain = |s: &str| s.to_lowercase().split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).collect::<Vec<_>>().join(" ");
    let q = plain(quote);
    !q.is_empty() && format!(" {} ", plain(question)).contains(&format!(" {q} "))
}

fn picture_brief(question: &str) -> Option<serde_json::Value> {
    let raw = crate::openai::generate_json(PICTURE_BRIEF_SYSTEM, &format!("WHAT THEY ASKED: {question}"), "look_picture_brief").ok()?;
    let v: serde_json::Value = serde_json::from_str(raw.get(raw.find('{')?..=raw.rfind('}')?)?).ok()?;
    v.get("picture").and_then(|p| p.as_str()).is_some_and(|p| p.trim().len() > 20).then_some(v)
}

/// The picture of what it looks like and real references for it, each on
/// its own thread and shown the moment it is ready, for this look only.
fn looks_like(app: AppHandle, my: u64, ll: serde_json::Value, with_picture: bool) {
    let text = |k: &str| ll.get(k).and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
    let (picture, search, page) = (text("picture"), text("search"), text("page"));
    if with_picture {
        let _ = app.emit("look-picture", serde_json::json!({ "making": true }));
    }
    let current = move || GEN.load(Ordering::SeqCst) == my;
    {
        let app = app.clone();
        std::thread::spawn(move || {
            let found = crate::screen_look::reference_images(&search, &page, 3);
            println!("[look] {} real reference(s) for \"{search}\"", found.len());
            if current() && !found.is_empty() {
                let refs: Vec<serde_json::Value> = found.into_iter().map(|(src, credit)| serde_json::json!({ "src": src, "credit": credit })).collect();
                let _ = app.emit("look-refs", serde_json::json!({ "refs": refs }));
            }
        });
    }
    if !with_picture || picture.is_empty() {
        return;
    }
    std::thread::spawn(move || {
        let started = Instant::now();
        let prompt = format!("{picture}. Photorealistic, like a frame from the film or a real photograph of it: cinematic light, rich real detail, wide 16:9 composition. No text, letters, logos or watermarks.");
        match crate::screen_look::photo_said(&prompt) {
            Ok((bytes, note)) if current() => {
                *EARLY_BYTES.lock().unwrap() = Some((my, bytes.clone()));
                use base64::Engine;
                let src = format!("data:image/jpeg;base64,{}", base64::engine::general_purpose::STANDARD.encode(&bytes));
                println!("[look] picture of what it looks like in {} ms", started.elapsed().as_millis());
                // Drawn for want of an image key: the caption says so.
                let _ = app.emit("look-picture", serde_json::json!({ "src": src, "caption": note.unwrap_or("What it looks like, made by Jelly") }));
            }
            Ok(_) => {}
            Err(why) => {
                println!("[look] no picture of what it looks like: {why}");
                if current() {
                    let _ = app.emit("look-picture", serde_json::json!({ "making": false }));
                }
            }
        }
    });
}

const TALK_ANSWERED_SYSTEM: &str = crate::named_prompt!("look.talk_answered_system", "A voice assistant was asked a question and handed it to a tool that explains it on the person's screen in its own words. You get the QUESTION and what the assistant said aloud BEFORE HANDING IT OVER. Did the assistant already give the explanation itself, the substance of the answer, so that the person would hear the same explanation twice? A greeting, an acknowledgement, saying it is on its way or a one-line teaser is NOT an answer. Reply with JSON only: {\"answered\": true} or {\"answered\": false}.");

/// Whether what Talk said before handing a question to Look already
/// explained it (then Look draws without saying it all again). None when
/// it could not be asked.
fn talk_already_answered(question: &str, said: &str) -> Option<bool> {
    let raw = crate::openai::generate_json(TALK_ANSWERED_SYSTEM, &format!("QUESTION: {question}\nSAID BEFORE HANDING IT OVER: {said}"), "look_answered").ok()?;
    let v: serde_json::Value = serde_json::from_str(raw.trim()).ok()?;
    let answered = v.get("answered")?.as_bool()?;
    println!("[look] Talk had said {} word(s) first: {}", said.split_whitespace().count(), if answered { "already the answer" } else { "not the answer" });
    Some(answered)
}

pub struct Plan {
    pub json: serde_json::Value,
    /// The 3D scene's code, written with the plan, or "keep".
    pub scene: Option<String>,
    /// Real models the scene asks for (people, vehicles...): id and the
    /// description they are made from.
    pub assets: Vec<(String, String)>,
    pub say: String,
    pub title: String,
    pub segments: usize,
    pub card: bool,
    pub model: bool,
    /// The picture is the stage.
    pub stage: bool,
}

/// The drawing plan, checked: at least one segment with words.
pub fn plan_of(raw: &str) -> Option<Plan> {
    let t = raw.trim().trim_start_matches("```json").trim_start_matches("```").trim_end_matches("```").trim();
    let mut v: serde_json::Value = serde_json::from_str(t).ok()?;
    // The scene travels on its own (it is code, and the layer gets it
    // before the plan).
    let scene = v.as_object_mut().and_then(|o| o.remove("scene")).and_then(|x| x.as_str().map(|c| c.trim().to_string())).filter(|c| !c.is_empty());
    let assets: Vec<(String, String)> = v
        .as_object_mut()
        .and_then(|o| o.remove("assets"))
        .and_then(|a| a.as_array().cloned())
        .unwrap_or_default()
        .iter()
        .filter_map(|a| {
            let id = a.get("id")?.as_str()?.trim().to_string();
            // A free library model by name, or a description to be made.
            let name = a.get("model").and_then(|m| m.as_str()).map(str::trim).filter(|m| LIBRARY.iter().any(|(n, _)| n == m));
            let what = match name {
                Some(n) => format!("lib:{n}"),
                None => a.get("prompt")?.as_str()?.trim().to_string(),
            };
            Some((id, what))
        })
        .filter(|(id, p)| !id.is_empty() && !p.is_empty())
        .take(3)
        .collect();
    let segs = v.get("segments")?.as_array()?;
    let say: Vec<String> = segs.iter().filter_map(|s| s.get("say").and_then(|x| x.as_str())).map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect();
    if say.is_empty() {
        return None;
    }
    Some(Plan {
        say: crate::openai::plain_dashes(&say.join(" ")),
        title: v.get("title").and_then(|x| x.as_str()).unwrap_or("Explained on your screen").chars().take(60).collect(),
        segments: say.len(),
        card: v.get("card").is_some_and(|c| c.is_object()),
        model: v.get("model").and_then(|m| m.get("parts")).and_then(|p| p.as_array()).is_some_and(|p| !p.is_empty()),
        stage: v.get("stage").and_then(|m| m.get("pictures")).and_then(|p| p.as_array()).is_some_and(|p| p.iter().any(|x| x.get("picture").and_then(|t| t.as_str()).is_some_and(|t| t.trim().len() > 20))),
        scene,
        assets,
        json: v,
    })
}

/// Kept as an Ask Jelly chat: the question, the answer, the
/// circled picture and the card, so it can be read again.
fn save_to_ask(app: &AppHandle, question: &str, plan: &Plan, region: &Region) {
    let storage = app.state::<crate::storage::Storage>();
    // A real Ask chat row first: turns need their session (live
    // 2026-10-30: a made-up id failed the foreign key, panicked under the
    // DB lock and took every later DB call with it).
    let chat_id = storage.open_session("Jelly Look", "chat", crate::jobs::now_ms());
    let dir = crate::app_paths::db_dir().join("looks");
    let _ = std::fs::create_dir_all(&dir);
    if !region.jpeg.is_empty() {
        let _ = std::fs::write(dir.join(format!("{chat_id}.jpg")), &region.jpeg);
    }
    let _ = std::fs::write(dir.join(format!("{chat_id}.json")), serde_json::json!({ "plan": plan.json, "app": region.app, "question": question }).to_string());
    storage.update_session_title(&chat_id, &plan.title);
    let asked = if question.is_empty() { "What is this?" } else { question };
    let user = if is_topic(region) { asked.to_string() } else { format!("{asked} (circled on screen, in {})", region.app) };
    storage.insert_session_turn(&chat_id, "user", &user);
    storage.insert_session_turn(&chat_id, "jelly", &plan.say);
    storage.close_session(&chat_id, crate::jobs::now_ms());
    let _ = app.emit("chats-changed", ());
}

/// Every named prompt in this file, for the registry test.
#[cfg(test)]
pub(crate) fn named_prompts() -> Vec<String> {
    vec![
        DESIGN_SKILL.to_string(),
        REVIEW_INTRO.to_string(),
        SCENE_GUIDE.to_string(),
        SCENE_INTRO.to_string(),
        SCENE_CODE_ONLY.to_string(),
        SCENE_IN_PLAN.to_string(),
        LOOK_SYSTEM.to_string(),
        PIN_SYSTEM.to_string(),
        PICTURE_BRIEF_SYSTEM.to_string(),
        TALK_ANSWERED_SYSTEM.to_string(),
        library_block("{list}"),
    ]
}

#[cfg(test)]
mod tests {

    /// Space behind the subject only from their own words.
    #[test]
    fn backdrop_only_from_their_words() {
        assert!(super::quoted_in("with the stars behind it", "Show me a black hole with the stars behind it."));
        assert!(!super::quoted_in("in space", "Show me a black hole"));
        assert!(!super::quoted_in("", "Show me a black hole"));
        assert!(!super::quoted_in("pace", "Show me a black hole in space"));
    }

    /// Heard as "the scoop" and "a stellar movie" right after drawing them
    /// (live 2026-11-04): the names drawn become words Talk expects.
    #[test]
    fn names_just_drawn_are_kept_for_the_listener() {
        remember_terms("Show me Cooper Station from Interstellar movie Cooper Station, inside");
        let t = recent_terms();
        assert!(t.iter().any(|x| x == "Cooper Station"), "{t:?}");
        assert!(t.iter().any(|x| x == "Interstellar"), "{t:?}");
        assert!(!t.iter().any(|x| x == "Show" || x == "movie"), "{t:?}");
    }
    use super::*;

    #[test]
    fn the_scene_comes_with_the_plan_and_travels_on_its_own() {
        let p = plan_of(r#"{"segments":[{"say":"This is the dial.","show":["dial"]}],"model":{"title":"Watch","parts":[{"id":"dial","name":"Dial","shape":"cylinder"}]},"scene":"kit.part('dial', new THREE.Mesh());","title":"Watch"}"#).unwrap();
        assert_eq!(p.scene.as_deref(), Some("kit.part('dial', new THREE.Mesh());"));
        assert!(p.json.get("scene").is_none(), "the layer gets the scene before the plan, not inside it");
        let k = plan_of(r#"{"segments":[{"say":"Deeper.","show":["dial"]}],"model":{"title":"Watch","parts":[{"id":"dial","name":"Dial","shape":"cylinder"}]},"scene":"keep","title":"Watch"}"#).unwrap();
        assert_eq!(k.scene.as_deref(), Some("keep"));
        assert!(same_words("Show me the watch in 3D!", "show me the  watch in 3D"));
        assert!(!same_words("show me the watch", "show me the piano"));
        assert!(look_system().contains("THE 3D SCENE") && look_system().contains("kit.gear"), "the planner writes the scene too");
    }

    #[test]
    fn a_still_cursor_circles_nothing() {
        assert!(path_area(&[(10.0, 10.0), (11.0, 10.0), (12.0, 11.0), (12.0, 12.0)]).is_none());
        let a = path_area(&[(100.0, 100.0), (300.0, 110.0), (310.0, 250.0), (90.0, 240.0), (100.0, 102.0)]).unwrap();
        assert_eq!(a, (82.0, 92.0, 236.0, 166.0));
    }

    /// Points along a line, `n` of them, from a to b.
    fn line(a: (f64, f64), b: (f64, f64), n: usize) -> Vec<(f64, f64)> {
        (0..=n).map(|i| { let t = i as f64 / n as f64; (a.0 + (b.0 - a.0) * t, a.1 + (b.1 - a.1) * t) }).collect()
    }

    #[test]
    fn moving_the_cursor_somewhere_is_not_circling() {
        // Live 2026-11-02: across the screen to the tour's Next button.
        assert!(path_area(&line((900.0, 300.0), (420.0, 860.0), 60)).is_none(), "a straight move");
        let mut l = line((100.0, 100.0), (600.0, 100.0), 40);
        l.extend(line((600.0, 100.0), (600.0, 500.0), 40));
        assert!(path_area(&l).is_none(), "an L");
        let mut u = line((100.0, 100.0), (100.0, 400.0), 30);
        u.extend(line((100.0, 400.0), (400.0, 400.0), 30));
        u.extend(line((400.0, 400.0), (400.0, 100.0), 30));
        assert!(path_area(&u).is_none(), "a U-turn");
        // A real circle, and a sloppy oval that stops short of closing.
        let ring = |turn: f64| -> Vec<(f64, f64)> { (0..=80).map(|i| { let a = turn * i as f64 / 80.0; (500.0 + 220.0 * a.cos(), 400.0 + 120.0 * a.sin()) }).collect() };
        assert!(path_area(&ring(2.0 * std::f64::consts::PI)).is_some(), "a full circle");
        assert!(path_area(&ring(1.75 * std::f64::consts::PI)).is_some(), "an oval left a little open");
        assert!(path_area(&ring(1.2 * std::f64::consts::PI)).is_none(), "a curve, not a circle");
    }

    #[test]
    fn a_plan_needs_words_and_keeps_its_card() {
        let p = plan_of(r#"{"segments":[{"say":"Each input is a question.","marks":[{"kind":"circle","box":[10,20,30,12]}],"show":["a1"]},{"say":"The next number is its answer.","marks":[],"show":["f1"]}],"card":{"title":"Tensors and targets","items":[{"id":"a1","kind":"pair","left":"[18]","right":"47"}]},"title":"Tensors and targets"}"#).unwrap();
        assert_eq!(p.segments, 2);
        assert!(p.card);
        assert_eq!(p.say, "Each input is a question. The next number is its answer.");
        assert!(plan_of(r#"{"segments":[{"say":""}]}"#).is_none());
        assert!(plan_of("not json").is_none());
        assert!(LOOK_SYSTEM.contains("PICTURE's pixels") && LOOK_SYSTEM.contains("JSON only"));
        assert!(look_system().contains("DESIGN SKILL") && !DESIGN_SKILL.contains('\u{2014}'), "the skill is sent, with no em dashes");
    }

    #[test]
    fn a_plan_can_bring_a_3d_model_instead_of_a_card() {
        let p = plan_of(r#"{"segments":[{"say":"Air comes in through the fan.","show":["fan"]}],"model":{"title":"Turbofan engine","parts":[{"id":"fan","name":"Fan","shape":"blades","size":[2,0.4,0.3],"pos":[0,0,0],"axis":"x","count":24,"spin":true}]},"title":"How a jet engine works"}"#).unwrap();
        assert!(p.model && !p.card);
        let empty = plan_of(r#"{"segments":[{"say":"Hi."}],"model":{"title":"x","parts":[]}}"#).unwrap();
        assert!(!empty.model, "a model with no parts is no model");
    }
}
