//! Opening Ask Jelly by tapping ⌘⌥ together.
//!
//! **Why this is not a global shortcut.** A registered shortcut binds to a
//! KEY plus modifiers; ⌘⌥ has no key, so the API cannot express it at all.
//! Apps that offer a modifier-pair trigger watch the modifier events
//! themselves, which is what this does, and the reason every app
//! offering it asks for Accessibility.
//!
//! **Why tapping, and not holding.** ⌘⌥ is the prefix of a great many
//! real shortcuts -- ⌘⌥I, ⌘⌥←, ⌘⌥Esc. Firing when both go down would open
//! the panel every time somebody starts one of those. So the pair has to
//! be *tapped*: pressed and released with
//!
//!   1. no other key pressed in between -- that is what separates ⌘⌥ from
//!      ⌘⌥-anything,
//!   2. no third modifier held -- ⌘⌥⇧ is somebody else's chord,
//!   3. and quickly, under `MAX_TAP`, so resting a hand on the modifiers
//!      while thinking never counts.
//!
//! All three conditions are needed. Any two of them still misfires in
//! ordinary use, which is the difference between a shortcut people like
//! and one they turn off within a day.
//!
//! Every decision is logged, including the reason a tap was rejected. This
//! cannot be tested from a machine that cannot press keys, so the thing it
//! owes its reader is an account of what it saw.
//!
//! **On Windows** there is no ⌘ an app can see. The pair is Ctrl+Alt
//! (one simple pair); the rules above
//! and the timings are the same ones (`handle`), fed by a keyboard hook
//! instead of AppKit's monitors.

#[cfg(target_os = "macos")]
use objc2_app_kit::{NSEvent, NSEventMask, NSEventModifierFlags};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

/// Longer than this and the modifiers were being held, not tapped.
const MAX_TAP: Duration = Duration::from_millis(400);
/// ⌘⌥ for Ask Jelly may be held a while, alone (holds of 520 ms and 1 s
/// were measured in ordinary use, and both were ignored at 400 ms). Any
/// other key pressed with it still cancels.
const MAX_ASK_HOLD: Duration = Duration::from_millis(1_500);

/// ⌘⌥ held cleanly this long starts asking (listening + circling) until it
/// is let go (one hotkey, asking only while it is kept pressed). Long
/// enough that ⌘⌥I and the other real ⌘⌥ shortcuts never start it.
const ASK_HOLD_START: Duration = Duration::from_millis(400);
/// This hold started asking, so letting go (or another key) ends it.
static ASK_STARTED: AtomicBool = AtomicBool::new(false);
/// Which press a pending start belongs to.
static ASK_SEQ: AtomicU64 = AtomicU64::new(0);

/// The pair is down, alone, and nothing else has happened yet.
static ARMED: AtomicBool = AtomicBool::new(false);
/// A key was pressed while the pair was down, so this is a real chord.
static POLLUTED: AtomicBool = AtomicBool::new(false);
/// When the pair went down, as millis since the process started.
static ARMED_AT: AtomicU64 = AtomicU64::new(0);
/// Which pair is down (`Pair as u8`).
static ARMED_PAIR: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

/// The pair this watches: ⌘⌥ (Ctrl+Alt on Windows), held to ask Jelly
/// (switchable).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Pair {
    AskJelly = 1,
}

/// The modifier keys held, as one set. The bits are AppKit's on every
/// system.
#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub struct Mods(usize);

impl Mods {
    pub const NONE: Mods = Mods(0);
    pub const SHIFT: Mods = Mods(1 << 17);
    pub const CONTROL: Mods = Mods(1 << 18);
    /// ⌥ on a Mac, Alt on Windows.
    pub const OPTION: Mods = Mods(1 << 19);
    /// ⌘ on a Mac, the Windows key on Windows.
    pub const COMMAND: Mods = Mods(1 << 20);
    /// Right Alt on Windows. Many keyboards type letters with it (AltGr,
    /// which Windows reports as Ctrl+Alt), so it is its own key here and
    /// never half of a pair.
    pub const ALT_GR: Mods = Mods(1 << 21);

    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }
    pub const fn contains(self, other: Mods) -> bool {
        self.0 & other.0 == other.0
    }
    /// Holds a modifier that is not one of `of`.
    pub const fn outside(self, of: Mods) -> bool {
        self.0 & !of.0 != 0
    }
}

impl std::ops::BitOr for Mods {
    type Output = Mods;
    fn bitor(self, rhs: Mods) -> Mods {
        Mods(self.0 | rhs.0)
    }
}

impl std::ops::BitOrAssign for Mods {
    fn bitor_assign(&mut self, rhs: Mods) {
        self.0 |= rhs.0;
    }
}

impl std::fmt::Debug for Mods {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let names: Vec<&str> = [(Mods::CONTROL, "Control"), (Mods::OPTION, ALT_NAME), (Mods::SHIFT, "Shift"), (Mods::COMMAND, COMMAND_NAME), (Mods::ALT_GR, "Right Alt")].iter().filter(|(m, _)| self.contains(*m)).map(|(_, n)| *n).collect();
        write!(f, "{}", if names.is_empty() { "none".to_string() } else { names.join("+") })
    }
}

#[cfg(not(windows))]
const ALT_NAME: &str = "Option";
#[cfg(not(windows))]
const COMMAND_NAME: &str = "Command";
#[cfg(windows)]
const ALT_NAME: &str = "Alt";
#[cfg(windows)]
const COMMAND_NAME: &str = "Win";

/// The Ask Jelly pair as people read it.
#[cfg(not(windows))]
pub const ASK_LABEL: &str = "\u{2318}\u{2325}";
#[cfg(windows)]
pub const ASK_LABEL: &str = "Ctrl+Alt";

impl Pair {
    fn flags(self) -> Mods {
        match self {
            #[cfg(not(windows))]
            Pair::AskJelly => Mods::COMMAND | Mods::OPTION,
            // Where a Mac holds ⌘⌥, a Windows keyboard holds Ctrl+Alt.
            #[cfg(windows)]
            Pair::AskJelly => Mods::CONTROL | Mods::OPTION,
        }
    }
    fn label(self) -> &'static str {
        match self {
            Pair::AskJelly => ASK_LABEL,
        }
    }
    fn from_u8(n: u8) -> Option<Pair> {
        match n {
            1 => Some(Pair::AskJelly),
            _ => None,
        }
    }
}
static ENABLED: AtomicBool = AtomicBool::new(false);

/// Every decision goes to `shortcuts.log` in the app's log folder as well
/// as stdout, so a reader's "the tap does nothing" can be answered from
/// their log (2026-10-06: it could not, the lines were stdout only).
pub(crate) fn log(line: &str) {
    use std::io::Write;
    println!("{line}");
    let dir = crate::app_paths::logs_dir();
    let _ = std::fs::create_dir_all(&dir);
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(dir.join("shortcuts.log")) {
        let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
        let _ = writeln!(f, "{secs} {line}");
    }
}

fn now_ms() -> u64 {
    static START: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_millis() as u64
}

/// Is the chord switched on?
/// A tap of ⌘⌥ starts Ask Jelly hands-free and the next tap stops it
/// (on at one press, off at the second); off, only a hold asks.
static ASK_TAP: AtomicBool = AtomicBool::new(true);

pub fn set_ask_tap(on: bool) {
    ASK_TAP.store(on, Ordering::SeqCst);
    log(&format!("[chord] {ASK_LABEL} tap {}", if on { "asks" } else { "does nothing (hold only)" }));
}

pub fn is_enabled() -> bool {
    ENABLED.load(Ordering::SeqCst)
}

pub fn set_enabled(on: bool) {
    ENABLED.store(on, Ordering::SeqCst);
    log(&format!("[chord] tap {ASK_LABEL} is {}", if on { "on" } else { "off" }));
}

/// The modifiers this cares about. `deviceIndependentFlagsMask` also
/// carries caps lock, function and numeric-pad bits, which change on their
/// own and would otherwise make "exactly the pair" impossible to satisfy.
#[cfg(target_os = "macos")]
fn chord_flags(event: &NSEvent) -> Mods {
    let all = unsafe { event.modifierFlags() };
    let mut m = Mods::NONE;
    for (ns, mine) in [(NSEventModifierFlags::Shift, Mods::SHIFT), (NSEventModifierFlags::Control, Mods::CONTROL), (NSEventModifierFlags::Option, Mods::OPTION), (NSEventModifierFlags::Command, Mods::COMMAND)] {
        if all.contains(ns) {
            m |= mine;
        }
    }
    m
}

/// Exactly one of the pairs, and nothing else.
fn which_pair(flags: Mods) -> Option<Pair> {
    [Pair::AskJelly].into_iter().find(|p| flags == p.flags())
}

/// Exactly the Ask Jelly pair, and nothing else.
fn is_the_pair(flags: Mods) -> bool {
    which_pair(flags) == Some(Pair::AskJelly)
}

/// One thing the keyboard did, as each system's watcher reports it.
#[derive(Clone, Copy, Debug)]
struct KeyEvent {
    /// A key that is not a modifier went down; else a modifier changed.
    key_down: bool,
    /// The modifiers held after it.
    flags: Mods,
}

/// Whether the keys of a hold are really still down when its wait ends.
/// Windows can keep a key's release from a watcher (the lock screen, a
/// window run as administrator), and a hold must not start on a memory.
#[cfg(windows)]
fn still_held() -> bool {
    hook::really_held()
}
#[cfg(not(windows))]
fn still_held() -> bool {
    true
}

/// The rules, for every system: what one keyboard event means for the
/// pair.
fn handle(ev: KeyEvent, app: &tauri::AppHandle, trace: bool) {
    let flags = ev.flags;
    if trace {
        println!("[chord/trace] {ev:?} armed={} pair={}", ARMED.load(Ordering::SeqCst), is_the_pair(flags));
    }

    // Any key at all while the pair is down means this is a real
    // chord (⌘⌥I and friends), not a tap.
    if ev.key_down {
        if ARMED.load(Ordering::SeqCst) {
            POLLUTED.store(true, Ordering::SeqCst);
            // A real shortcut after all: stop asking.
            if ASK_STARTED.swap(false, Ordering::SeqCst) {
                log(&format!("[chord] a key joined the held {ASK_LABEL}: asking stopped"));
                crate::hold_to_ask_end(app);
            }
        }
        return;
    }

    if let Some(pair) = which_pair(flags) {
        if !ARMED.swap(true, Ordering::SeqCst) {
            POLLUTED.store(false, Ordering::SeqCst);
            ARMED_AT.store(now_ms(), Ordering::SeqCst);
            ARMED_PAIR.store(pair as u8, Ordering::SeqCst);
            // The pair held cleanly: asking starts, until it is let go.
            if pair == Pair::AskJelly && is_enabled() {
                let seq = ASK_SEQ.fetch_add(1, Ordering::SeqCst) + 1;
                let app = app.clone();
                std::thread::spawn(move || {
                    std::thread::sleep(ASK_HOLD_START);
                    let still = move || ASK_SEQ.load(Ordering::SeqCst) == seq && ARMED.load(Ordering::SeqCst) && ARMED_PAIR.load(Ordering::SeqCst) == Pair::AskJelly as u8 && !POLLUTED.load(Ordering::SeqCst);
                    if !still() || !still_held() {
                        return;
                    }
                    let app2 = app.clone();
                    let _ = app.run_on_main_thread(move || {
                        if still() && !ASK_STARTED.swap(true, Ordering::SeqCst) {
                            log(&format!("[chord] {ASK_LABEL} held -- asking (listening and circling until let go)"));
                            crate::hold_to_ask_start(&app2);
                        }
                    });
                });
            }
        }
        return;
    }

    // Letting go takes two events, not one.
    //
    // Nobody releases two keys in the same instant: ⌘ comes up a
    // few milliseconds before ⌥, so between "both down" and
    // "nothing down" there is always a state with one still held.
    // The first version of this demanded empty flags the moment
    // the pair broke and therefore rejected EVERY real tap --
    // 108 traced events on 2026-09-26, every one of them
    // "other modifiers still held (Option)" or "(Command)".
    //
    // So a subset of the pair is still the tap in progress. Only a
    // modifier that was never part of it cancels.
    let armed_pair = Pair::from_u8(ARMED_PAIR.load(Ordering::SeqCst)).unwrap_or(Pair::AskJelly);
    let pair = armed_pair.flags();
    if ARMED.load(Ordering::SeqCst) && !flags.is_empty() {
        if flags.outside(pair) {
            ARMED.store(false, Ordering::SeqCst);
            log(&format!("[chord] ignored: another modifier joined ({flags:?})"));
            if ASK_STARTED.swap(false, Ordering::SeqCst) {
                crate::hold_to_ask_end(app);
            }
        }
        // Otherwise: still letting go. Wait for empty.
        return;
    }

    // Everything is up now. A hold that started asking ends here.
    if ASK_STARTED.swap(false, Ordering::SeqCst) {
        ARMED.store(false, Ordering::SeqCst);
        POLLUTED.store(false, Ordering::SeqCst);
        log(&format!("[chord] {ASK_LABEL} let go -- answering"));
        crate::hold_to_ask_end(app);
        return;
    }
    // Was it a clean, quick tap?
    if ARMED.swap(false, Ordering::SeqCst) {
        let held = now_ms().saturating_sub(ARMED_AT.load(Ordering::SeqCst));
        let polluted = POLLUTED.swap(false, Ordering::SeqCst);
        if polluted {
            log("[chord] ignored: a key was pressed while the pair was down");
        } else if held > if armed_pair == Pair::AskJelly { MAX_ASK_HOLD } else { MAX_TAP }.as_millis() as u64 {
            log(&format!("[chord] ignored: held for {held}ms, longer than a tap"));
        } else if !is_enabled() {
            log("[chord] tapped, but the chord is switched off");
        } else if armed_pair == Pair::AskJelly && ASK_TAP.load(Ordering::SeqCst) {
            // Tap to start, tap again to stop: it stays on through
            // answers.
            log(&format!("[chord] {} tapped in {held}ms -- asking hands-free", armed_pair.label()));
            crate::tap_to_ask(app);
        } else {
            // Hold only: a tap does nothing.
            log(&format!("[chord] {} tapped in {held}ms -- nothing (hold it to ask)", armed_pair.label()));
        }
    }
}

/// Starts watching. Safe to call more than once; only the first takes.
///
/// TWO monitors, and both are needed.
///
/// `addGlobalMonitorForEvents` only ever sees events on their way to
/// OTHER applications -- by design, so an app cannot spy on its own
/// keystrokes through the back door. The consequence is the one that bit
/// this on 2026-09-26: with Jelly's own Settings window focused, every
/// modifier press went to Jelly, the global monitor saw nothing, and the
/// chord appeared not to work at all. The local monitor covers exactly
/// that case.
///
/// The local one returns the event untouched. Returning null would
/// swallow the keystroke, and tapping a modifier pair must never eat
/// something meant for the window in front.
#[cfg(target_os = "macos")]
pub fn watch(app: tauri::AppHandle) {
    static STARTED: std::sync::Once = std::sync::Once::new();
    STARTED.call_once(|| {
        // Set JELLY_CHORD_TRACE=1 to see every modifier event that
        // reaches us. Off by default -- it is one line per keypress.
        //
        // Kept because it is what actually found the bug. Three attempts
        // at "why does the tap do nothing" were reasoned from the code and
        // all three were wrong; the trace answered it on the first run
        // (the flags said 0x80000 and 0x100000 -- Option and Command,
        // alone, which is what a two-key release looks like in between).
        // The next person to wonder why a tap did nothing should reach for
        // this before reaching for a theory.
        let trace = std::env::var("JELLY_CHORD_TRACE").is_ok();
        let on_event = move |event: &NSEvent, app: &tauri::AppHandle| {
            let kind = unsafe { event.r#type() };
            handle(KeyEvent { key_down: kind == objc2_app_kit::NSEventType::KeyDown, flags: chord_flags(event) }, app, trace);
        };

        let mask = NSEventMask::FlagsChanged | NSEventMask::KeyDown;

        // Everything happening in other apps.
        let global_app = app.clone();
        let global = block2::RcBlock::new(move |event: std::ptr::NonNull<NSEvent>| {
            on_event(unsafe { event.as_ref() }, &global_app);
        });
        let global_token = unsafe { NSEvent::addGlobalMonitorForEventsMatchingMask_handler(mask, &global) };

        // And everything happening in Jelly's own windows, which the
        // global monitor is not allowed to see.
        let local_app = app.clone();
        let local = block2::RcBlock::new(move |event: std::ptr::NonNull<NSEvent>| -> *mut NSEvent {
            on_event(unsafe { event.as_ref() }, &local_app);
            // Passed straight through, never consumed.
            event.as_ptr()
        });
        let local_token = unsafe { NSEvent::addLocalMonitorForEventsMatchingMask_handler(mask, &local) };

        match (global_token.is_some(), local_token.is_some()) {
            (true, true) => log("[chord] watching for \u{2318}\u{2325} held (Ask Jelly), other apps and our own"),
            (false, true) => log(&format!("[chord] watching our own windows only -- the global monitor was refused, is Accessibility granted?")),
            (true, false) => log(&format!("[chord] watching other apps only -- the local monitor was refused")),
            (false, false) => log(&format!("[chord] could not start either modifier watcher -- is Accessibility granted?")),
        }
        // Deliberately leaked: the monitors live for the life of the app,
        // and dropping a token stops it.
        std::mem::forget(global_token);
        std::mem::forget(local_token);
        std::mem::forget(global);
        std::mem::forget(local);
    });
}

/// Starts watching. Safe to call more than once; only the first takes.
///
/// One keyboard hook sees every key, in other apps and in Jelly's own
/// windows, and passes each one on untouched: nothing the person presses
/// is ever eaten.
#[cfg(windows)]
pub fn watch(app: tauri::AppHandle) {
    static STARTED: std::sync::Once = std::sync::Once::new();
    STARTED.call_once(|| hook::start(app));
}

// ---- which keys are held, on a Windows keyboard ---------------------------

/// The eight modifier keys of a Windows keyboard, one bit each.
const HELD_LCTRL: u8 = 1;
const HELD_RCTRL: u8 = 1 << 1;
const HELD_LALT: u8 = 1 << 2;
const HELD_RALT: u8 = 1 << 3;
const HELD_LSHIFT: u8 = 1 << 4;
const HELD_RSHIFT: u8 = 1 << 5;
const HELD_LWIN: u8 = 1 << 6;
const HELD_RWIN: u8 = 1 << 7;

/// The bit of a modifier key, from its Windows virtual-key code; `None`
/// for every other key.
#[cfg_attr(not(windows), allow(dead_code))]
fn held_bit(vk: u32) -> Option<u8> {
    Some(match vk {
        0xA2 => HELD_LCTRL,
        0xA3 => HELD_RCTRL,
        0xA4 => HELD_LALT,
        0xA5 => HELD_RALT,
        0xA0 => HELD_LSHIFT,
        0xA1 => HELD_RSHIFT,
        0x5B => HELD_LWIN,
        0x5C => HELD_RWIN,
        _ => return None,
    })
}

/// The held keys as the modifiers the rules read. Either Ctrl is Ctrl;
/// Right Alt is its own key (see `Mods::ALT_GR`).
#[cfg_attr(not(windows), allow(dead_code))]
fn mods_of_held(held: u8) -> Mods {
    let mut m = Mods::NONE;
    if held & (HELD_LCTRL | HELD_RCTRL) != 0 {
        m |= Mods::CONTROL;
    }
    if held & HELD_LALT != 0 {
        m |= Mods::OPTION;
    }
    if held & HELD_RALT != 0 {
        m |= Mods::ALT_GR;
    }
    if held & (HELD_LSHIFT | HELD_RSHIFT) != 0 {
        m |= Mods::SHIFT;
    }
    if held & (HELD_LWIN | HELD_RWIN) != 0 {
        m |= Mods::COMMAND;
    }
    m
}

#[cfg(windows)]
mod hook {
    use super::*;
    use crate::dictation::win_input;
    use windows::Win32::Foundation::{LPARAM, LRESULT, WPARAM};
    use windows::Win32::UI::WindowsAndMessaging::{CallNextHookEx, DispatchMessageW, GetMessageW, SetWindowsHookExW, TranslateMessage, KBDLLHOOKSTRUCT, MSG, WH_KEYBOARD_LL, WM_KEYDOWN, WM_SYSKEYDOWN};

    static APP: std::sync::OnceLock<tauri::AppHandle> = std::sync::OnceLock::new();
    static TRACE: AtomicBool = AtomicBool::new(false);
    /// The modifier keys down now, by what the hook has seen (`HELD_*`).
    static HELD: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

    const KEYS: [(u16, u8); 8] = [
        (win_input::VK_LCONTROL, HELD_LCTRL),
        (win_input::VK_RCONTROL, HELD_RCTRL),
        (win_input::VK_LMENU, HELD_LALT),
        (win_input::VK_RMENU, HELD_RALT),
        (win_input::VK_LSHIFT, HELD_LSHIFT),
        (win_input::VK_RSHIFT, HELD_RSHIFT),
        (win_input::VK_LWIN, HELD_LWIN),
        (win_input::VK_RWIN, HELD_RWIN),
    ];

    /// The keys the hook believes are held are down on the keyboard too.
    pub fn really_held() -> bool {
        let held = HELD.load(Ordering::SeqCst);
        held != 0 && KEYS.iter().all(|(vk, bit)| held & bit == 0 || win_input::is_down(*vk))
    }

    /// Forgets keys whose release never reached the hook (the lock screen
    /// takes Win+L and Ctrl+Alt+Del for itself). Not while a hold is
    /// running: Jelly lets go of held modifiers for the system when it
    /// types, and the finger is still on the key.
    fn forget_lost(held: u8, except: u8) -> u8 {
        if ASK_STARTED.load(Ordering::SeqCst) {
            return held;
        }
        let mut now = held;
        for (vk, bit) in KEYS {
            if bit != except && held & bit != 0 && !win_input::is_down(vk) {
                now &= !bit;
            }
        }
        now
    }

    fn on_key(vk: u32, scan: u32, down: bool) {
        let Some(app) = APP.get() else { return };
        let ev = match held_bit(vk) {
            Some(bit) => {
                // The Left Ctrl that Windows makes up in front of Right
                // Alt on keyboards with AltGr: nobody pressed it.
                if vk == 0xA2 && scan == 0x21D {
                    return;
                }
                let before = HELD.load(Ordering::SeqCst);
                let cleaned = forget_lost(before, bit);
                let after = if down { cleaned | bit } else { cleaned & !bit };
                HELD.store(after, Ordering::SeqCst);
                // A held key repeats itself; only a change is news.
                if after == before {
                    return;
                }
                KeyEvent { key_down: false, flags: mods_of_held(after) }
            }
            None if down => {
                let held = forget_lost(HELD.load(Ordering::SeqCst), 0);
                HELD.store(held, Ordering::SeqCst);
                KeyEvent { key_down: true, flags: mods_of_held(held) }
            }
            None => return,
        };
        // The rules run on the main thread, as on the Mac, and the hook
        // returns at once: Windows drops a hook that keeps a key waiting.
        let app2 = app.clone();
        let trace = TRACE.load(Ordering::SeqCst);
        let _ = app.run_on_main_thread(move || handle(ev, &app2, trace));
    }

    unsafe extern "system" fn on_hook(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
        if code == 0 {
            let k = unsafe { &*(lparam.0 as *const KBDLLHOOKSTRUCT) };
            // Jelly's own typing is not the person's.
            if k.dwExtraInfo != win_input::OURS {
                let down = matches!(wparam.0 as u32, WM_KEYDOWN | WM_SYSKEYDOWN);
                on_key(k.vkCode, k.scanCode, down);
            }
        }
        unsafe { CallNextHookEx(None, code, wparam, lparam) }
    }

    pub fn start(app: tauri::AppHandle) {
        TRACE.store(std::env::var("JELLY_CHORD_TRACE").is_ok(), Ordering::SeqCst);
        let _ = APP.set(app);
        // The hook is called on the thread that set it, through that
        // thread's messages, so it gets a thread that does only this.
        let spawned = std::thread::Builder::new().name("key-watch".into()).spawn(|| unsafe {
            let module = windows::Win32::System::LibraryLoader::GetModuleHandleW(None).ok().map(|m| windows::Win32::Foundation::HINSTANCE(m.0));
            match SetWindowsHookExW(WH_KEYBOARD_LL, Some(on_hook), module, 0) {
                Ok(_) => log(&format!("[chord] watching for {ASK_LABEL} held (Ask Jelly), other apps and our own")),
                Err(e) => {
                    log(&format!("[chord] could not start the key watcher: {e}"));
                    return;
                }
            }
            let mut msg = MSG::default();
            while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        });
        if spawned.is_err() {
            log("[chord] could not start the key watcher's thread");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The three conditions, stated as the rules they are. The event side
    /// cannot be exercised without a keyboard, so what is pinned here is
    /// the judgement: which flag combinations count as the pair.
    #[cfg(not(windows))]
    #[test]
    fn only_command_and_option_together_count_as_the_pair() {
        let cmd = Mods::COMMAND;
        let opt = Mods::OPTION;
        let shift = Mods::SHIFT;
        let ctrl = Mods::CONTROL;

        assert!(is_the_pair(cmd | opt));
        assert!(is_the_pair(opt | cmd), "order is not a thing flags have");

        // Not the pair: too few, too many, or the wrong ones.
        assert!(!is_the_pair(cmd));
        assert!(!is_the_pair(opt));
        assert!(!is_the_pair(Mods::NONE));
        assert!(!is_the_pair(cmd | opt | shift), "⌘⌥⇧ is somebody else's chord");
        assert!(!is_the_pair(cmd | opt | ctrl));
        assert!(!is_the_pair(ctrl | opt), "⌃⌥ is a different pair");
        assert_eq!(which_pair(ctrl | opt), None, "⌃⌥ does nothing");
        assert_eq!(which_pair(ctrl | opt | shift), None);
        assert_eq!(which_pair(ctrl), None);
    }

    /// The same judgement on a Windows keyboard: Ctrl+Alt, alone.
    #[cfg(windows)]
    #[test]
    fn only_ctrl_and_alt_together_count_as_the_pair() {
        let (ctrl, alt) = (Mods::CONTROL, Mods::OPTION);
        assert!(is_the_pair(ctrl | alt));
        assert!(!is_the_pair(ctrl));
        assert!(!is_the_pair(alt));
        assert!(!is_the_pair(Mods::NONE));
        assert!(!is_the_pair(ctrl | alt | Mods::SHIFT));
        assert!(!is_the_pair(ctrl | alt | Mods::COMMAND));
        assert!(!is_the_pair(Mods::COMMAND | alt), "Win+Alt is not the pair here");
    }

    /// A Windows keyboard's keys as the rules read them.
    #[test]
    fn windows_keys_become_the_modifiers_the_rules_read() {
        let pair = Mods::CONTROL | Mods::OPTION;
        assert_eq!(mods_of_held(HELD_LCTRL | HELD_LALT), pair);
        // Either Ctrl is Ctrl: Right Ctrl is no longer a key of its own.
        assert_eq!(mods_of_held(HELD_RCTRL | HELD_LALT), pair);
        // Ctrl+Win, from either side of the keyboard.
        assert_eq!(mods_of_held(HELD_LCTRL | HELD_LWIN), Mods::CONTROL | Mods::COMMAND);
        assert_eq!(mods_of_held(HELD_RCTRL | HELD_RWIN), Mods::CONTROL | Mods::COMMAND);
        // Right Alt types letters on many keyboards: never half of the pair.
        assert_ne!(mods_of_held(HELD_LCTRL | HELD_RALT), pair);
        assert!(mods_of_held(HELD_LCTRL | HELD_RALT).outside(pair));
        assert_eq!(mods_of_held(HELD_LSHIFT), Mods::SHIFT);
        assert_eq!(mods_of_held(HELD_RSHIFT | HELD_RWIN), Mods::SHIFT | Mods::COMMAND);
        assert_eq!(mods_of_held(0), Mods::NONE);

        assert_eq!(held_bit(0xA3), Some(HELD_RCTRL));
        assert_eq!(held_bit(0xA4), Some(HELD_LALT));
        assert_eq!(held_bit(0x5B), Some(HELD_LWIN));
        assert_eq!(held_bit(0x41), None, "the A key is no modifier");
    }

    /// Letting go of two keys is two events, and the state in between is
    /// still the tap.
    ///
    /// This is the bug that made the whole feature look dead: 108 traced
    /// events on 2026-09-26, every one rejected as "other modifiers still
    /// held" because ⌘ came up a few milliseconds before ⌥.
    #[test]
    fn releasing_one_key_before_the_other_does_not_cancel_the_tap() {
        let pair = Pair::AskJelly.flags();
        let (cmd, opt) = if cfg!(windows) { (Mods::CONTROL, Mods::OPTION) } else { (Mods::COMMAND, Mods::OPTION) };
        assert_eq!(cmd | opt, pair);
        let outside = |flags: Mods| flags.outside(pair);

        // Mid-release: one of the pair is still down. Not a cancellation.
        assert!(!outside(cmd), "⌘ still held on the way up is the tap finishing");
        assert!(!outside(opt), "and so is ⌥");
        assert!(!outside(pair));

        // A modifier that was never part of the pair cancels it.
        assert!(outside(pair | Mods::SHIFT));
        #[cfg(not(windows))]
        assert!(outside(pair | Mods::CONTROL));
        assert!(outside(Mods::SHIFT));
        assert!(outside(pair | Mods::ALT_GR));
    }

    #[test]
    fn a_tap_is_shorter_than_a_hold() {
        assert!(MAX_TAP.as_millis() >= 250, "too short to press two keys deliberately");
        assert!(MAX_TAP.as_millis() <= 600, "long enough to catch a resting hand");
    }
}
