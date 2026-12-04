mod backend;
mod memory_edit;
mod first_loop;
mod first_chat;
mod brought;
mod notes_read;
mod notion_read;
mod quick_note;
mod reading;
mod window_spots;
mod win_tray_pin;
mod signin;
mod user_features;
mod tour;
mod batch;
mod briefing_text;
mod capture;
mod cloud_transcribe;
mod commands;
mod conversations;
mod deliberation;
mod dev_export;
mod git_watch;
mod modifier_chord;

/// The coding-agent hand-off, off for now. See `SHOW_SEND_TO_AGENT` in
/// `Tasks.tsx`, which hides the button this work feeds; both flip
/// together.
const SEND_TO_AGENT_ENABLED: bool = false;
mod meeting_batch;
mod dictation;
mod embeddings;
mod export;
mod mcp_socket;
mod mcp_tools;
mod mcp_clients;
mod agent_apps;
mod credit_usage;
mod logins;
mod google_auth;
mod google_sync;
mod home;
mod actions;
mod deck;
mod meeting_audio;
mod meeting_transcribe;
mod meeting_stream;
mod meeting_helper;
#[cfg(test)]
mod transcribe_probe;
mod notes_export;
mod note_change;
#[cfg(test)]
mod evals;
mod second_search;
#[cfg(any(test, feature = "eval-cli"))]
mod eval_grade;
mod guard;
mod jobs;
mod keychain;
mod mail;
mod episodes;
mod profile;
mod procedural;
mod portrait;
mod social;
mod linkedin;
mod drafts;
mod skills;
mod reconcile;
mod typesafe;
mod memory_tools;
mod app_tools;
mod notifications;
mod notify;
mod os_words;
pub mod prompts;
mod openai;
pub mod account_sync;
mod agent;
mod persona;
mod permissions;
mod relevance;
mod task_help;
mod resolution;
mod retrieval;
mod scrub;
mod speech;
mod db_lock;
mod storage;
mod summary_md;
mod transcribe_quality;
mod system_audio;
mod usage;
mod egress;
mod answers;
mod training_export;
mod replay_export;
mod procedure_export;
mod ask_export;
mod ask_decide;
#[cfg(test)]
mod ask_decide_eval;
mod ask_plan;
mod speed;
mod ask_route;
mod notch;
mod voice_out;
mod wake;
mod tasks;
mod timeref;
mod memory_search;
mod usage_ping;
mod plan_interest;
mod meeting_loops;
mod situation;
mod checkin;
mod meeting_assist;
mod meeting_brief;
mod initiative;
mod person_card;
mod offers;
mod next_step;
mod agent_watch;
mod clips_watch;
pub(crate) mod rt;
mod person_dossier;
mod prep_research;
mod calendly;
mod import;
mod supermemory;
mod edits;
mod edits_style;
mod remembered_dates;
mod features;
mod line;
mod local_agents;
mod local_runner;
// The cloud copy, apart from iMessage.
mod cloud_copy;
mod phone;
mod phone_notes;
mod phone_e2e;
mod phone_push;
mod phone_talk;
mod agents;
mod agent_context;
mod skills_view;
mod bring_in;
mod coding;
mod job_context;
mod job_care;
mod job_trust;
mod library;
mod work_briefs;
mod work_card;
mod work_now;
mod coding_memory;
mod picker;
mod pack;
mod work_lessons;
mod connectors;
mod cloud_coding;
mod coding_setup;
mod coding_place;
mod dream;
mod dream_work;
mod loop_owner;
mod loop_settle;
mod final_step;
mod bot_handin;
mod paste;
mod screen_look;
mod look;
mod watches;
mod vocab;
mod your_voice;
mod agent_browser;
mod accounts;
mod own_ai;
mod email_updates;
mod carry_on;
mod carry_from_pro;
mod try_pro;
mod own_engine;
#[cfg(debug_assertions)]
mod dev_door;
mod app_paths;
mod onboarding;
mod briefing;
mod vector_store;
mod updater;
mod product;
mod dock;

use capture::CaptureEngine;
use guard::PrivacyGuard;
#[cfg(target_os = "macos")]
use objc2::runtime::AnyObject;
#[cfg(target_os = "macos")]
use objc2::{ClassType, MainThreadMarker};
#[cfg(target_os = "macos")]
use objc2_app_kit::{NSPanel, NSPopUpMenuWindowLevel, NSWindowCollectionBehavior, NSWindowStyleMask};
#[cfg(target_os = "macos")]
use objc2_core_graphics::CGColor;
use speech::VoiceListener;
use storage::Storage;
use tauri::{Emitter, Manager};
use tauri_plugin_global_shortcut::ShortcutState;
use vector_store::VectorStore;

/// What Windows offers in place of `open`, `pbcopy`, `pgrep` and `kill`:
/// one place, so every file that shells out on the Mac does the same
/// thing here.
#[cfg(windows)]
pub(crate) mod win_shell {
    use std::os::windows::process::CommandExt;
    use windows::core::PCWSTR;

    /// CREATE_NO_WINDOW: a helper started from a window app must not
    /// flash a console.
    pub const NO_WINDOW: u32 = 0x0800_0000;

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    /// Opens a link, file, folder or settings page with whatever Windows
    /// uses for it, as double-clicking it would.
    pub fn open(target: &str) -> Result<(), String> {
        use windows::Win32::UI::Shell::ShellExecuteW;
        use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
        let verb = wide("open");
        let file = wide(target);
        // SAFETY: both strings are NUL-terminated and outlive the call.
        let result = unsafe { ShellExecuteW(None, PCWSTR(verb.as_ptr()), PCWSTR(file.as_ptr()), PCWSTR::null(), PCWSTR::null(), SW_SHOWNORMAL) };
        // Windows' own contract: above 32 means it opened.
        if result.0 as usize > 32 {
            Ok(())
        } else {
            Err("Windows could not open it".to_string())
        }
    }

    /// Shows a file in its folder, selected.
    pub fn reveal(path: &std::path::Path) {
        let _ = std::process::Command::new("explorer.exe").arg(format!("/select,{}", path.display())).spawn();
    }

    /// Whether a program with this file name (`Cursor.exe`) is running.
    pub fn process_running(image: &str) -> bool {
        std::process::Command::new("tasklist")
            .args(["/FI", &format!("IMAGENAME eq {image}"), "/FO", "CSV", "/NH"])
            .creation_flags(NO_WINDOW)
            .output()
            .map(|o| String::from_utf8_lossy(&o.stdout).to_lowercase().contains(&image.to_lowercase()))
            .unwrap_or(false)
    }

    /// Ends a process and everything it started. `force` is the Mac's
    /// SIGKILL; without it the process is asked to close.
    pub fn end_process(pid: u32, force: bool) {
        let mut cmd = std::process::Command::new("taskkill");
        cmd.args(["/PID", &pid.to_string(), "/T"]);
        // A program with no window cannot be asked; only /F ends it.
        if force {
            cmd.arg("/F");
        }
        let _ = cmd.creation_flags(NO_WINDOW).output();
    }

    /// Puts text on the clipboard.
    pub fn copy_text(text: &str) -> Result<(), String> {
        use windows::Win32::Foundation::{GlobalFree, HANDLE};
        use windows::Win32::System::DataExchange::{CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData};
        use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
        const CF_UNICODETEXT: u32 = 13;
        let units = wide(text);
        let fail = || "couldn't copy it".to_string();
        // SAFETY: the block is sized for `units`, filled while locked,
        // and handed to the clipboard, which owns it from then on; it is
        // freed here only when the clipboard did not take it.
        unsafe {
            let block = GlobalAlloc(GMEM_MOVEABLE, units.len() * 2).map_err(|_| fail())?;
            let at = GlobalLock(block) as *mut u16;
            if at.is_null() {
                let _ = GlobalFree(Some(block));
                return Err(fail());
            }
            std::ptr::copy_nonoverlapping(units.as_ptr(), at, units.len());
            let _ = GlobalUnlock(block);
            if OpenClipboard(None).is_err() {
                let _ = GlobalFree(Some(block));
                return Err(fail());
            }
            let _ = EmptyClipboard();
            let set = SetClipboardData(CF_UNICODETEXT, Some(HANDLE(block.0)));
            let _ = CloseClipboard();
            if set.is_err() {
                let _ = GlobalFree(Some(block));
                return Err(fail());
            }
        }
        Ok(())
    }

    /// What a file window is for.
    pub enum Choose<'a> {
        /// One folder.
        Folder,
        /// Any number of files of these kinds ("Videos", ["mp4", "mov"]).
        Files(&'a str, &'a [&'a str]),
    }

    /// Windows' own file window. What the person picked, as paths;
    /// empty when they closed it without choosing. It runs on a thread
    /// of its own, set up the way the window needs, so it can be asked
    /// for from any thread; the caller waits for the answer.
    pub fn choose(what: Choose<'_>, title: &str) -> Result<Vec<String>, String> {
        use windows::core::HSTRING;
        use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED};
        use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
        use windows::Win32::UI::Shell::{
            FileOpenDialog, IFileOpenDialog, FOS_ALLOWMULTISELECT, FOS_FORCEFILESYSTEM, FOS_PICKFOLDERS, SIGDN_FILESYSPATH,
        };
        let title = HSTRING::from(title);
        let filter = match &what {
            Choose::Folder => None,
            Choose::Files(label, kinds) => Some((HSTRING::from(*label), HSTRING::from(kinds.iter().map(|k| format!("*.{k}")).collect::<Vec<_>>().join(";")))),
        };
        let folder = matches!(what, Choose::Folder);
        let asked = std::thread::spawn(move || {
            // SAFETY: COM is set up on this thread for the length of the
            // window and taken down after; every string outlives the
            // call that reads it, and each path Windows hands back is
            // freed once copied.
            unsafe {
                if CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_err() {
                    return Err("the file window could not be opened".to_string());
                }
                let picked = (|| -> windows::core::Result<Vec<String>> {
                    let dialog: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER)?;
                    let kind = if folder { FOS_PICKFOLDERS } else { FOS_ALLOWMULTISELECT };
                    dialog.SetOptions(dialog.GetOptions()? | kind | FOS_FORCEFILESYSTEM)?;
                    let _ = dialog.SetTitle(&title);
                    // A failure here just leaves every file pickable.
                    if let Some((label, pattern)) = &filter {
                        let _ = dialog.SetFileTypes(&[COMDLG_FILTERSPEC { pszName: windows::core::PCWSTR(label.as_ptr()), pszSpec: windows::core::PCWSTR(pattern.as_ptr()) }]);
                    }
                    // An error here is the person closing the window.
                    if dialog.Show(None).is_err() {
                        return Ok(Vec::new());
                    }
                    let items = dialog.GetResults()?;
                    let mut paths = Vec::new();
                    for i in 0..items.GetCount()? {
                        let name = items.GetItemAt(i)?.GetDisplayName(SIGDN_FILESYSPATH)?;
                        if let Ok(path) = name.to_string() {
                            paths.push(path);
                        }
                        CoTaskMemFree(Some(name.0 as *const core::ffi::c_void));
                    }
                    Ok(paths)
                })();
                CoUninitialize();
                picked.map_err(|_| "the file window could not be opened".to_string())
            }
        });
        asked.join().unwrap_or_else(|_| Err("the file window could not be opened".to_string()))
    }

    /// The title of the window in front, for the logs.
    pub fn front_window_title() -> String {
        use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowTextW};
        let mut buf = [0u16; 256];
        // SAFETY: plain queries; the buffer's length bounds the copy.
        let n = unsafe { GetWindowTextW(GetForegroundWindow(), &mut buf) };
        String::from_utf16_lossy(&buf[..n.max(0) as usize])
    }
}

/// The floating panels on Windows. Tauri's own always-on-top windows,
/// made unable to take the keyboard unless a panel has a text box
/// (`allow_typing`), and shown without becoming the active window, so a
/// panel arriving never takes the keys from what the person is typing in.
#[cfg(windows)]
pub(crate) mod win_panel {
    use windows::Win32::UI::WindowsAndMessaging::{
        SetWindowPos, ShowWindow, HWND_TOPMOST, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SW_SHOWNOACTIVATE,
    };

    /// The panels with a text box: shown with the keyboard.
    static TAKES_KEYS: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

    pub fn set_takes_keys(label: &str) {
        let mut list = TAKES_KEYS.lock().unwrap();
        if !list.iter().any(|l| l == label) {
            list.push(label.to_string());
        }
    }

    pub fn takes_keys(label: &str) -> bool {
        TAKES_KEYS.lock().unwrap().iter().any(|l| l == label)
    }

    /// Keeps a panel above ordinary windows without activating it.
    pub fn raise(window: &tauri::WebviewWindow) {
        if let Ok(hwnd) = window.hwnd() {
            // SAFETY: the live window behind this Tauri window.
            unsafe {
                let _ = SetWindowPos(hwnd, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
            }
        }
    }

    /// Shows a panel without making it the active window. Tauri's own
    /// `show` activates what it shows, so Windows is asked first; `show`
    /// then finds it already up, changes nothing, and keeps Tauri's
    /// record right so a later `hide` works.
    pub fn show_quietly(window: &tauri::WebviewWindow) {
        if let Ok(hwnd) = window.hwnd() {
            // SAFETY: as in `raise`.
            unsafe {
                let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            }
        }
        let _ = window.show();
        raise(window);
    }
}

/// Every panel shows on every Space, over full-screen apps too.
#[cfg(target_os = "macos")]
const PANEL_BEHAVIOR: NSWindowCollectionBehavior = NSWindowCollectionBehavior(
    NSWindowCollectionBehavior::CanJoinAllSpaces.0
        | NSWindowCollectionBehavior::FullScreenAuxiliary.0
        | NSWindowCollectionBehavior::Stationary.0
        | NSWindowCollectionBehavior::IgnoresCycle.0,
);

/// Real bug found live: with only Tauri's own `.always_on_top(true)` /
/// `.visible_on_all_workspaces(true)` builder options (which map to
/// `NSFloatingWindowLevel` and `NSWindowCollectionBehaviorCanJoinAllSpaces`
/// respectively) plus `window.show()`/`window.set_focus()` to reveal it,
/// the overlay only ever appeared while Jellysync's own main window was
/// the frontmost app -- switching to Terminal or any other app and
/// pressing the hotkey did nothing visible. Dropping to raw AppKit here to
/// set the *exact* combination real global-overlay utilities (Spotlight-
/// alike tools) use: a window level well above `NSFloatingWindowLevel`,
/// `FullScreenAuxiliary` so it can show over a full-screened app's own
/// Space (not just join regular Spaces), `Stationary` so it doesn't
/// participate in Space-switch animations, and `orderFrontRegardless()` +
/// `NSApplication.activate()` instead of Tauri's higher-level show/focus
/// wrappers, whose exact native behavior for this cross-app case wasn't
/// reliable.
/// Reclassifies the overlay's live `NSWindow` as a genuine `NSPanel`, once,
/// right after it's built -- the real fix for a bug that survived several
/// attempts at just setting collection-behavior/level flags on a plain
/// `NSWindow`: those flags alone were never reliable once *this app's own*
/// regular window (the main dashboard) was the active one, because the
/// "float above everything, never activate the owning app" behavior lives
/// in `NSPanel`'s own overridden methods (`canBecomeKeyWindow`, etc.), not
/// something a base `NSWindow` consults just because a style-mask bit is
/// flipped. Tauri/tao have no native way to construct an `NSPanel`
/// directly, so this is the standard, documented-safe alternative: swap
/// the *class* of the already-created window object at the Objective-C
/// runtime level. This is sound specifically because `NSPanel` is a direct
/// subclass of `NSWindow` that adds zero instance variables (confirmed via
/// objc2's own `AnyObject::set_class` safety contract, which requires
/// exactly that) -- every one of Tauri's existing assumptions about the
/// object's memory layout stay valid; only its *behavior* changes, via
/// NSPanel's already-compiled method overrides now applying through normal
/// Objective-C dispatch.
#[cfg(target_os = "macos")]
fn convert_to_nonactivating_panel(window: &tauri::WebviewWindow) {
    let Ok(ns_window_ptr) = window.ns_window() else {
        println!("[overlay] couldn't get the raw NSWindow handle -- staying a plain NSWindow (cross-Space overlay will be unreliable)");
        return;
    };
    // SAFETY: `ns_window_ptr` is the live `NSWindow*` this Tauri window was
    // just built with; reinterpreting it as `&AnyObject` for the class
    // swap, then as `&NSPanel` afterward, is valid for the reasons in this
    // function's doc comment.
    let ns_window_obj: &AnyObject = unsafe { &*ns_window_ptr.cast::<AnyObject>() };
    unsafe { AnyObject::set_class(ns_window_obj, NSPanel::class()) };
    let panel: &NSPanel = unsafe { &*ns_window_ptr.cast::<NSPanel>() };
    panel.setStyleMask(panel.styleMask() | NSWindowStyleMask::NonactivatingPanel);
    // A floating, non-activating panel: can show above other apps without
    // ever bringing Jellysync to the front, only becomes key when
    // something (the Escape-key listener) actually needs it to, and
    // doesn't vanish when the app is deactivated -- exactly the profile of
    // launcher-style global overlays.
    panel.setFloatingPanel(true);
    panel.setBecomesKeyOnlyIfNeeded(true);
    panel.setHidesOnDeactivate(false);
    panel.setWorksWhenModal(true);
    panel.setCollectionBehavior(PANEL_BEHAVIOR);
    panel.setLevel(NSPopUpMenuWindowLevel);
    // Real bug found live: even with the window's own background genuinely
    // transparent, macOS still draws a *native drop shadow* for any window
    // with `hasShadow == true` (the default) -- and that native shadow is
    // a plain rectangle matching the window's full frame, not the actual
    // rounded shape of the content inside it. That's what was showing up
    // as a sharp-cornered rectangle around the rounded card: two shadows
    // stacked, my own CSS `box-shadow` (correctly rounded) plus AppKit's
    // own (not). Disabling the native one and relying entirely on the CSS
    // shadow is the fix -- it already follows the real shape.
    panel.setHasShadow(false);
    // Re-asserts transparency explicitly -- tao/wry set this on the
    // *original* `NSWindow` at build time (`.transparent(true)`), and
    // `object_setClass` only changes which class's methods apply to the
    // object going forward, not any already-stored instance state, so in
    // principle this shouldn't be necessary. But it's a cheap, defensive
    // reassertion given the real bug found live (a visible opaque
    // rectangle behind the rounded panel) that this class swap is the most
    // likely place to have disturbed, directly or not.
    panel.setOpaque(false);
    panel.setBackgroundColor(Some(&objc2_app_kit::NSColor::clearColor()));
    // Real bug found live, one layer deeper than the window itself: with
    // only `setOpaque`/`setBackgroundColor` on the *window*, a sharp black
    // rectangle still showed at the window's full bounds behind the
    // rounded card. `NSWindow.backgroundColor` only fills area the content
    // view doesn't cover -- since the content view covers the *entire*
    // window, that setting alone was never actually visible. The real
    // paint surface is the content view's own `CALayer` (views are
    // layer-backed by default on modern macOS), and an opaque layer there
    // is what was actually rendering solid black. Making that layer
    // transparent too is what finally makes the *whole* window genuinely
    // see-through, not just its unused background fallback.
    if let Some(content_view) = panel.contentView() {
        content_view.setWantsLayer(true);
        if let Some(layer) = content_view.layer() {
            layer.setBackgroundColor(Some(&CGColor::new_generic_gray(0.0, 0.0)));
            layer.setOpaque(false);
        }
    }
    println!("[overlay] converted \"{}\" window to a non-activating NSPanel", window.label());
}

/// The same job on Windows: a panel a click cannot activate, so it never
/// takes the keyboard from the app in front (`allow_typing` undoes this
/// for the panels with a text box). The builder already made it
/// always-on-top and kept it off the taskbar. Windows draws its own
/// square shadow round a borderless window; the page draws the real,
/// rounded one, so Windows' is switched off.
#[cfg(windows)]
fn convert_to_nonactivating_panel(window: &tauri::WebviewWindow) {
    if let Err(e) = window.set_focusable(false) {
        println!("[overlay] \"{}\" could not be made a no-focus panel: {e}", window.label());
    }
    let _ = window.set_shadow(false);
}

/// Shows a panel over whatever is in front. One with a text box comes up
/// with the keyboard, as its Mac panel becomes key; every other one is
/// shown without becoming the active window.
#[cfg(windows)]
pub(crate) fn present_overlay_globally(window: &tauri::WebviewWindow) {
    if win_panel::takes_keys(window.label()) {
        let _ = window.show();
        let _ = window.set_focus();
        win_panel::raise(window);
    } else {
        win_panel::show_quietly(window);
    }
    // WHICH window came up, as on the Mac: the notch listens for it.
    let _ = window.app_handle().emit(
        "overlay-visible",
        serde_json::json!({ "window": window.label(), "visible": true }),
    );
}

/// Reveals the overlay without activating Jellysync or switching Spaces --
/// safe now that the window is a real `NSPanel` (see
/// `convert_to_nonactivating_panel`): `orderFrontRegardless()` is Apple's
/// documented non-activating reveal, and `makeKeyWindow()` (not
/// `makeKeyAndOrderFront:`, which activates the app) lets it still receive
/// keyboard input for the Escape-to-dismiss handler -- a non-activating
/// panel is specifically designed to be able to become key without
/// bringing its owning app to the front, the same trick color/font pickers
/// use to accept typed input while your actual app stays in the
/// background.
#[cfg(target_os = "macos")]
pub(crate) fn present_overlay_globally(window: &tauri::WebviewWindow) {
    let Ok(ns_window_ptr) = window.ns_window() else {
        println!("[overlay] couldn't get the raw NSWindow handle -- falling back to window.show()/set_focus()");
        let _ = window.show();
        let _ = window.set_focus();
        return;
    };
    if MainThreadMarker::new().is_none() {
        // Reminders and the briefing arrive from background threads. The
        // old fallback here showed the window the plain Tauri way and
        // returned early -- which focused the whole app, and never told
        // the notch page the panel was up, so the reminder card hung
        // under a bare notch with no stem. Hop to the main thread and
        // present properly instead.
        let app = window.app_handle().clone();
        let inner = app.clone();
        let label = window.label().to_string();
        let _ = app.run_on_main_thread(move || {
            if let Some(w) = inner.get_webview_window(&label) {
                present_overlay_globally(&w);
            }
        });
        return;
    }
    // SAFETY: `ns_window_ptr` is the live `NSPanel*` backing this Tauri
    // window (converted from `NSWindow` at startup), valid for as long as
    // the window itself is.
    let panel: &NSPanel = unsafe { &*ns_window_ptr.cast::<NSPanel>() };
    // Real bug found live: setting `opaque`/`backgroundColor` once at
    // startup (in `convert_to_nonactivating_panel`) wasn't enough -- a
    // visible opaque rectangle (the native window's own bounds) kept
    // reappearing behind the rounded card. Something between that one-time
    // setup and the panel actually being shown resets it back to opaque;
    // re-asserting immediately before every single reveal, rather than
    // trusting it to stick, is what actually holds.
    panel.setOpaque(false);
    panel.setBackgroundColor(Some(&objc2_app_kit::NSColor::clearColor()));
    // The same lesson for the Space behaviour (tray.log, 2026-10-12): a
    // production copy that had run since the night before came up with
    // `space=false` on every show over a full-screen app -- the panel had
    // slipped back to one Space, so it showed only on the desktop -- while
    // a fresh staging launch was fine. Set once at startup, lost somewhere
    // along the day; re-asserted here, before every reveal, it holds.
    // A panel still up on ANOTHER Space stays there when ordered front:
    // macOS applies "can join all Spaces" only as a window comes on screen
    // (tray.log, 2026-10-17: with the app's window closed, every menu-bar
    // click over a full-screen app came up visible=true, space=false, and
    // the popover only showed once the whole app was opened). Taken off
    // screen first, it comes back on the Space the reader is looking at.
    if panel.isVisible() && !panel.isOnActiveSpace() {
        panel.orderOut(None);
    }
    // Setting the same behaviour again is not enough (tray.log, 2026-11-15:
    // with apps in full screen the inbox stayed on two other Spaces for an
    // hour, behaviour still 337). macOS can drop "every Space" from the
    // window while AppKit still holds the old value, and AppKit only tells
    // macOS when the value changes. Clearing it first makes the next set a
    // real change; checked in a test panel that it brings back all Spaces.
    panel.setCollectionBehavior(NSWindowCollectionBehavior::empty());
    panel.setCollectionBehavior(PANEL_BEHAVIOR);
    panel.setLevel(NSPopUpMenuWindowLevel);
    panel.orderFrontRegardless();
    panel.makeKeyWindow();
    // WHICH window came up, not merely that one did.
    //
    // This used to emit a bare `true`, and the notch listens to it to know
    // the voice panel is showing and stand down. Every panel presented
    // this way -- the sticky note, the helper card, a reminder -- told the
    // notch the voice panel was up, so the notch island vanished while a
    // conversation was still running perfectly well behind it (reported
    // 2026-09-24: "the notch UI disappears though ask jelly works ... also
    // happened when jelly showed a sticky note").
    let _ = window.app_handle().emit(
        "overlay-visible",
        serde_json::json!({ "window": window.label(), "visible": true }),
    );
}

/// Drops the panel out of the notch island -- called by the overlay page
/// the moment it has something worth reading (an answer, a task list, an
/// error). Until then a conversation is just the island's waveform.
///
/// Only while a conversation is open. The request is queued onto the main
/// thread, and the hide that ends a conversation is not, so a request
/// made just before the end could land after it and raise a panel with
/// nothing behind it -- stuck on "Checking voice availability…"
/// (reported 2026-09-29). Everything else that shows this panel (a
/// briefing, a reminder) presents it itself.
#[tauri::command]
fn present_overlay(app: tauri::AppHandle) {
    let a = app.clone();
    let _ = app.run_on_main_thread(move || {
        if !conversation_open() {
            println!("[overlay] present refused: no conversation is open");
            return;
        }
        if let Some(window) = a.get_webview_window("overlay") {
            if window.is_visible().unwrap_or(false) {
                return;
            }
            present_overlay_globally(&window);
        }
    });
}

/// The overlay's one activation hotkey (see the workstream plan's
/// "Activation: global hotkey only" product decision -- no always-on
/// wake-word listening).
///
/// `⌥A` -- Option and A, for Ask.
///
/// It started as `⌥Space`, mirroring Spotlight's `⌘Space` in shape. Right
/// idea, wrong chord: ChatGPT's desktop app claims `⌥Space` by
/// default and so does Raycast, so one press opened both (reported
/// 2026-09-26). `⌃⌥Space` was free but needed three fingers, which is a
/// lot for the thing you are meant to reach for without thinking.
///
/// One modifier and one letter, the same shape as the helper's `⌥J`, and
/// A is where the left hand already rests. `⌥A` types "å" in a text
/// field; a registered global shortcut takes precedence, and nobody
/// reaches for that character by accident often enough to matter.
const OVERLAY_HOTKEY: &str = "alt+a";

/// The chord actually in force, which the reader can change.
///
/// No fixed chord is safe for everybody. `⌥Space` was taken by ChatGPT
/// and Raycast; `⌘Space` is Spotlight, and telling someone to move a
/// system feature so an app can have its key is the app's problem
/// arriving in the user's settings; `⌃Space` is free only if you have one
/// input source, which anyone typing in two languages does not. The
/// answer is not a better guess -- it is letting them choose, the way
/// every other launcher on this platform does.
///
/// `OVERLAY_HOTKEY` above is the default and the fallback: what a fresh
/// install registers, and what it falls back to if a stored chord can no
/// longer be registered.
static CURRENT_OVERLAY_HOTKEY: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

/// The chord in force right now, or empty for "no key shortcut".
///
/// Empty is a real choice, not a missing value: somebody using the ⌘⌥ tap
/// wants that and nothing else, and a list where one row is always lit and
/// cannot be turned off is a list that does not let them say so (reported
/// 2026-09-26).
pub(crate) fn overlay_hotkey() -> String {
    CURRENT_OVERLAY_HOTKEY
        .lock()
        .unwrap()
        .clone()
        .unwrap_or_else(|| OVERLAY_HOTKEY.to_string())
}

/// Swaps the overlay chord, and says whether the new one could be taken.
///
/// A chord already held by another app fails to register, and that is the
/// single most useful thing this can tell a reader: "⌥Space is in use by
/// something else" the moment they pick it, rather than after they press
/// it and two windows open. On failure the previous chord is put back, so
/// a rejected choice never leaves the app with no way in at all.
pub(crate) fn set_overlay_hotkey(app: &tauri::AppHandle, chord: &str) -> Result<(), String> {
    use tauri_plugin_global_shortcut::GlobalShortcutExt;
    let chord = chord.trim().to_lowercase();
    if !chord.is_empty() {
        chord
            .parse::<tauri_plugin_global_shortcut::Shortcut>()
            .map_err(|_| format!("{chord:?} is not a shortcut this app can read"))?;
    }
    let previous = overlay_hotkey();
    if chord == previous {
        return Ok(());
    }
    let gs = app.global_shortcut();
    if !previous.is_empty() {
        let _ = gs.unregister(previous.as_str());
    }
    // Empty means no key shortcut at all -- the reader is using the tap,
    // or the button in the sidebar. Nothing to register.
    if chord.is_empty() {
        *CURRENT_OVERLAY_HOTKEY.lock().unwrap() = Some(String::new());
        println!("[hotkey] no key shortcut; the overlay opens by tap or from the sidebar");
        return Ok(());
    }
    if let Err(e) = gs.register(chord.as_str()) {
        // Put the old one back rather than leaving no way in.
        if !previous.is_empty() {
            let _ = gs.register(previous.as_str());
        }
        return Err(format!("that combination is already in use by another app ({e})"));
    }
    *CURRENT_OVERLAY_HOTKEY.lock().unwrap() = Some(chord.clone());
    println!("[hotkey] overlay chord is now {chord}");
    Ok(())
}
/// ⌥Space: quick ask, a small text window over any app (the chat-first
/// redesign, 2026-10-06). The app holds the key all the time; during an
/// assisted call the same press is the meeting assist's "help now"
/// (`meeting_assist::HELP_NOW_HOTKEY`), exactly as before.
static QUICK_ASK_HELD: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
pub(crate) fn quick_ask_holds_key() -> bool {
    QUICK_ASK_HELD.load(std::sync::atomic::Ordering::SeqCst)
}
const QUICK_ASK_WIDTH: f64 = 680.0;
const QUICK_ASK_HEIGHT: f64 = 480.0;

/// Shows or hides the quick ask window, centred near the top of the
/// screen the pointer is on, as a launcher is.
pub(crate) fn toggle_quick_ask(app: &tauri::AppHandle) {
    let Some(window) = app.get_webview_window("quickask") else {
        println!("[quickask] no window -- did setup() fail to build it?");
        return;
    };
    if window.is_visible().unwrap_or(false) {
        let _ = window.hide();
        return;
    }
    if let Ok(Some(monitor)) = window.current_monitor() {
        let scale = monitor.scale_factor();
        let size = monitor.size().to_logical::<f64>(scale);
        let origin = monitor.position().to_logical::<f64>(scale);
        let x = origin.x + (size.width - QUICK_ASK_WIDTH) / 2.0;
        let y = origin.y + size.height * 0.16;
        let _ = window.set_position(tauri::LogicalPosition::new(x, y));
    }
    present_overlay_globally(&window);
    let _ = app.emit("quick-ask-opened", ());
}

/// What that chord is called on screen. Written once so a future change
/// is one edit and not a hunt through eleven files.
#[cfg(not(windows))]
pub(crate) const OVERLAY_HOTKEY_LABEL: &str = "\u{2325}A";
/// A Windows keyboard has no Option key; the same chord is Alt and A.
#[cfg(windows)]
pub(crate) const OVERLAY_HOTKEY_LABEL: &str = "Alt+A";
/// ⌥J: the meeting helper's one key. Every card gone, and back again.
const HELPER_HOTKEY: &str = "alt+j";

/// Fixed width, hanging from the notch (see `notch.rs`) -- only the
/// *height* ever changes (see `resize_overlay`), so the panel grows and
/// shrinks downward from a stable top edge instead of jumping around.
const OVERLAY_WIDTH: f64 = notch::PANEL_WIDTH;
/// Just tall enough for one compact row (orb + a single line of status
/// text) -- real bug found live: a fixed 420px-tall window left a big
/// empty gap below the actual content, since a *scrolling transcript*
/// design doesn't fill that space when there's not much to show yet.
/// The overlay was redesigned around showing only the current exchange
/// (see `Overlay.tsx`'s module doc comment), so most real content now
/// fits in something close to this floor; `resize_overlay` still grows it
/// for a longer question/answer.
const OVERLAY_MIN_HEIGHT: f64 = 70.0;
/// Caps how tall the window will ever grow -- `.voice-row`'s own
/// `max-height` (see app.css) scrolls internally past this point rather
/// than the window growing without bound for an unusually long answer.
/// 700 since the brief gained its Overnight block (2026-10-30):
/// at 560 the numbers, the night and the points did not fit without
/// scrolling a brief that is read aloud.
const OVERLAY_MAX_HEIGHT: f64 = 700.0;

/// Shows/hides the voice overlay window and tells its frontend which way
/// it just went (`overlay-toggled` -- the frontend reacts by calling
/// `start_voice_listening`/`stop_voice_listening` itself, since starting a
/// session needs `PrivacyGuard` state it doesn't have out here). Native
/// window show/hide stays on the Rust side; the actual listening
/// start/stop is a deliberate choice by the frontend, not assumed here.
pub(crate) fn toggle_overlay(app: &tauri::AppHandle) {
    let Some(window) = app.get_webview_window("overlay") else {
        println!("[overlay] hotkey fired but no \"overlay\" window exists -- did setup() fail to build it?");
        return;
    };
    let open = conversation_open() || window.is_visible().unwrap_or(false);
    println!("[overlay] hotkey fired, was open={open}");
    if open && crate::agent::is_hold_to_talk() {
        // A conversation left open by Look and explain (hold ⌥A) only
        // hears the key: Ask Jelly turns it hands-free instead of closing
        // it (⌘⌥ stopped working after a look).
        crate::agent::hands_free();
    } else if open {
        hide_overlay_inner(app, &window);
    } else if !crate::user_features::voice_on(&app.state::<Storage>()) {
        // Voice is a switch in Settings › Features, off for new people; the Talk
        // buttons say so instead of opening.
        crate::notify::island(app, "task", "Voice is off", "Turn on Voice in Settings, Ask Jelly, to talk with Jelly.");
    } else if !crate::signin::voice_included() {
        // Talking with Jelly comes with Plus and Pro (2026-10-17): every
        // way in (Talk, ⌥A, the notch) lands here, so it is said once.
        signin::tell_not_included(app, "voice", true);
    } else {
        open_conversation(app, &window);
    }
}

/// Whether a conversation is open -- the thing the hotkey toggles, the
/// wake supervisor defers to, and the notch island reflects. Deliberately
/// NOT the overlay window's visibility: with the notch surface on, a
/// conversation lives in the compact island and the panel window only
/// appears once there is an answer to read (see `open_conversation`).
static CONVERSATION_OPEN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub(crate) fn conversation_open() -> bool {
    CONVERSATION_OPEN.load(std::sync::atomic::Ordering::SeqCst) || crate::agent::is_active()
}

/// Starts a conversation in the notch: it grows
/// a compact island with the live waveform and nothing opens wide. The
/// panel window is presented later, by the overlay page itself
/// (`present_overlay`), the moment it has something to read -- an answer,
/// a task list, an error. Without the notch surface (mode "off"), the
/// panel opens straight away as it always did.
///
/// Signed in, the conversation is the voice agent: it owns the microphone
/// and the voice, and `overlay-toggled` is deliberately NOT emitted --
/// that event is what arms the on-device pipeline's microphone, and two
/// engines must not fight for it. The agent's own `live-conversation`
/// event tells the overlay and the notch instead. Signed out, the
/// on-device pipeline runs exactly as before.
fn open_conversation(app: &tauri::AppHandle, window: &tauri::WebviewWindow) {
    // Their own conversation always wins over a scripted self-test.
    crate::agent::end_selftest();
    CONVERSATION_OPEN.store(true, std::sync::atomic::Ordering::SeqCst);
    if !notch::surface_active() {
        present_overlay_globally(window);
    }
    crate::voice_out::chime();
    crate::voice_out::set_conversation_active(true);
    if crate::agent::available() {
        match crate::agent::start_session(app.clone(), None) {
            Ok(()) => return,
            Err(e) => println!("[overlay] voice agent failed to start ({}) -- on-device conversation instead", e.0),
        }
    }
    let _ = app.emit("overlay-toggled", true);
}

fn hide_overlay_inner(app: &tauri::AppHandle, window: &tauri::WebviewWindow) {
    CONVERSATION_OPEN.store(false, std::sync::atomic::Ordering::SeqCst);
    TAPPED_OPEN.store(false, std::sync::atomic::Ordering::SeqCst);
    // Dismissing the overlay (hotkey tap, Escape, click-away) must also END
    // a live conversation -- otherwise the window hides but the mic + socket
    // keep running behind the scenes ("didn't close properly"). stop_session
    // tears it down; its live-ended then re-hides harmlessly.
    if crate::agent::is_active() {
        crate::agent::stop_session();
    }
    crate::voice_out::set_conversation_active(false);
    let _ = window.hide();
    let _ = app.emit(
        "overlay-visible",
        serde_json::json!({ "window": window.label(), "visible": false }),
    );
    let _ = app.emit("overlay-toggled", false);
}

/// Push-to-talk state: when the hotkey went down, and whether the overlay was
/// already visible then. A quick TAP keeps the overlay toggle; a HOLD
/// (>=350ms) opens + arms the mic on press and force-finalizes the turn on
/// release -- talk while held, release to send, no wake word needed.
fn ptt_press() -> &'static std::sync::Mutex<Option<(std::time::Instant, bool)>> {
    static P: std::sync::OnceLock<std::sync::Mutex<Option<(std::time::Instant, bool)>>> =
        std::sync::OnceLock::new();
    P.get_or_init(|| std::sync::Mutex::new(None))
}

/// Held ⌘⌥ (modifier_chord.rs): the same as holding ⌥A. Started
/// only after a clean hold, so it is always a hold when it ends.
pub(crate) fn hold_to_ask_start(app: &tauri::AppHandle) {
    // A new question: any close still waiting for the last one is off.
    ASK_CLOSE_SEQ.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    if !conversation_open() {
        // Opened by this hold, so it closes after the answer.
        TAPPED_OPEN.store(false, std::sync::atomic::Ordering::SeqCst);
    }
    ptt_pressed(app);
}

/// Which held question a pending close belongs to.
static ASK_CLOSE_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

pub(crate) fn hold_to_ask_end(app: &tauri::AppHandle) {
    ptt_released_as(app, Some(true));
    // Opened by a tap, it stays on until the next tap:
    // a question held inside it is answered and it listens hands-free again.
    if TAPPED_OPEN.load(std::sync::atomic::Ordering::SeqCst) && conversation_open() {
        crate::agent::hands_free();
        return;
    }
    // Ask Jelly is on only for the question it was held for:
    // once the answer is over, an explanation included, or nothing was
    // said, it closes by itself.
    close_when_answered(app);
}

/// Ask Jelly was opened by a tap and is still open: only a tap closes it.
static TAPPED_OPEN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// A tapped ⌘⌥ starts Ask Jelly hands-free and the next tap stops it. In
/// between it answers as many questions as
/// they ask, with no close after an answer; only the conversation's own
/// limits end a forgotten one (agent.rs `IDLE_END`, `USER_QUIET_END`,
/// `MAX_SESSION`).
pub(crate) fn tap_to_ask(app: &tauri::AppHandle) {
    use std::sync::atomic::Ordering;
    let Some(window) = app.get_webview_window("overlay") else { return };
    // Any close still pending for a held question is off.
    ASK_CLOSE_SEQ.fetch_add(1, Ordering::SeqCst);
    // A tap during a self-test is them wanting Jelly, not closing the test.
    if crate::agent::end_selftest() {
        println!("[ptt] tapped during a self-test: the test ends, theirs begins");
    }
    if conversation_open() || window.is_visible().unwrap_or(false) {
        crate::modifier_chord::log(&format!("[ptt] tapped while open (conversation {}, window showing {}): Ask Jelly closes", conversation_open(), window.is_visible().unwrap_or(false)));
        hide_overlay_inner(app, &window);
        return;
    }
    if !crate::signin::voice_included() {
        signin::tell_not_included(app, "voice", true);
        return;
    }
    crate::modifier_chord::log("[ptt] tapped: Ask Jelly opens, listening until the next tap");
    open_conversation(app, &window);
    TAPPED_OPEN.store(true, Ordering::SeqCst);
}

/// The longest Ask Jelly waits on work Jelly said it is doing (a piece
/// being written) before closing as usual.
const OWED_WORK_WAIT: std::time::Duration = std::time::Duration::from_secs(180);
/// After that work is done, how long its "it is ready" has to start.
const OWED_WORK_GRACE: std::time::Duration = std::time::Duration::from_secs(8);

/// Closes Ask Jelly once its held question is answered, and once any work
/// Jelly owes for it is done and said (live 2026-11-04: it closed two
/// seconds after "I'm writing it", so "is written" was never heard).
fn close_when_answered(app: &tauri::AppHandle) {
    use std::sync::atomic::Ordering;
    let my = ASK_CLOSE_SEQ.fetch_add(1, Ordering::SeqCst) + 1;
    let app = app.clone();
    std::thread::spawn(move || {
        let mut active = std::time::Instant::now();
        // The last words and the start of the reply are still arriving.
        std::thread::sleep(std::time::Duration::from_millis(2_000));
        let mut quiet: Option<std::time::Instant> = None;
        // Jelly asked them something: waiting for their answer since then.
        let mut listening: Option<std::time::Instant> = None;
        // Work Jelly owes: when it was first and last seen running.
        let mut owed: Option<(std::time::Instant, std::time::Instant)> = None;
        let mut over_said = false;
        // The features tour keeps it open until the tour is closed; a back
        // and forth keeps it open while it goes on.
        while active.elapsed() < std::time::Duration::from_secs(180) || crate::commands::tour_open() {
            if ASK_CLOSE_SEQ.load(Ordering::SeqCst) != my || !conversation_open() {
                return;
            }
            let running = crate::agent::work_in_flight();
            if running {
                let now = std::time::Instant::now();
                if owed.is_none() {
                    println!("[ptt] Jelly is still working on it: Ask Jelly stays open until it is done");
                }
                owed = Some((owed.map_or(now, |(since, _)| since), now));
            } else if owed.is_some() && crate::agent::answering() {
                // Its "it is ready" has started: the usual rule from here.
                owed = None;
            }
            // Running, or just done with its news still to be said; never
            // longer than `OWED_WORK_WAIT`.
            let waiting_on_work = owed.is_some_and(|(since, seen)| since.elapsed() < OWED_WORK_WAIT && (running || seen.elapsed() < OWED_WORK_GRACE));
            if owed.is_some_and(|(since, _)| since.elapsed() >= OWED_WORK_WAIT) && !over_said {
                over_said = true;
                println!("[ptt] Jelly's work took over {} min: Ask Jelly closes as usual", OWED_WORK_WAIT.as_secs() / 60);
            }
            if crate::agent::answering() || crate::look::explaining() || crate::commands::tour_open() || waiting_on_work {
                quiet = None;
                active = std::time::Instant::now();
            } else if let Some(since) = listening {
                if crate::agent::last_user_at().is_some_and(|u| u > since) {
                    // They answered, and that answer has been answered.
                    listening = None;
                    quiet = None;
                } else if since.elapsed() >= std::time::Duration::from_secs(ASK_REPLY_WAIT_SECS) {
                    println!("[ptt] no answer to Jelly's question: Ask Jelly closes");
                    break;
                }
            } else if quiet.get_or_insert_with(std::time::Instant::now).elapsed() >= std::time::Duration::from_millis(1_800) {
                // A question back keeps Ask Jelly on and listening, key or
                // not.
                if crate::agent::asked_back() {
                    crate::agent::hands_free();
                    println!("[ptt] Jelly asked a question: listening for the answer");
                    listening = Some(std::time::Instant::now());
                    quiet = None;
                } else {
                    break;
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(200));
        }
        if ASK_CLOSE_SEQ.load(Ordering::SeqCst) != my {
            return;
        }
        println!("[ptt] question answered: Ask Jelly closes");
        close_overlay_if(&app, my);
    });
}

/// Puts Ask Jelly away, unless a newer question has started since.
fn close_overlay_if(app: &tauri::AppHandle, my: u64) {
    use std::sync::atomic::Ordering;
    let app2 = app.clone();
    let _ = app.run_on_main_thread(move || {
        if ASK_CLOSE_SEQ.load(Ordering::SeqCst) == my {
            if let Some(window) = app2.get_webview_window("overlay") {
                hide_overlay_inner(&app2, &window);
            }
        }
    });
}

/// How long Ask Jelly listens for an answer to a question Jelly asked.
const ASK_REPLY_WAIT_SECS: u64 = 15;

fn ptt_pressed(app: &tauri::AppHandle) {
    let Some(window) = app.get_webview_window("overlay") else { return };
    // A held chord can emit repeated `Pressed` events on macOS (key repeat).
    // Only the FIRST press of a hold may record state -- a repeat that came
    // in AFTER we opened the overlay would otherwise overwrite the record
    // with `was_visible=true` and a fresh timestamp, so the release reads as
    // a "tap while open" and closes what the hold just opened. That was the
    // flash-open-then-close bug. Ignore repeats until the release clears it.
    {
        let mut slot = ptt_press().lock().unwrap();
        if slot.is_some() {
            println!("[ptt] repeat Pressed ignored (hold in progress)");
            return;
        }
        let open = conversation_open() || window.is_visible().unwrap_or(false);
        // Talking, and so Look and explain, come with Plus and Pro: the
        // same word as every other way in, and no layer that cannot answer.
        if !open && !crate::signin::voice_included() {
            signin::tell_not_included(app, "voice", true);
            return;
        }
        *slot = Some((std::time::Instant::now(), open));
        // Held past a tap: the look-and-explain layer comes up for circling;
        // the hold still talks to Jelly as before.
        crate::look::hold_started(app);
        crate::agent::talk_key(true, false);
        // Open + arm the mic at once so a hold starts hearing immediately. If
        // it was already open, leave it (a hold talks into the live overlay).
        println!("[ptt] pressed, was open={open}");
        if !open {
            open_conversation(app, &window);
        }
    }
}

fn ptt_released(app: &tauri::AppHandle) {
    ptt_released_as(app, None);
}

/// `held`: known to be a hold (⌘⌥ starts only after one), or None to
/// judge it by how long the key was down (⌥A).
fn ptt_released_as(app: &tauri::AppHandle, held: Option<bool>) {
    let Some((pressed_at, was_open)) = ptt_press().lock().unwrap().take() else { return };
    let held = held.unwrap_or_else(|| pressed_at.elapsed() >= std::time::Duration::from_millis(350));
    // A hold in a tapped, hands-free conversation is them talking over
    // Jelly; it stays hands-free.
    crate::agent::talk_key(false, held && !TAPPED_OPEN.load(std::sync::atomic::Ordering::SeqCst));
    crate::look::hold_ended(app);
    println!("[ptt] released, held={held} was_open={was_open}");
    if !held {
        // A tap always puts away an explanation drawn on the screen, with
        // Talk open or not.
        crate::look::clear(app);
    }
    if held {
        // Push-to-talk release: end the turn now (talk-while-held).
        app.state::<crate::speech::VoiceListener>().finalize();
    } else if was_open {
        // A quick tap while already open -> toggle closed, as alt+space
        // always did. A tap while closed already opened+armed above (the
        // existing tap-to-open), so nothing to do there.
        if let Some(window) = app.get_webview_window("overlay") {
            hide_overlay_inner(app, &window);
        }
    }
}


/// Jelly was addressed by name -- open the overlay and carry the question
/// through.
///
/// Not `toggle_overlay`: that closes an open overlay, and "hey jelly"
/// should never be the thing that dismisses Jelly. Shows, and emits
/// `overlay-toggled` because that is what arms the microphone for the
/// conversation -- the wake session has just stopped itself, so without
/// this the overlay would open deaf.
///
/// `question` is whatever followed the wake phrase. Empty when Jelly was
/// only addressed ("hey jelly"), in which case it listens; non-empty when
/// the whole thing arrived in one breath ("hey jelly what's on my plate"),
/// in which case asking again would be the assistant not having listened.
/// The name was heard mid-breath: show the panel as feedback while the
/// wake session keeps the microphone for the rest of the sentence.
/// Deliberately does NOT emit `overlay-toggled` -- that arms the
/// overlay's own microphone, which would take the device away from the
/// session still transcribing the question (`speech.rs`'s Wake branch).
/// Presents the overlay carrying an unprompted briefing -- the
/// intelligence arc's flagship moment: Jelly speaks first. Same
/// non-activating reveal as reminders; emits its own event so the
/// frontend renders it as a conversation turn and speaks it.
/// Gives a briefing the best way available: signed in, Jelly says it in
/// her own voice inside a live conversation, so the reader can answer
/// back; otherwise the overlay reads it with the system voice as before.
/// Reads the briefing out and puts it on screen. `true` when it was
/// actually delivered.
///
/// **It does not open the microphone.** This used to go through
/// `agent::say_first`, which starts a full two-way conversation and only
/// then injects the text -- so the microphone came on, unasked, several
/// seconds BEFORE Jelly said anything (reported 2026-09-24). A briefing is
/// something read TO the reader; listening is a separate act they should
/// begin themselves. `voice_out::speak_continuous` says so in its own doc
/// comment and is the primitive this should always have used.
///
/// A conversation already in progress is the one exception: talking over
/// it with a second voice is worse than putting the briefing inside it.
pub(crate) fn present_briefing(app: &tauri::AppHandle, briefing: &str) -> bool {
    if briefing.trim().is_empty() {
        return false;
    }
    if crate::agent::is_active() && crate::agent::inject_message(briefing) {
        return true;
    }
    // Jelly's own voice, or not yet.
    //
    // `agent::available()` is `session_token().is_some()`, and on waking a
    // machine the session can be a moment behind -- the token is restored
    // in the background while the wake observer is already running. The
    // old code asked once, got false, and read the whole briefing in the
    // on-device system voice, which is the one thing a reader notices
    // immediately (reported 2026-09-26: "today's voice was Apple's
    // inbuilt voice").
    //
    // So wait a little. And if it still is not there, decline to deliver
    // rather than deliver it wrong: `maybe_morning_briefing` only marks
    // the day spent when this returns true, so declining costs nothing but
    // a few minutes, and the next tick tries again in the right voice.
    if !wait_for_hosted_voice(WAIT_FOR_VOICE) {
        println!("[briefing] no hosted session yet -- not reading it in the system voice; will try again");
        return false;
    }
    show_briefing_overlay(app, briefing);
    crate::voice_out::speak_continuous(briefing);
    open_the_microphone_when_the_offer_lands(app.clone());
    // The closing's offer as buttons too, once it is worked
    // out: the brief is never held up for it.
    let (offer_app, text) = (app.clone(), briefing.to_string());
    std::thread::spawn(move || {
        let storage = offer_app.state::<Storage>();
        if let Some(offer) = crate::offers::for_brief(&storage, &text) {
            let _ = offer_app.emit("briefing-offer", &offer);
        }
    });
    true
}

/// Opens the microphone once the briefing has finished being read.
///
/// The briefing ends by offering to help ("Want me to help with any of
/// these?"), and an offer nobody can answer is just a sentence. But the
/// microphone must not be live before that: this used to go through
/// `agent::say_first`, which opened it seconds BEFORE Jelly said anything
/// (reported 2026-09-24), and being listened to while you are still being
/// told something is the wrong way round.
///
/// So it waits for the voice to stop, then starts the session. The reader
/// hears the question and can answer it; nothing was listening while they
/// were being read to.
fn open_the_microphone_when_the_offer_lands(app: tauri::AppHandle) {
    std::thread::spawn(move || {
        let started = std::time::Instant::now();
        // A briefing is a few sentences; this is a ceiling, not a wait.
        let deadline = started + std::time::Duration::from_secs(120);
        // The worker sets SPEAK_PENDING before the first fetch returns, so
        // a moment's grace avoids reading "not speaking" before it starts.
        std::thread::sleep(std::time::Duration::from_millis(600));
        while crate::agent::is_speaking() && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(200));
        }
        // Gone already -- dismissed, or another conversation took over.
        if let Some(w) = app.get_webview_window("overlay") {
            if !w.is_visible().unwrap_or(false) {
                return;
            }
        }
        // Timed, because "the microphone opened long after the briefing
        // ended" (2026-09-27) could not be told from the log.
        println!("[briefing] voice finished after {:.1}s -- opening the microphone", started.elapsed().as_secs_f64());
        if let Err(e) = crate::agent::start_session(app.clone(), None) {
            println!("[briefing] could not open the microphone after the offer: {e:?}");
            return;
        }
        // An offer nobody answers. The microphone stays open only as long
        // as a person takes to say yes or no; after that the briefing is
        // over and the panel goes away by itself.
        // A conversation that has started is left alone -- it ends by its
        // own rules.
        let answer_window = std::time::Duration::from_secs(BRIEFING_ANSWER_WINDOW_SECS);
        let opened = std::time::Instant::now();
        while opened.elapsed() < answer_window {
            std::thread::sleep(std::time::Duration::from_millis(250));
            if crate::agent::user_spoke_at_ms() > 0 {
                return;
            }
            if !crate::agent::is_active() {
                break;
            }
        }
        if crate::agent::user_spoke_at_ms() == 0 {
            println!("[briefing] nobody answered in {BRIEFING_ANSWER_WINDOW_SECS}s -- closing the briefing");
            crate::agent::stop_session();
            hide_overlay(app);
        }
    });
}

/// How long the briefing's offer waits for an answer before the panel
/// closes itself. Long enough to say "yes, the first one"; short enough
/// that a briefing read to an empty room does not sit there listening.
const BRIEFING_ANSWER_WINDOW_SECS: u64 = 20;

/// How long a briefing waits for the session to come back before giving up
/// on this attempt. Long enough to cover a wake, short enough that nobody
/// is left looking at a silent screen.
const WAIT_FOR_VOICE: std::time::Duration = std::time::Duration::from_secs(20);

/// Polls until Jelly's own voice is usable, or the deadline passes.
fn wait_for_hosted_voice(limit: std::time::Duration) -> bool {
    let deadline = std::time::Instant::now() + limit;
    loop {
        if crate::agent::available() {
            return true;
        }
        if std::time::Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(std::time::Duration::from_millis(500));
    }
}

/// Real frosted glass under a floating panel: the
/// macOS popover material behind the page, always in its light form, with
/// the page's warm off-white tint on top. CSS `backdrop-filter` cannot do
/// this in a transparent window -- there is nothing behind the web view
/// for it to blur -- so the blur has to be the window's own.
#[cfg(target_os = "macos")]
fn frost(window: &tauri::WebviewWindow, radius: f64) {
    use tauri::window::{Effect, EffectState, EffectsBuilder};
    // Light on THIS window only. Tauri's `set_theme` sets the appearance of
    // the whole application on macOS, which would force the main window out
    // of dark mode; the panel's own NSAppearance does not.
    if let (Ok(ptr), Some(_)) = (window.ns_window(), MainThreadMarker::new()) {
        // SAFETY: the live NSPanel behind this window, on the main thread
        // (setup runs there), as in `convert_to_nonactivating_panel`.
        let panel: &NSPanel = unsafe { &*ptr.cast::<NSPanel>() };
        let aqua = unsafe { objc2_app_kit::NSAppearance::appearanceNamed(objc2_app_kit::NSAppearanceNameAqua) };
        if let Some(aqua) = aqua {
            use objc2_app_kit::NSAppearanceCustomization;
            panel.setAppearance(Some(&aqua));
        }
    }
    let effects = EffectsBuilder::new().effect(Effect::Popover).state(EffectState::Active).radius(radius).build();
    if let Err(e) = window.set_effects(effects) {
        println!("[frost] {}: no window material ({e}); the page's own tint still draws", window.label());
    }
}

/// No window material on Windows: its blur fills the window's whole
/// rectangle and cannot follow the rounded card drawn inside a clear
/// window, so it would put a square slab behind every panel. The page's
/// own tint draws instead, as it does on a Mac that refuses the material.
#[cfg(windows)]
fn frost(_window: &tauri::WebviewWindow, _radius: f64) {}

/// The logical screen size of the window's primary monitor.
pub(crate) fn screen_size(window: &tauri::WebviewWindow) -> Option<(f64, f64)> {
    let monitor = window.primary_monitor().ok()??;
    let scale = monitor.scale_factor();
    Some((monitor.size().width as f64 / scale, monitor.size().height as f64 / scale))
}

/// The reader grabbed a floating panel's grip: AppKit moves the window
/// for as long as the mouse is down. The page reports where it ended up
/// (`remember_window_spot`) once the moves stop.
#[tauri::command]
fn start_window_drag(window: tauri::WebviewWindow) {
    if window_spots::MOVABLE.contains(&window.label()) {
        let _ = window.start_dragging();
    }
}

/// Saves where the reader left a panel. The helper card keeps its bottom
/// edge (it grows upward); the others their top-left.
// Async: it writes the database, and on the main thread a held lock froze
// every window.
#[tauri::command(async)]
fn remember_window_spot(app: tauri::AppHandle, window: tauri::WebviewWindow, storage: tauri::State<Storage>) {
    let label = window.label().to_string();
    if !window_spots::MOVABLE.contains(&label.as_str()) {
        return;
    }
    let scale = window.scale_factor().unwrap_or(1.0);
    let (Ok(pos), Ok(size)) = (window.outer_position(), window.outer_size()) else { return };
    let (pos, size) = (pos.to_logical::<f64>(scale), size.to_logical::<f64>(scale));
    let spot = if label == "card" { (pos.x, pos.y + size.height) } else { (pos.x, pos.y) };
    window_spots::set(&storage, &label, spot);
    println!("[spot] {label} left at {:.0},{:.0}", spot.0, spot.1);
    if label == "overlay" {
        let _ = app.emit("overlay-moved", true);
    }
}

/// Double-click on a grip: the panel goes back to its default spot.
// Async for the database write; the
// placing goes back to the main thread, where window calls belong.
#[tauri::command(async)]
fn reset_window_spot(app: tauri::AppHandle, window: tauri::WebviewWindow, storage: tauri::State<Storage>) {
    let label = window.label().to_string();
    window_spots::clear(&storage, &label);
    let a = app.clone();
    let _ = app.run_on_main_thread(move || match label.as_str() {
        "sticky" => position_sticky(&window),
        "card" => {
            let h = window.outer_size().ok().map(|s| s.to_logical::<f64>(window.scale_factor().unwrap_or(1.0)).height).unwrap_or(CARD_HEIGHT);
            place_card(&window, h);
        }
        "overlay" => {
            notch::place_overlay(&window);
            let _ = a.emit("overlay-moved", false);
        }
        _ => {}
    });
}

/// Whether a panel opens at a spot the reader chose.
#[tauri::command]
fn window_moved(label: String) -> bool {
    window_spots::get(&label).is_some()
}

/// A help card, as a sticky note: a small always-on-top panel at the
/// right edge of the screen, the way a plan of action is pinned next to
/// the work rather than buried in a window behind it. Asked for out loud
/// ("help me draft a reply to Arun"), so the reader is not looking at
/// the Tasks view when it arrives.
pub(crate) fn show_sticky(app: &tauri::AppHandle, help: &crate::task_help::TaskHelp) {
    let Some(window) = app.get_webview_window("sticky") else {
        println!("[sticky] no \"sticky\" window exists -- did setup() fail to build it?");
        return;
    };
    let payload = serde_json::to_value(help).unwrap_or_default();
    println!(
        "[sticky] shown: {:?} ({} {} as {}, {} known)",
        help.headline.trim(),
        help.drafts.len(),
        help.drafts_label,
        help.list_kind,
        help.knows.len()
    );
    let a = app.clone();
    let _ = app.run_on_main_thread(move || {
        if let Some(w) = a.get_webview_window("sticky") {
            position_sticky(&w);
            present_overlay_globally(&w);
        }
        let _ = a.emit("sticky-help", payload);
    });
    let _ = window; // presented on the main thread above
}

const STICKY_WIDTH: f64 = 340.0;
/// Taller than it was: with scrolling finally working (see
/// `scratchpad.css`'s `min-height: 0` note) a plan of action no longer
/// gets cut off, but 460 still meant scrolling to read three short items.
const STICKY_HEIGHT: f64 = 540.0;

/// Top-right, under the menu bar, clear of the notch surface.
/// Or wherever the reader last dragged it.
fn position_sticky(window: &tauri::WebviewWindow) {
    let Some((screen_w, screen_h)) = screen_size(window) else { return };
    let _ = window.set_size(tauri::LogicalSize::new(STICKY_WIDTH, STICKY_HEIGHT));
    let spot = window_spots::get("sticky")
        .map(|s| window_spots::clamp(s, (STICKY_WIDTH, STICKY_HEIGHT), (screen_w, screen_h)))
        .unwrap_or((screen_w - STICKY_WIDTH - 16.0, 48.0));
    let _ = window.set_position(tauri::LogicalPosition::new(spot.0, spot.1));
}

/// The plan or note sizes its window to what it holds, top edge fixed,
/// so a three-line note is not a tall empty sheet.
#[tauri::command]
fn resize_sticky(window: tauri::WebviewWindow, height: f64) {
    if window.label() != "sticky" {
        return;
    }
    let Some((_, screen_h)) = screen_size(&window) else { return };
    let h = height.clamp(140.0, (screen_h - 120.0).min(640.0));
    let _ = window.set_size(tauri::LogicalSize::new(STICKY_WIDTH, h));
}

#[tauri::command]
fn hide_sticky(app: tauri::AppHandle) {
    if let Some(window) = app.get_webview_window("sticky") {
        let _ = window.hide();
    }
}

const CARD_WIDTH: f64 = 420.0;
const CARD_HEIGHT: f64 = 260.0;

/// The meeting helper's card: bottom-right of the screen, clear of the
/// call's own controls, never over a face. One card at a time; a new one
/// replaces what is there.
pub(crate) fn show_card(app: &tauri::AppHandle, card: &crate::meeting_helper::Card) {
    let payload = serde_json::to_value(card).unwrap_or_default();
    let a = app.clone();
    let _ = app.run_on_main_thread(move || {
        if let Some(w) = a.get_webview_window("card") {
            // Only placed the first time; after that the card sizes and
            // places itself (`resize_card`) and a new card must not jump.
            if !w.is_visible().unwrap_or(false) {
                position_card(&w);
            }
            present_without_focus(&w);
        }
        let _ = a.emit("helper-card", payload);
    });
}

/// Brings a panel to the front WITHOUT making it key: the helper card, so
/// a card arriving mid-call never takes the keyboard from Meet's chat or
/// whatever else the reader is typing in. It becomes key only when
/// clicked (see `allow_typing`). Same transparency re-assertion as
/// `present_overlay_globally`, and deliberately not its "overlay-visible"
/// event, which the notch reads as the voice panel.
#[cfg(windows)]
fn present_without_focus(window: &tauri::WebviewWindow) {
    win_panel::show_quietly(window);
}

#[cfg(target_os = "macos")]
fn present_without_focus(window: &tauri::WebviewWindow) {
    let Ok(ns_window_ptr) = window.ns_window() else {
        let _ = window.show();
        return;
    };
    if MainThreadMarker::new().is_none() {
        let _ = window.show();
        return;
    }
    // SAFETY: as in `present_overlay_globally`.
    let panel: &NSPanel = unsafe { &*ns_window_ptr.cast::<NSPanel>() };
    panel.setOpaque(false);
    panel.setBackgroundColor(Some(&objc2_app_kit::NSColor::clearColor()));
    panel.orderFrontRegardless();
}

fn position_card(window: &tauri::WebviewWindow) {
    place_card(window, CARD_HEIGHT);
}

/// The card at `height`, its bottom edge where it belongs: bottom-right
/// by default, or where the reader last left it.
fn place_card(window: &tauri::WebviewWindow, height: f64) {
    let Some((screen_w, screen_h)) = screen_size(window) else { return };
    let h = height.clamp(120.0, (screen_h - 160.0).min(760.0));
    let _ = window.set_size(tauri::LogicalSize::new(CARD_WIDTH, h));
    let (x, bottom) = match window_spots::get("card") {
        Some((x, bottom)) => {
            let x = x.clamp(0.0, screen_w - CARD_WIDTH);
            (x, bottom.clamp(24.0 + h, screen_h))
        }
        None => (screen_w - CARD_WIDTH - 36.0, screen_h - 96.0),
    };
    let _ = window.set_position(tauri::LogicalPosition::new(x, bottom - h));
}

pub(crate) fn hide_card(app: &tauri::AppHandle) {
    let a = app.clone();
    let _ = app.run_on_main_thread(move || {
        if let Some(window) = a.get_webview_window("card") {
            let _ = window.hide();
        }
    });
}

/// The card sizes its window to what it holds -- a live answer with two
/// questions, quick actions and a question box is taller than a recall
/// card -- growing upward so its bottom stays where it was.
#[tauri::command]
fn resize_card(app: tauri::AppHandle, height: f64) {
    let a = app.clone();
    let _ = app.run_on_main_thread(move || {
        let Some(w) = a.get_webview_window("card") else { return };
        place_card(&w, height);
    });
}

#[tauri::command]
fn hide_card_cmd(app: tauri::AppHandle) {
    hide_card(&app);
    // The reader closed it, or it faded: the next waiting card may show.
    meeting_assist::card_closed();
    meeting_assist::pump(&app);
}

pub(crate) fn show_briefing_overlay(app: &tauri::AppHandle, briefing: &str) {
    let Some(window) = app.get_webview_window("overlay") else { return };
    present_overlay_globally(&window);
    crate::voice_out::chime();
    // Both shapes. The string is what gets spoken -- the prompt asks for
    // prose precisely because a spoken bulleted list sounds like a form
    // being filled in -- and the split is for the eye.
    let _ = app.emit(
        "morning-briefing",
        serde_json::json!({
            "text": briefing.to_string(),
            "parts": crate::briefing_text::parse(briefing),
            "time_of_day": crate::commands::time_of_day(),
            // Overnight: the person's numbers, and what Dream
            // got ready while they slept.
            "overnight": crate::watches::overnight(&app.state::<Storage>(), crate::jobs::now_ms()),
            "slept": crate::watches::slept_line(&app.state::<Storage>(), crate::jobs::now_ms()),
        }),
    );
}

/// Give the morning briefing when the machine WAKES from sleep -- the moment
/// the user opens the laptop. Before this, the briefing only got a chance at
/// app startup and on a 5-minute timer, so waking a machine that was already
/// running never triggered it. Observes `NSWorkspaceDidWakeNotification` and
/// re-runs `maybe_morning_briefing`, whose own guards keep it honest (once a
/// day, after 8am, and only when the user is actually active). The observer and
/// its block are leaked deliberately -- they must live for the whole process.
#[cfg(windows)]
fn install_wake_briefing(app: tauri::AppHandle) {
    use std::ffi::c_void;
    use windows::Win32::Foundation::{ERROR_SUCCESS, HANDLE};
    use windows::Win32::System::Power::{PowerRegisterSuspendResumeNotification, DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS};
    use windows::Win32::UI::WindowsAndMessaging::{DEVICE_NOTIFY_CALLBACK, PBT_APMRESUMEAUTOMATIC};

    /// Windows calls this on every sleep and wake. Only the wake every
    /// resume sends is acted on, so one wake is one briefing check.
    unsafe extern "system" fn power_changed(context: *const c_void, kind: u32, _setting: *const c_void) -> u32 {
        if kind == PBT_APMRESUMEAUTOMATIC && !context.is_null() {
            // SAFETY: `context` is the app handle leaked below; it lives
            // for the whole process.
            let app = unsafe { &*(context as *const tauri::AppHandle) }.clone();
            std::thread::spawn(move || {
                // As on the Mac: let capture record a post-wake event
                // first, so "the person is at the machine" sees them back.
                std::thread::sleep(std::time::Duration::from_secs(8));
                crate::commands::maybe_morning_briefing(&app);
            });
        }
        0
    }

    // Both leaked on purpose: Windows keeps calling for as long as the
    // app runs.
    let context = Box::into_raw(Box::new(app));
    let params = Box::into_raw(Box::new(DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS { Callback: Some(power_changed), Context: context as *mut c_void }));
    let mut registration: *mut c_void = std::ptr::null_mut();
    // SAFETY: `params` and what it points to are never freed; with
    // DEVICE_NOTIFY_CALLBACK the recipient is a pointer to those
    // parameters, as the call documents.
    let status = unsafe { PowerRegisterSuspendResumeNotification(DEVICE_NOTIFY_CALLBACK, HANDLE(params as *mut c_void), &mut registration) };
    if status == ERROR_SUCCESS {
        println!("[briefing] wake observer installed (briefing on laptop-open)");
    } else {
        println!("[briefing] wake observer could not be installed ({status:?}); the timer still gives the briefing");
    }
}

#[cfg(target_os = "macos")]
fn install_wake_briefing(app: tauri::AppHandle) {
    use block2::RcBlock;
    use objc2_app_kit::{NSWorkspace, NSWorkspaceDidWakeNotification};
    use objc2_foundation::NSNotification;
    use std::ptr::NonNull;

    let block = RcBlock::new(move |_note: NonNull<NSNotification>| {
        let app = app.clone();
        std::thread::spawn(move || {
            // Let the capture engine record a post-wake event first, so the
            // briefing's "user is at the machine" check (an event in the last
            // ten minutes) sees you're back, not the pre-sleep silence.
            std::thread::sleep(std::time::Duration::from_secs(8));
            crate::commands::maybe_morning_briefing(&app);
        });
    });
    // NSWorkspace posts wake notifications on its OWN center, not the default.
    let center = NSWorkspace::sharedWorkspace().notificationCenter();
    // SAFETY: standard notification-observer registration; the block matches
    // the expected `Fn(NonNull<NSNotification>)` shape and outlives the app.
    let token = unsafe {
        center.addObserverForName_object_queue_usingBlock(
            Some(NSWorkspaceDidWakeNotification),
            None,
            None,
            &block,
        )
    };
    std::mem::forget(token);
    std::mem::forget(block);
    println!("[briefing] wake observer installed (briefing on laptop-open)");
}

pub(crate) fn wake_heard(app: &tauri::AppHandle) {
    let Some(window) = app.get_webview_window("overlay") else { return };
    CONVERSATION_OPEN.store(true, std::sync::atomic::Ordering::SeqCst);
    if !notch::surface_active() {
        present_overlay_globally(&window);
    }
    crate::voice_out::set_conversation_active(true);
    crate::voice_out::chime();
    let _ = app.emit("wake-heard", ());
}

/// Show the overlay as the live-conversation surface -- the waveform UI --
/// on the main thread (AppKit needs it), WITHOUT emitting `overlay-toggled`
/// (that would arm the pipeline microphone, which must not fight the
/// agent's). The `live-conversation`/`live-level`/`live-turn`/`live-tasks`
/// events drive what it renders.
pub(crate) fn present_live_overlay(app: &tauri::AppHandle) {
    // With the notch surface on, the island is the waveform (driven by
    // `live-level`); the panel only appears once there is something to read.
    if notch::surface_active() {
        return;
    }
    let a = app.clone();
    let _ = app.run_on_main_thread(move || {
        if let Some(w) = a.get_webview_window("overlay") {
            present_overlay_globally(&w);
        }
    });
}

pub(crate) fn wake_overlay(app: &tauri::AppHandle, question: String) {
    // Signed in: "Hey Jelly" starts a real-time conversation with the voice
    // agent -- talk naturally, Jelly answers over your real data (tool
    // calls), with barge-in. We chime (Jelly's here) and hand the wake
    // question in as the opening turn, but do NOT open the pipeline overlay
    // or arm its microphone -- the agent owns the mic, and two engines must
    // not fight for it. The agent ends itself after a stretch of silence,
    // and the wake ear resumes then.
    if crate::agent::available() {
        println!("[wake] starting a voice-agent conversation");
        crate::voice_out::chime();
        CONVERSATION_OPEN.store(true, std::sync::atomic::Ordering::SeqCst);
        present_live_overlay(app); // show the waveform UI (no pipeline mic)
        let opening = (!question.trim().is_empty()).then(|| question.clone());
        if let Err(e) = crate::agent::start_session(app.clone(), opening) {
            println!("[wake] voice agent failed to start ({}) -- falling back to the overlay", e.0);
        } else {
            return;
        }
    }
    let Some(window) = app.get_webview_window("overlay") else {
        println!("[wake] addressed but no \"overlay\" window exists");
        return;
    };
    CONVERSATION_OPEN.store(true, std::sync::atomic::Ordering::SeqCst);
    if !notch::surface_active() {
        present_overlay_globally(&window);
    }
    let _ = app.emit("overlay-toggled", true);
    if !question.trim().is_empty() {
        let _ = app.emit("wake-question", question);
    }
}

/// Presents the overlay for a proactive task reminder -- called from
/// `tasks::scan_and_remind`, never from the hotkey path. Deliberately does
/// NOT emit `"overlay-toggled"`: that event is what tells `Overlay.tsx` to
/// reset into a fresh conversation and arm the microphone, which is wrong
/// here -- a reminder isn't a conversation the user started. Emits
/// `"task-reminder"` instead, which `Overlay.tsx` listens for separately
/// and renders as the amber reminder card (no orb, no "you said" line),
/// not the normal question/answer layout.
pub(crate) fn show_reminder_overlay(app: &tauri::AppHandle, task: &storage::Task) {
    let Some(window) = app.get_webview_window("overlay") else {
        println!("[overlay] task reminder fired but no \"overlay\" window exists");
        return;
    };
    present_overlay_globally(&window);
    let _ = app.emit("task-reminder", task);
}

/// Same hide path as pressing the hotkey while the overlay is open, but
/// reachable from the overlay's own frontend (Escape key, click-away) --
/// keeps window-visibility state changes going through one place rather
/// than the frontend calling the raw window API directly and drifting out
/// of sync with what `toggle_overlay` thinks is showing.
/// A line from a page's own diagnostics, into the app's console beside
/// everything the backend prints -- so a problem only the web view can
/// see (the story video's sound, 2026-09-29) lines up in time with what
/// the rest of the app was doing.
#[tauri::command]
fn log_from_page(line: String) {
    let line: String = line.chars().filter(|c| !c.is_control()).take(300).collect();
    println!("[page] {} {line}", chrono::Local::now().format("%H:%M:%S%.3f"));
    if line.starts_with("popover") {
        tray_log(&format!("[page] {line}"));
    }
}

/// The main window's frame before onboarding shrank it, to put back
/// exactly -- position and size in logical points.
static WINDOW_BEFORE_ONBOARDING: std::sync::Mutex<Option<(f64, f64, f64, f64)>> = std::sync::Mutex::new(None);

/// Onboarding's own window size: a small fixed window, centred, the way
/// Mac apps set themselves up, instead of the 1200x800 app window with a
/// narrow column floating in it (reported 2026-09-29).
///
/// `true` when the window was resized. A full-screen or maximised window
/// is left alone (`false`) and the page draws onboarding as an 820x560
/// card inside it instead: resizing a full-screen window left it shrunk
/// inside a black full-screen space, and forcing it back to 1200x800
/// afterwards threw away the size the reader had chosen (reported
/// 2026-09-29). Ending puts back the exact frame it had before.
#[tauri::command]
fn set_onboarding_window(app: tauri::AppHandle, active: bool) -> bool {
    let Some(window) = app.get_webview_window("main") else {
        return false;
    };
    use tauri::{LogicalPosition, LogicalSize};
    if active {
        if window.is_fullscreen().unwrap_or(false) || window.is_maximized().unwrap_or(false) {
            return false;
        }
        let scale = window.scale_factor().unwrap_or(1.0);
        let (Ok(pos), Ok(size)) = (window.outer_position(), window.inner_size()) else {
            return false;
        };
        let (pos, size) = (pos.to_logical::<f64>(scale), size.to_logical::<f64>(scale));
        let mut saved = WINDOW_BEFORE_ONBOARDING.lock().unwrap();
        // A second call while already small must not overwrite the real
        // frame with the onboarding one.
        if saved.is_none() {
            *saved = Some((pos.x, pos.y, size.width, size.height));
        }
        let _ = window.set_min_size(Some(LogicalSize::new(820.0, 560.0)));
        let _ = window.set_size(LogicalSize::new(820.0, 560.0));
        let _ = window.set_resizable(false);
        let _ = window.set_maximizable(false);
        // Centred by arithmetic, not `center()`: that measures the window
        // before the resize above has landed and puts it off-centre.
        if let Ok(Some(monitor)) = window.current_monitor() {
            let s = monitor.scale_factor();
            let area = monitor.size().to_logical::<f64>(s);
            let origin = monitor.position().to_logical::<f64>(s);
            let _ = window.set_position(LogicalPosition::new(
                origin.x + (area.width - 820.0) / 2.0,
                origin.y + (area.height - 560.0) / 2.0,
            ));
        }
        true
    } else {
        let Some((x, y, w, h)) = WINDOW_BEFORE_ONBOARDING.lock().unwrap().take() else {
            return false;
        };
        let _ = window.set_resizable(true);
        let _ = window.set_maximizable(true);
        let _ = window.set_min_size(Some(LogicalSize::new(900.0, 600.0)));
        let _ = window.set_size(LogicalSize::new(w.max(900.0), h.max(600.0)));
        let _ = window.set_position(LogicalPosition::new(x, y));
        true
    }
}

#[tauri::command]
fn hide_overlay(app: tauri::AppHandle) {
    if let Some(window) = app.get_webview_window("overlay") {
        hide_overlay_inner(&app, &window);
    }
}

/// Resizes the overlay window's height to match its real rendered content
/// (see `Overlay.tsx`'s resize-to-content effect, which measures the
/// panel's actual height and calls this after every render where it
/// changes), clamped to `[OVERLAY_MIN_HEIGHT, OVERLAY_MAX_HEIGHT]`. Width
/// and the top-right anchor position are re-asserted on every call, not
/// just height, so the panel always grows/shrinks downward from the same
/// corner rather than drifting.
#[tauri::command]
fn resize_overlay(app: tauri::AppHandle, height: f64) {
    let Some(window) = app.get_webview_window("overlay") else {
        return;
    };
    let clamped_height = height.clamp(OVERLAY_MIN_HEIGHT, OVERLAY_MAX_HEIGHT);
    println!("[overlay] resize_overlay: requested={height} clamped={clamped_height}");
    let _ = window.set_size(tauri::LogicalSize::new(OVERLAY_WIDTH, clamped_height));
    notch::place_overlay(&window);
}

/// Lets a panel take keyboard focus from a click inside its web view.
///
/// `convert_to_nonactivating_panel` sets `becomesKeyOnlyIfNeeded = true`,
/// which is right for a panel you only look at: AppKit then makes the
/// panel key only when the click lands on a view that answers YES to
/// `needsPanelToBecomeKey`. A `WKWebView` always answers NO -- it is one
/// opaque view, and AppKit cannot see the `<textarea>` inside it. So a
/// click into a DOM text field never makes the panel key, and every
/// keystroke goes somewhere else.
///
/// That was invisible until the popover grew a compose box (2026-09-26):
/// the voice overlay is spoken-to, the notch and the cards are read, and
/// none of them had ever needed a caret. A panel the reader types into
/// opts out.
#[cfg(windows)]
fn allow_typing(window: &tauri::WebviewWindow) {
    // A panel with a text box may be activated again, by a click or by
    // being shown, and is remembered so showing it gives it the keys.
    if let Err(e) = window.set_focusable(true) {
        println!("[popover] \"{}\" will not accept keys: {e}", window.label());
    }
    win_panel::set_takes_keys(window.label());
}

#[cfg(target_os = "macos")]
fn allow_typing(window: &tauri::WebviewWindow) {
    let Ok(ns_window_ptr) = window.ns_window() else {
        println!("[popover] no NSWindow handle -- the compose box will not accept keys");
        return;
    };
    // The real reason typing never worked (2026-09-27, after
    // `becomesKeyOnlyIfNeeded = false` had already been tried): this
    // window has no title bar, and AppKit's `canBecomeKeyWindow` says NO
    // for a borderless window -- NSPanel included. `makeKeyWindow()` was
    // a no-op, so every keystroke went to whichever app was key. Spotlight
    // and friends solve it the same way: a panel subclass that answers
    // YES. Zero instance variables, so the class swap stays sound.
    let obj: &AnyObject = unsafe { &*ns_window_ptr.cast::<AnyObject>() };
    unsafe { AnyObject::set_class(obj, KeyablePanel::class()) };
    let panel: &NSPanel = unsafe { &*ns_window_ptr.cast::<NSPanel>() };
    panel.setBecomesKeyOnlyIfNeeded(false);
}

#[cfg(target_os = "macos")]
objc2::define_class!(
    /// An `NSPanel` that can be the key window without a title bar --
    /// what a borderless compose box needs to receive keystrokes. Never
    /// main, so the dashboard keeps that role.
    #[unsafe(super(NSPanel))]
    #[thread_kind = objc2::MainThreadOnly]
    #[name = "JellyKeyablePanel"]
    struct KeyablePanel;

    impl KeyablePanel {
        #[unsafe(method(canBecomeKeyWindow))]
        fn can_become_key_window(&self) -> bool {
            true
        }

        #[unsafe(method(canBecomeMainWindow))]
        fn can_become_main_window(&self) -> bool {
            false
        }
    }
);

/// Mail triage (v9) stage 3: the menu-bar popover. Fixed size rather than
/// content-fitted like the overlay -- both tabs are deliberately capped to
/// a small visible count (see the plan's UI-surfaces section: "+N more"
/// rather than an ever-growing list), so there's no unbounded content to
/// grow around; a stable size also means the tray-anchored position below
/// never has to be recomputed mid-session.
pub(crate) const POPOVER_WIDTH: f64 = 360.0;
pub(crate) const POPOVER_HEIGHT: f64 = 480.0;
/// Gap between the tray icon's own bottom edge and the popover's top --
/// small enough to still read as anchored to the icon, big enough that the
/// menu bar itself never overlaps the panel.
const POPOVER_TRAY_GAP: f64 = 6.0;

/// Shows/hides the popover, anchored under the tray icon that was just
/// clicked -- same non-activating-panel reveal as the overlay
/// (`present_overlay_globally`), just repositioned first since, unlike the
/// overlay's fixed top-right corner, the popover's anchor point depends on
/// where in the menu bar the tray icon actually sits (multi-monitor,
/// custom menu-bar icon ordering).
///
/// "Visible" is not the same as "in front of you" (the
/// icon only opened it on the Smart Jelly screen, and a first click from
/// another app did nothing). The panel used to be placed with the primary
/// display's measurements whichever menu bar was clicked, so it could be
/// up on another display or another Space -- and the click that should
/// have brought it here hid it instead. A click only hides the panel when
/// it is already right under this icon, on this Space.
/// Every tray click and what it did, to `tray.log` in the app's log folder
/// as well as stdout: the app's stdout goes nowhere in a bundle, and "the
/// icon did not open" has to be answerable from the log (2026-10-08).
fn tray_log(line: &str) {
    use std::io::Write;
    println!("{line}");
    let dir = crate::app_paths::logs_dir();
    let _ = std::fs::create_dir_all(&dir);
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(dir.join("tray.log")) {
        let ms = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0);
        #[cfg(target_os = "macos")]
        let front = objc2_app_kit::NSWorkspace::sharedWorkspace()
            .frontmostApplication()
            .and_then(|a| a.localizedName())
            .map(|n| n.to_string())
            .unwrap_or_default();
        #[cfg(windows)]
        let front = win_shell::front_window_title();
        let _ = writeln!(f, "{ms} [front: {front}] {line}");
    }
}

/// Opens the inbox under the menu-bar icon, as a click on it would, but
/// never closes it (a notch nudge tapped while it is already open).
pub(crate) fn open_popover(app: &tauri::AppHandle) {
    let Some(window) = app.get_webview_window("popover") else { return };
    show_popover_at_tray(app, &window, true);
}

/// Shows the popover under the tray icon. `may_rebuild`: once per click, so
/// a new window that also lands elsewhere is not rebuilt again and again.
fn show_popover_at_tray(app: &tauri::AppHandle, window: &tauri::WebviewWindow, may_rebuild: bool) {
    let rect = app.tray_by_id("main").and_then(|t| t.rect().ok().flatten());
    let target = rect.and_then(|r| popover_position_for_tray(window, &r));
    let _ = window.set_size(tauri::LogicalSize::new(POPOVER_WIDTH, POPOVER_HEIGHT));
    if let Some(at) = target {
        let _ = window.set_position(at);
    }
    present_overlay_globally(window);
    redraw_popover(window);
    let _ = app.emit("popover-opened", ());
    report_popover_later(window, may_rebuild);
}

fn toggle_popover(app: &tauri::AppHandle, tray_rect: tauri::Rect) {
    let Some(window) = app.get_webview_window("popover") else {
        println!("[popover] tray clicked but no \"popover\" window exists -- did setup() fail to build it?");
        return;
    };
    let visible = window.is_visible().unwrap_or(false);
    let target = popover_position_for_tray(&window, &tray_rect);
    let here = visible && popover_is_at(&window, target);
    tray_log(&format!("[popover] toggle: visible={visible} here={here} target={target:?}"));
    if here {
        let _ = window.hide();
        return;
    }
    show_popover_at_tray(app, &window, true);
}

/// A panel shown while another app is in front could come up "visible" and
/// draw nothing -- a transparent window whose web view had not repainted
/// since it was put away, so a click seemed to do nothing and the next one
/// closed it (tray.log, 2026-10-08). Changing the size by a point and back
/// makes the web view lay out and paint again, whichever app is in front.
pub(crate) fn redraw_popover(window: &tauri::WebviewWindow) {
    let _ = window.set_size(tauri::LogicalSize::new(POPOVER_WIDTH, POPOVER_HEIGHT + 1.0));
    let _ = window.set_size(tauri::LogicalSize::new(POPOVER_WIDTH, POPOVER_HEIGHT));
    #[cfg(target_os = "macos")]
    if let Ok(ptr) = window.ns_window() {
        // SAFETY: the live NSPanel behind this window, on the main thread.
        let panel: &NSPanel = unsafe { &*ptr.cast::<NSPanel>() };
        if let Some(view) = panel.contentView() {
            view.setNeedsDisplay(true);
        }
        panel.displayIfNeeded();
    }
}

/// What macOS says about the popover a moment after it was shown: on
/// screen and not covered, fully opaque, key -- to `tray.log`, so a click
/// that "did nothing" shows why.
#[cfg(windows)]
fn report_popover_later(window: &tauri::WebviewWindow, _may_rebuild: bool) {
    let w = window.clone();
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(400));
        tray_log(&format!(
            "[popover] after show: visible={} focused={} at={:?} size={:?}",
            w.is_visible().unwrap_or(false),
            w.is_focused().unwrap_or(false),
            w.outer_position().ok(),
            w.outer_size().ok(),
        ));
    });
}

#[cfg(target_os = "macos")]
fn report_popover_later(window: &tauri::WebviewWindow, may_rebuild: bool) {
    let w = window.clone();
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(400));
        let inner = w.clone();
        let _ = w.run_on_main_thread(move || {
            let Ok(ptr) = inner.ns_window() else { return };
            // SAFETY: as above.
            let panel: &NSPanel = unsafe { &*ptr.cast::<NSPanel>() };
            // Still up on another Space after the show: move it to this one,
            // then let it join every Space again. A second net under the
            // behaviour reset in `present_overlay_globally` (2026-11-15).
            if panel.isVisible() && !panel.isOnActiveSpace() {
                panel.orderOut(None);
                panel.setCollectionBehavior(
                    NSWindowCollectionBehavior::MoveToActiveSpace | NSWindowCollectionBehavior::FullScreenAuxiliary,
                );
                panel.orderFrontRegardless();
                panel.makeKeyWindow();
                panel.setCollectionBehavior(PANEL_BEHAVIOR);
                tray_log(&format!("[popover] was on another Space, moved here: space={}", panel.isOnActiveSpace()));
                if !panel.isOnActiveSpace() && may_rebuild {
                    rebuild_popover(inner.app_handle());
                    return;
                }
            }
            let f = panel.frame();
            let seen = panel.occlusionState().contains(objc2_app_kit::NSWindowOcclusionState::Visible);
            tray_log(&format!(
                "[popover] after show: visible={} unoccluded={seen} alpha={} key={} space={} behavior={:?} level={} frame=({:.0},{:.0} {:.0}x{:.0})",
                panel.isVisible(),
                panel.alphaValue(),
                panel.isKeyWindow(),
                panel.isOnActiveSpace(),
                panel.collectionBehavior(),
                panel.level(),
                f.origin.x, f.origin.y, f.size.width, f.size.height
            ));
        });
    });
}

/// Where the popover goes for a click on this tray icon: centred under it,
/// clamped to the display the icon is on. `tray_rect` comes from the OS in
/// physical pixels; each display has its own scale, so the display holding
/// the icon is found first and its own scale converts to points.
#[cfg(windows)]
fn popover_position_for_tray(window: &tauri::WebviewWindow, tray_rect: &tauri::Rect) -> Option<tauri::LogicalPosition<f64>> {
    // On Windows the icon sits in the taskbar, bottom right by default:
    // the popover opens above it (below, for a taskbar along the top),
    // centred on the icon and kept inside the screen's work area, which
    // is the screen without the taskbar.
    let monitors = window.available_monitors().ok()?;
    let guess = window.primary_monitor().ok().flatten().map(|m| m.scale_factor()).unwrap_or(1.0);
    let icon_pos = tray_rect.position.to_physical::<f64>(guess);
    let icon_size = tray_rect.size.to_physical::<f64>(guess);
    let (cx, cy) = (icon_pos.x + icon_size.width / 2.0, icon_pos.y + icon_size.height / 2.0);
    let monitor = monitors
        .iter()
        .find(|m| {
            let (p, s) = (m.position(), m.size());
            cx >= p.x as f64 && cx < p.x as f64 + s.width as f64 && cy >= p.y as f64 && cy < p.y as f64 + s.height as f64
        })
        .or_else(|| monitors.first())?;
    let scale = monitor.scale_factor();
    let area = monitor.work_area();
    let (left, top) = (area.position.x as f64, area.position.y as f64);
    let (right, bottom) = (left + area.size.width as f64, top + area.size.height as f64);
    let (w, h, gap, edge) = (POPOVER_WIDTH * scale, POPOVER_HEIGHT * scale, POPOVER_TRAY_GAP * scale, 4.0 * scale);
    let below = cy < monitor.position().y as f64 + monitor.size().height as f64 / 2.0;
    let wanted_y = if below { icon_pos.y + icon_size.height + gap } else { icon_pos.y - gap - h };
    let x = (cx - w / 2.0).clamp(left + edge, (right - w - edge).max(left + edge));
    let y = wanted_y.clamp(top + edge, (bottom - h - edge).max(top + edge));
    // Handed back in the window's own scale, which is the one Tauri
    // uses to place it, so it lands on these exact pixels.
    let own = window.scale_factor().unwrap_or(scale);
    Some(tauri::LogicalPosition::new(x / own, y / own))
}

#[cfg(target_os = "macos")]
fn popover_position_for_tray(window: &tauri::WebviewWindow, tray_rect: &tauri::Rect) -> Option<tauri::LogicalPosition<f64>> {
    let monitors = window.available_monitors().ok()?;
    let guess = window.primary_monitor().ok().flatten().map(|m| m.scale_factor()).unwrap_or(2.0);
    let icon_pos = tray_rect.position.to_physical::<f64>(guess);
    let icon_size = tray_rect.size.to_physical::<f64>(guess);
    let (cx, cy) = (icon_pos.x + icon_size.width / 2.0, icon_pos.y + icon_size.height / 2.0);
    let monitor = monitors
        .iter()
        .find(|m| {
            let (p, s) = (m.position(), m.size());
            cx >= p.x as f64 && cx < p.x as f64 + s.width as f64 && cy >= p.y as f64 && cy < p.y as f64 + s.height as f64
        })
        .or_else(|| monitors.first())?;
    let scale = monitor.scale_factor();
    let left = monitor.position().x as f64 / scale;
    let width = monitor.size().width as f64 / scale;
    let x = (cx / scale - POPOVER_WIDTH / 2.0).clamp(left + 4.0, left + width - POPOVER_WIDTH - 4.0);
    let y = (icon_pos.y + icon_size.height) / scale + POPOVER_TRAY_GAP;
    Some(tauri::LogicalPosition::new(x, y))
}

/// The popover is up right where a click on the icon would put it, and on
/// the Space the reader is looking at.
fn popover_is_at(window: &tauri::WebviewWindow, target: Option<tauri::LogicalPosition<f64>>) -> bool {
    #[cfg(target_os = "macos")]
    if let Ok(ptr) = window.ns_window() {
        // SAFETY: the live NSPanel behind this Tauri window; read on the
        // main thread (tray events arrive there).
        let panel: &NSPanel = unsafe { &*ptr.cast::<NSPanel>() };
        if !panel.isOnActiveSpace() {
            return false;
        }
    }
    let Some(target) = target else { return true };
    match (window.outer_position(), window.scale_factor()) {
        (Ok(at), Ok(scale)) => {
            let at = at.to_logical::<f64>(scale);
            (at.x - target.x).abs() < 24.0 && (at.y - target.y).abs() < 24.0
        }
        _ => true,
    }
}

/// Builds the menu-bar popover, hidden, as a typing-capable panel. Used at
/// startup and again by `rebuild_popover`.
fn build_popover(app: &tauri::AppHandle) -> tauri::Result<tauri::WebviewWindow> {
    let cache_bust = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let popover = tauri::WebviewWindowBuilder::new(
        app,
        "popover",
        tauri::WebviewUrl::App(format!("popover.html?v={cache_bust}").into()),
    )
    .title("Jelly Inbox")
    .inner_size(POPOVER_WIDTH, POPOVER_HEIGHT)
    .resizable(false)
    .decorations(false)
    .transparent(true)
    .always_on_top(true)
    .visible_on_all_workspaces(true)
    .skip_taskbar(true)
    .visible(false)
    .build()?;
    convert_to_nonactivating_panel(&popover);
    // The one panel with a text field in it -- see `allow_typing`.
    allow_typing(&popover);
    Ok(popover)
}

/// The popover came up on another Space and nothing AppKit offers brings it
/// back (tray.log, 2026-11-16: every click over full-screen VS Code landed
/// elsewhere even after the behaviour reset and a move to the active Space,
/// while the notch and any newly made panel showed fine). A new window
/// starts clean, so the old one is closed and a new one shown in its place.
#[cfg(target_os = "macos")]
fn rebuild_popover(app: &tauri::AppHandle) {
    // Quick repeated clicks each check the Space; only one rebuilds.
    static REBUILDING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    if REBUILDING.swap(true, std::sync::atomic::Ordering::SeqCst) {
        return;
    }
    struct Done;
    impl Drop for Done {
        fn drop(&mut self) {
            REBUILDING.store(false, std::sync::atomic::Ordering::SeqCst);
        }
    }
    if let Some(old) = app.get_webview_window("popover") {
        let _ = old.destroy();
    }
    let app = app.clone();
    std::thread::spawn(move || {
        let _done = Done;
        // The label frees once the old window is gone; give it a moment.
        for _ in 0..20 {
            std::thread::sleep(std::time::Duration::from_millis(50));
            let (tx, rx) = std::sync::mpsc::channel();
            let inner = app.clone();
            let _ = app.run_on_main_thread(move || {
                if inner.get_webview_window("popover").is_some() {
                    let _ = tx.send(false);
                    return;
                }
                match build_popover(&inner) {
                    Ok(window) => {
                        tray_log("[popover] rebuilt the window");
                        show_popover_at_tray(&inner, &window, false);
                    }
                    Err(e) => tray_log(&format!("[popover] rebuild failed: {e}")),
                }
                let _ = tx.send(true);
            });
            if rx.recv().unwrap_or(true) {
                return;
            }
        }
        tray_log("[popover] rebuild gave up: the old window did not close");
    });
}

/// Same hide path as clicking the tray icon while the popover is open, but
/// reachable from the popover's own frontend (Escape key) -- see
/// `hide_overlay`'s identical reasoning.
/// The notch's count opens the list.
#[tauri::command]
fn show_popover(app: tauri::AppHandle) {
    open_popover(&app);
}

#[tauri::command]
fn hide_popover(app: tauri::AppHandle) {
    if let Some(window) = app.get_webview_window("popover") {
        let _ = window.hide();
    }
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
/// Dev-only (feature `eval-cli`): run the REAL extraction pipeline over a
/// formatted thread ("[Sender] text" lines) and return graded JSON -- the
/// parsed tasks plus the deterministic `dag_check` verdict. Backs
/// `src/bin/eval_extract.rs` so promptfoo/deepeval can measure the shipped
/// pipeline. NEVER compiled into the app (the feature is off in app builds).
#[cfg(feature = "eval-cli")]
pub fn eval_extract_json(thread: &str) -> String {
    // Engine selection for the harness via `JELLYSYNC_EVAL_ENGINE`.
    //
    // This used to accept `ollama` and `rapidmlx` and map both to the
    // "local" reasoning mode. After the on-device backend was removed
    // that mode could not run anything, so those runs produced a page of
    // errors while the harness still reported itself as exercising a
    // local engine -- the same "which model did this actually reach?"
    // trap as measuring against the wrong backend, just inverted. Only
    // the engine that exists is accepted now; anything else is refused
    // loudly rather than quietly scoring zero.
    match std::env::var("JELLYSYNC_EVAL_ENGINE").as_deref() {
        Ok("cloud") => crate::openai::set_reasoning_mode("cloud"),
        Ok(other) => panic!(
            "JELLYSYNC_EVAL_ENGINE={other:?} is not a runnable engine -- only \"cloud\" exists \
             since the on-device backend was removed; unset it for the shipping auto routing"
        ),
        _ => {}
    }
    let raw = match crate::deliberation::extract_task(thread) {
        Ok(r) => r,
        Err(e) => return serde_json::json!({ "error": e.0 }).to_string(),
    };
    let tasks = crate::tasks::parse_extraction_responses(&raw, 0);
    let lines: Vec<&str> = thread.lines().filter(|l| l.starts_with('[')).collect();
    let verdict = crate::eval_grade::dag_check(&tasks, &lines);
    serde_json::json!({
        "tasks": tasks.iter().map(|t| serde_json::json!({
            "description": t.description,
            "source_line": t.source_line,
            "confidence": t.confidence,
            "deadline_label": t.deadline_label,
        })).collect::<Vec<_>>(),
        "dag": { "passed": verdict.passed, "failures": verdict.failures },
    })
    .to_string()
}

/// Startup timing, to a file, because the bundled app's stdout goes
/// nowhere (`~/Library/Logs/Jellysync/startup.log`). One line per mark,
/// milliseconds since the process started. Added 2026-09-23 when the
/// window sat as an empty frame for a long time after launch and nothing
/// said which step was to blame.
pub fn startup_mark(label: &str) {
    use std::io::Write;
    static STARTED: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    let started = STARTED.get_or_init(std::time::Instant::now);
    let ms = started.elapsed().as_millis();
    println!("[startup] +{ms} ms {label}");
    #[cfg(not(windows))]
    let Some(home) = std::env::var_os("HOME") else { return };
    #[cfg(not(windows))]
    let _ = home;
    let dir = crate::app_paths::logs_dir();
    let _ = std::fs::create_dir_all(&dir);
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(dir.join("startup.log")) {
        let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
        let _ = writeln!(f, "{secs} +{ms:>6} ms  {label}");
    }
}

#[cfg(not(windows))]
fn app_builder() -> tauri::Builder<tauri::Wry> {
    tauri::Builder::default()
}

/// On Windows a second launch is a second process: it would find the
/// database locked by the first. So the first stays the only one, and a
/// second launch (the Start menu, a `smartjelly:` link) brings its
/// window back instead, as launching again does on the Mac (dock.rs).
/// Registered before every other plugin, as it must be.
///
/// No raw input: by default the window layer asks Windows for raw
/// keyboard input while a Jelly window has focus, and Windows then stops
/// calling Jelly's own key watcher (modifier_chord.rs), so Ctrl+Alt did
/// nothing in the Smart Jelly window. Jelly reads no device events.
#[cfg(windows)]
fn app_builder() -> tauri::Builder<tauri::Wry> {
    tauri::Builder::default()
        .device_event_filter(tauri::DeviceEventFilter::Always)
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            dock::show_main(app);
        }))
}

pub fn run() {
    let context = tauri::generate_context!();
    // A carry-on cut short by a crash is put back before any folder opens,
    // and before its markers are read.
    carry_on::recover_unfinished();
    // A build whose data moved to the other only says so, and never opens
    // or makes a data folder again (carry_on.rs, boards 343 and 344).
    if carry_on::moved_away_here() {
        return carry_on::run_moved_notice(context);
    }
    // The open build's first launch, with the hosted app's data on this
    // computer: it offers to carry it on before it makes a folder of its
    // own (carry_from_pro.rs, board 344).
    if carry_from_pro::offer_now() {
        return carry_from_pro::run_offer(context);
    }
    // An open build's first launch picks its data folder before anything
    // opens one (own_ai.rs). Every other build: nothing happens here.
    own_ai::open_first_launch();
    // Before anything writes a file: the one-time move from the Jellysync
    // folders to the Smart Jelly ones. Printed rather than logged -- the
    // log folder is one of the things being moved.
    for line in app_paths::migrate_legacy_folders() {
        println!("[rename] {line}");
    }
    startup_mark("run() entered");
    // So the database lock's log can say when the main thread waited.
    #[cfg(windows)]
    db_lock::mark_main_thread();
    // Most commands run off the main thread now (clicks
    // froze while a background job held the database). They block while
    // they wait for the database, so they get a pool wide enough that a
    // queue of them never starves the sockets Talk and agents run on.
    match tokio::runtime::Builder::new_multi_thread().worker_threads(24).thread_name("jelly-worker").enable_all().build() {
        Ok(rt) => {
            tauri::async_runtime::set(rt.handle().clone());
            // Lives as long as the app.
            std::mem::forget(rt);
        }
        Err(e) => println!("[startup] could not build the worker pool ({e}); using the default"),
    }
    app_builder()
        .plugin(tauri_plugin_opener::init())
        // The app's own link (smartjelly://): the page after
        // Stripe follows it, and the window comes to the front.
        .plugin(tauri_plugin_deep_link::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .plugin(tauri_plugin_notification::init())
        // Launch at login so Jelly is already there when the user opens the
        // laptop -- it's what makes the morning briefing actually greet them
        // (a LaunchAgent, the reliable macOS mechanism).
        .plugin(tauri_plugin_autostart::init(
            tauri_plugin_autostart::MacosLauncher::LaunchAgent,
            None,
        ))
        .plugin(
            tauri_plugin_global_shortcut::Builder::new()
                .with_shortcuts([OVERLAY_HOTKEY, HELPER_HOTKEY])
                .expect("the overlay and helper hotkeys are valid shortcut strings")
                .with_handler(|app, shortcut, event| {
                    // Which of the registered chords fired? Parse the
                    // named chords once per event (cheap) and compare.
                    // Anything that is not the helper's IS the overlay --
                    // which is what lets the overlay chord be re-registered
                    // at runtime (`set_overlay_hotkey`) without this handler
                    // knowing or caring what it now is.
                    let is = |chord: &str| {
                        chord
                            .parse::<tauri_plugin_global_shortcut::Shortcut>()
                            .map(|s| &s == shortcut)
                            .unwrap_or(false)
                    };
                    if is(HELPER_HOTKEY) {
                        if event.state == ShortcutState::Pressed {
                            meeting_helper::toggle_quiet(app);
                        }
                        return;
                    }
                    // ⌥Space, claimed only during an assisted meeting
                    // (`meeting_assist::claim_hotkey`) -- unless the reader
                    // made it the overlay's chord, which then wins.
                    if is(meeting_assist::HELP_NOW_HOTKEY) && overlay_hotkey() != meeting_assist::HELP_NOW_HOTKEY {
                        if event.state == ShortcutState::Pressed {
                            if meeting_assist::is_on() {
                                meeting_assist::help_now(app);
                            } else {
                                toggle_quick_ask(app);
                            }
                        }
                        return;
                    }
                    match event.state {
                        ShortcutState::Pressed => ptt_pressed(app),
                        ShortcutState::Released => ptt_released(app),
                    }
                })
                .build(),
        )
        // Mail triage (v9) stage 3: the tray icon itself is built
        // automatically from `tauri.conf.json`'s `trayIcon` block (no menu
        // attached, `showMenuOnLeftClick: false`) -- this just wires up
        // what a click on it does. Only a genuine left click toggles the
        // popover; every other tray event (hover, right click, drag) is
        // ignored.
        // The main window's red button hides it and takes Jelly out of the
        // Dock rather than destroying it (dock.rs): the notch and the menu
        // bar inbox carry on, and every "Open" can bring it back.
        .on_window_event(|window, event| {
            if window.label() == "main" {
                if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                    api.prevent_close();
                    dock::hide_main(window.app_handle());
                }
            }
        })
        .on_menu_event(|app, event| match event.id().as_ref() {
            dock::MENU_OPEN => dock::show_main(app),
            dock::MENU_NOTES => dock::toggle_notes(app),
            dock::MENU_QUIT => app.exit(0),
            _ => {}
        })
        .on_tray_icon_event(|app, event| {
            if let tauri::tray::TrayIconEvent::Click { button, button_state, rect, .. } = &event {
                tray_log(&format!("[tray] click {button:?} {button_state:?} at {:?} {:?}", rect.position, rect.size));
            }
            if let tauri::tray::TrayIconEvent::Click { button, button_state, rect, .. } = event {
                if button == tauri::tray::MouseButton::Left && button_state == tauri::tray::MouseButtonState::Up {
                    toggle_popover(app, rect);
                }
            }
        })
        .manage({
            // Whether this copy runs with no account, read before the
            // database opens (own_ai.rs).
            own_ai::load();
            startup_mark("opening the database");
            let storage = Storage::open();
            startup_mark("database open");
            // A switch of account left its session for this database
            // (accounts.rs): take it, so the new account's folder opens
            // signed in. And the account in use claims the first folder.
            if let Some((token, email, given)) = accounts::take_handoff() {
                storage.set_string_setting(signin::SESSION_TOKEN_SETTING, &token);
                storage.set_string_setting(signin::SESSION_EMAIL_SETTING, &email);
                if !given.trim().is_empty() && storage.get_string_setting("user_name", "").trim().is_empty() {
                    crate::notch::set_user_name(&storage, &given);
                }
                println!("[accounts] signed in as {email} in its own data folder");
            }
            accounts::claim_first_if_unowned(&storage.get_string_setting(signin::SESSION_EMAIL_SETTING, ""));
            // Data that just came over from the open build: sync and
            // onboarding start from it (carry_on.rs).
            carry_on::after_restart(&storage);
            // Tells the open build this hosted app understands a move.
            carry_from_pro::mark_ready();
            // A meeting the app was in before it restarted is over, by
            // definition -- the tap, the recogniser and the note id all
            // died with the process. Closing here stops a killed call
            // showing "in progress" forever.
            storage.close_orphaned_meeting_notes();
            window_spots::load(&storage);
            // The open build's first launch, for "Try Smart Jelly" a day later.
            try_pro::note_first_launch(&storage);
            storage
        })
        .manage(CaptureEngine::new())
        .manage(PrivacyGuard::new())
        .manage(VoiceListener::new())
        .setup(|app| {
            startup_mark("setup begins (the window cannot paint until it ends)");
            {
                use tauri_plugin_deep_link::DeepLinkExt;
                let handle = app.handle().clone();
                app.deep_link().on_open_url(move |_event| {
                    // Any of our links brings the window forward; the plan
                    // refreshes on focus (lib/plan.ts), so a page after
                    // Stripe lands on a window that already knows.
                    commands::reveal_main_view(&handle, "today");
                });
            }
            first_loop::mark_existing_users(&app.state::<storage::Storage>());
            brought::release_waiting(&app.state::<storage::Storage>());
            if let Err(e) = dock::attach_tray_menu(app.handle()) {
                println!("[dock] tray menu: {e}");
            }
            // The tray icon on the taskbar, not under the ^ (win_tray_pin.rs).
            #[cfg(windows)]
            win_tray_pin::promote_once(app.handle());
            // Jelly runs from the menu bar with its window closed, so it can
            // still be running when someone deletes the app and its data to
            // start over. The open database then lives on with the old
            // session in it, and the reinstalled app just brings that copy
            // forward -- a tester was put straight back into the old account
            // with no data folder on disk (2026-10-01). When the database
            // file disappears, start again from nothing.
            {
                let handle = app.handle().clone();
                std::thread::spawn(move || {
                    let file = app_paths::db_file();
                    loop {
                        std::thread::sleep(std::time::Duration::from_secs(5));
                        if !file.exists() {
                            println!("[app] the data folder was deleted -- restarting fresh");
                            handle.restart();
                        }
                    }
                });
            }
            // Model tiers FIRST, before the job worker or the capture
            // engine can make a call (2026-09-21: these sat further down
            // and queued calls ran before the tier was set).
            //
            // Economy: JELLY_ECONOMY=1 only. A downgrade must never be the
            // default on the build someone evaluates quality on. Judgements: off unless the setting or
            // JELLY_JUDGE says shadow/live; staging shadows by default
            // (shadow never acts), production stays off.
            openai::set_economy(false);
            let default_mode = if storage::build_env().is_some() { "shadow" } else { "off" };
            typesafe::set_mode(&app.state::<Storage>().get_string_setting("judge_backend", default_mode));

            // Before any banner is posted, and so before the notification
            // plugin's dev-mode fallback can post them as Terminal.
            notify::adopt_bundle_identity(app.handle());

            // Restore the reasoning-engine toggle (local/cloud/auto) into
            // the live global before any job or voice turn reads it.
            {
                let storage = app.state::<Storage>();
                let saved = storage.get_string_setting("reasoning_mode", "auto");
                let mode = crate::openai::normalize_mode(&saved);
                // An install that had "local" selected comes up mute
                // otherwise: there is no on-device reasoning backend any
                // more, so every judgment would fail silently, forever,
                // across restarts. Write the correction back so this
                // happens once rather than on every launch.
                if saved != mode {
                    storage.set_string_setting("reasoning_mode", mode);
                    println!("[reasoning] saved mode {saved:?} has no backend -- switched to {mode}");
                    let revived = storage.requeue_failed_jobs(crate::jobs::now_ms());
                    if revived > 0 {
                        println!("[jobs] revived {revived} job(s) that failed while there was no backend");
                    }
                }
                crate::openai::set_reasoning_mode(mode);
                println!("[reasoning] startup mode: {mode}");
                // Phase 5.1: only if the reader turned it on. Defaulting
                // to false means a build that adds an export surface never
                // opens one on an existing install without being asked.
                // ...and only while the admin allows it (see `features`).
                // Talk's scripted self-test (staging builds only).
                crate::agent::watch_selftest(app.handle().clone());
                // Talk's status lines, ready before the first conversation.
                std::thread::spawn(|| {
                    std::thread::sleep(std::time::Duration::from_secs(10));
                    crate::agent::warm_status_lines();
                });
                // With no account (own_ai.rs) the socket runs whatever the
                // switch says: it is how other apps here reach the memory.
                if crate::own_ai::is_on() || (storage.get_bool_setting("mcp_enabled", false) && crate::features::enabled(&storage, "mcp")) {
                    match crate::mcp_socket::start(app.handle().clone()) {
                        Ok(()) => println!("[mcp] restored (was enabled)"),
                        Err(e) => println!("[mcp] could not restore: {e}"),
                    }
                }
                // Google apps (`google_sync.rs`): every ten minutes while
                // connected; nothing at all while not.
                crate::google_sync::start(app.handle().clone());
                crate::calendly::start(app.handle().clone());
                crate::supermemory::start(app.handle().clone());
                // Parts an import left unlearned (the model was away) carry on.
                crate::import::learn(app.handle().clone());
                // Jelly on iMessage (`line.rs`): the socket to the line, if
                // this account has linked a phone (the Worker says 409 if
                // not, and the loop stops until a link starts it again).
                crate::agents::remember_app(app.handle());
                // The developer's door (debug builds only, dev_door.rs).
                #[cfg(debug_assertions)]
                crate::dev_door::start(app.handle().clone());
                crate::notify::remember_app_for_limits(app.handle());
                crate::agent_browser::sweep_strays();
                crate::line::start(app.handle().clone());
                // Every device the same: notes, tasks and
                // chats synced through the account timeline (account_sync.rs).
                crate::account_sync::start(app.handle().clone());
                // The open build's agents become the account's (carry_on.rs).
                crate::carry_on::finish_later(app.handle().clone());
                // Jelly's library of what it learned, as files.
                crate::library::start(app.handle());
                // What they decided with the coding apps they connected
                // (coding_memory.rs).
                crate::coding_memory::start(app.handle());
                // The admin's switches, fresh at every launch (the tick keeps
                // them current after that). Off the setup path: the last
                // answer is already in the database.
                tauri::async_runtime::spawn(crate::features::refresh(app.handle().clone()));
                // Phase 0.1: give pre-existing labelled rows their split.
                // Idempotent and cheap -- only rows with an empty split are
                // touched, so this is a no-op on every launch after the
                // first.
                let split = storage.backfill_training_splits();
                if split > 0 {
                    println!("[training] assigned an eval/train split to {split} existing label(s)");
                }
                // Cross-app resolution and people-context phase toggles --
                // same persisted-setting pattern as the NLI seams above.
                // Defaults match each function's own in-code default
                // (`resolution::CROSS_APP_RESOLUTION_ENABLED`/
                // `PEOPLE_CONTEXT_ENABLED`'s doc comments) so a fresh
                // install with no setting row yet behaves identically to
                // before either had a UI toggle at all.
                let cross_app = storage.get_string_setting("cross_app_resolution", "on") == "on";
                let people_context = storage.get_string_setting("persona_context", "on") == "on";
                crate::resolution::set_cross_app_resolution_enabled(cross_app);
                crate::resolution::set_people_context_enabled(people_context);
                println!(
                    "[resolution] startup: cross_app={}, people_context={}",
                    if cross_app { "on" } else { "off" },
                    if people_context { "on" } else { "off" }
                );
            }
            // Restore the BYOK OpenAI key the same way -- a persisted
            // setting, not macOS Keychain -- see
            // `openai::resolved_key`'s doc comment.
            {
                let storage = app.state::<Storage>();
                // The hosted session, if the reader has signed in. Loaded
                // before the BYOK keys because it takes precedence: with a
                // session we call the proxy and the local keys are unused.
                let session = storage.get_string_setting(crate::signin::SESSION_TOKEN_SETTING, "");
                let hosted = !session.is_empty();
                crate::backend::set_session_token((!session.is_empty()).then_some(session));
                println!("[reasoning] hosted backend: {hosted}");
                if hosted {
                    // Off the main thread: a network round trip with a
                    // 20 s timeout used to sit here before the first frame
                    // (2026-09-23). The token already set above serves
                    // until the refreshed one lands.
                    let handle = app.handle().clone();
                    std::thread::Builder::new()
                        .name("session-refresh".into())
                        .spawn(move || {
                            crate::signin::refresh_session_blocking(&handle.state::<Storage>());
                            startup_mark("session refreshed (background)");
                        })
                        .expect("failed to spawn the session refresh thread");
                }

                // Bring-your-own-key was removed on 2026-09-21. A key left
                // in the database from before that is not a fallback, it is
                // a trap: one was corrupt ("k-proj-..." -- a lost leading
                // character), and every call it served came back 401 from
                // OpenAI with a message about API keys, on a build whose UI
                // no longer has an API key field to point anyone at.
                // Bring-your-own-key is back, in the
                // Keychain rather than a settings row. Read only when a key
                // was ever saved: a Keychain read on a fresh build can show
                // a prompt, and most installs have no key.
                // With no account the keys are how Jelly thinks, so they
                // are read whether or not this database saved one.
                crate::own_engine::set_app(app.handle());
                if storage.get_bool_setting("own_keys_saved", false) || crate::own_ai::is_on() {
                    crate::own_ai::load_keys(&storage);
                }
                // A to-do their own AI app was doing when Smart Jelly last
                // closed is not left showing as worked on.
                crate::local_runner::recover(&storage, crate::jobs::now_ms());
                // So is an agent's chat on this computer (`local_agents.rs`).
                crate::local_agents::recover(&storage);
                // The old settings row from before 2026-09-21 is still a
                // trap (one was corrupt); it is never read, only cleared.
                if !storage.get_string_setting("openai_api_key", "").is_empty() {
                    storage.set_string_setting("openai_api_key", "");
                    println!("[reasoning] cleared a leftover pre-Keychain key row");
                }
                // The same rule for the old Gemini key: it powered the voice
                // that is gone, and a leftover row is only a trap.
                if !storage.get_string_setting("gemini_api_key", "").is_empty() {
                    storage.set_string_setting("gemini_api_key", "");
                    println!("[voice] cleared a leftover Gemini key");
                }
                crate::persona::set_voice(Some(storage.get_string_setting("jelly_voice", crate::agent::DEFAULT_VOICE)));
                crate::persona::set_local_voice(Some(storage.get_string_setting("jelly_local_voice", "")));
                crate::persona::set_persona(Some(storage.get_string_setting("jelly_persona", "")));
                println!("[voice] jelly speaks with {}", crate::agent::voice_model());
            }
            // Repair deadlines the parser could not read when the task was
            // first extracted -- see `tasks::backfill_deadlines`. Cheap: it
            // touches only rows that named a deadline and never got one.
            // Fold apart-only-by-unread-count conversations back together
            // before anything reads them -- see
            // `Storage::merge_duplicate_conversations`.
            //
            // All of these repairs run on their own thread. They used to
            // run here, on the main thread, before the event loop had
            // painted a single frame -- and `dedupe_open_tasks` makes a
            // model call per candidate pair (dozens on this database), so
            // the window sat as an empty frame for minutes after launch
            // and the job worker, which starts after this block, started
            // just as late (2026-09-23). Nothing here has to finish before
            // the window shows: they are idempotent repairs of old rows,
            // and the storage mutex serialises them with everything else.
            {
                let handle = app.handle().clone();
                std::thread::Builder::new()
                    .name("startup-repairs".into())
                    .spawn(move || {
                        let started = std::time::Instant::now();
                        let storage = handle.state::<Storage>();
                        println!("[conversations] merged {} duplicate thread(s)", storage.merge_duplicate_conversations());
                        // Logged even at zero: "ran and found nothing" and
                        // "never ran" look identical otherwise, and that
                        // difference is exactly what you need when checking
                        // whether a repair actually fired.
                        let dismissed = storage.dedupe_open_tasks();
                        println!("[tasks] dedupe: {dismissed} duplicate(s) dismissed");
                        // A conversation's `is_group` flag is set once and
                        // never reconsidered afterward (by design -- a
                        // confirmed group that later goes quiet should stay
                        // a group). That means a single bad signal, however
                        // it got in, sticks forever with no way to
                        // self-correct. Confirmed live: "Harbour Cafe", a
                        // genuine 1:1 contact, was flagged a group with zero
                        // actual second-person evidence in its own stored
                        // messages. Revalidate every group-flagged thread
                        // against what it actually holds.
                        println!("[conversations] revalidated {} incorrectly-flagged group thread(s)", storage.revalidate_group_flags());
                        crate::tasks::backfill_deadlines(&storage);
                        // Same idea for mentions: a changed relevance rule has
                        // to reach what is already on screen, not just what
                        // arrives next.
                        crate::relevance::backfill_mentions(&storage);
                        println!("[startup] repairs done in {:?}", started.elapsed());
                        if dismissed > 0 {
                            let _ = handle.emit("tasks-changed", ());
                        }
                    })
                    .expect("failed to spawn the startup repairs thread");
            }
            // Manual, one-shot diagnostic -- see
            // `capture::debug_dump_window_candidates`'s doc comment. Never
            // fires in normal use. Triggered by a marker FILE, not an env
            // var -- launching via `open` (so this process is correctly
            // attributed to itself for Accessibility, not to whatever
            // launched a direct exec) does not pass the parent shell's
            // environment through, so an env var would never be seen.
            // A few seconds' delay so the app (and the target app's own
            // AX tree) has settled first.
            if let Ok(target) = std::fs::read_to_string("/tmp/jelly_debug_dump_app.txt") {
                let target = target.trim().to_string();
                // Same reasoning as the marker file itself -- an env var
                // set before `open` never reaches this process, but one
                // set on the process's own environment IS seen by every
                // later `std::env::var` call this process makes.
                std::env::set_var("JELLY_DEBUG_PREFILTER", "1");
                std::thread::spawn(move || {
                    std::thread::sleep(std::time::Duration::from_secs(3));
                    crate::capture::debug_dump_window_candidates(&target);
                });
            }
            // "Hey Jelly", when it is switched on. The supervisor decides
            // moment to moment whether Jelly should be listening; it does
            // nothing at all while the setting is off.
            crate::wake::supervise(app.handle().clone());
            // Load the neural voice before the first answer needs it --
            // a background thread, because the ready handshake includes
            // a multi-second model load that setup must not wait on.

            // Embeddings + vector store must be managed *before* capture
            // might start below -- the capture thread calls
            // `app.state::<VectorStore>()` on its very first iteration, and
            // that panics if nothing has called `app.manage(vector_store)`
            // yet. Loading the model can also take a moment on a cold
            // start (asset provisioning, see `embeddings.rs`), which is
            // exactly why this needs to finish before capture goes live,
            // not run concurrently with it.
            // The cloud model's width, NOT `embeddings::dimension()`. That
            // returns the on-device encoder's 512, and since `VectorStore::open`
            // rebuilds any table whose width disagrees, asking the wrong
            // component for the number made every launch silently drop the
            // 1536-wide index the job worker had just paid to build.
            // The first launch after 2026-12-03 also moves the old
            // unencrypted LanceDB index in, once, in the background
            // (vector_store.rs): an index still filling is not empty.
            startup_mark("opening the vector store");
            let vector_store = crate::rt::block_on(VectorStore::open());
            // An empty index beside a database that believes its events are
            // indexed: the index was lost, replaced, or belonged to another
            // database (staging and production shared one until 2026-10-01).
            // Clear the flags so embedding starts over for THIS index, and
            // queue the last week straight away; older events fill in as a
            // search touches them, the same as everywhere else.
            if !vector_store.importing() && crate::rt::block_on(vector_store.row_count()) == 0 {
                let storage = app.state::<Storage>();
                let forgotten = storage.forget_embeddings();
                if forgotten > 0 {
                    let recent = storage.events_needing_embedding(7, 1_000_000, jobs::now_ms());
                    for id in &recent {
                        storage.enqueue_job(jobs::KIND_EMBED_EVENT, &serde_json::json!({ "event_id": id }), None);
                    }
                    startup_mark(&format!(
                        "vector index was empty: {forgotten} event(s) marked for re-embedding, {} queued now",
                        recent.len()
                    ));
                }
            }
            app.manage(vector_store);
            startup_mark("vector store open");

            // The pipeline worker. Started before capture so the
            // first captured event's `embed_event` job has someone to run
            // it; managed so `stop()` is reachable if ever needed.
            app.manage(crate::meeting_audio::MeetingAudio::new());
            app.manage(jobs::JobWorker::start(app.handle().clone()));
            updater::start(app.handle());
            startup_mark("job worker started");
            // Before any call: someone already set up keeps the help they had.
            meeting_helper::keep_mode_for_existing_users(&app.state::<Storage>());
            // Settings › Features: the four that start
            // off, decided once from what this person used. Before the keys
            // and Dream read their settings.
            user_features::apply_defaults_once(&app.state::<Storage>(), &app_paths::db_dir().join("looks"));
            // Notification Center banners via region OCR -- runs
            // independently of the capture engine but gates on the same
            // guard state, so "observation off" silences it too.
            app.manage(notifications::NotificationWatcher::start(app.handle().clone()));

            let storage = app.state::<Storage>();
            if storage.get_bool_setting("observation_on", true) {
                app.state::<CaptureEngine>().start(app.handle().clone());
            }

            // Launch at login so Jelly is running when the laptop opens -- done
            // once, then remembered, so a user who later turns it off in System
            // Settings isn't overridden on the next launch.
            {
                use tauri_plugin_autostart::ManagerExt;
                // The entry written as "Jellysync AI" points at a build that
                // no longer exists. Replaced by one under the new name, so a
                // reader who had launch at login keeps it.
                if app_paths::remove_legacy_launch_agent() {
                    match app.autolaunch().enable() {
                        Ok(()) => println!("[rename] launch at login moved to the new name"),
                        Err(e) => println!("[rename] couldn't re-register launch at login: {e}"),
                    }
                }
                if storage.get_string_setting("autostart_setup_done", "") != "1" {
                    match app.autolaunch().enable() {
                        Ok(()) => {
                            storage.set_string_setting("autostart_setup_done", "1");
                            println!("[autostart] launch-at-login enabled");
                        }
                        Err(e) => println!("[autostart] couldn't enable launch-at-login: {e}"),
                    }
                }
            }

            // Give the morning briefing when the MACHINE WAKES (the user just
            // opened the laptop and sat down) -- not only at app startup. The
            // briefing's own guards still apply (once/day, >=8am, user active).
            install_wake_briefing(app.handle().clone());

            // Backgrounded and delayed so a large database doesn't add to
            // boot latency -- see `Storage::quick_check`'s doc comment.
            let app_handle = app.handle().clone();
            std::thread::spawn(move || {
                std::thread::sleep(std::time::Duration::from_secs(15));
                app_handle.state::<Storage>().quick_check();
            });

            // The Tasks engine's reminder scheduler -- independent of the
            // capture engine's own running state (an already-tracked task
            // doesn't stop being overdue just because observation is
            // paused/off), so this is its own thread rather than piggy-
            // backing on `capture.rs`'s checkpoint tick the way the
            // extraction *pass* does. `scan_and_remind` itself is cheap
            // when there's nothing due -- one settings read plus one
            // indexed query -- so a 5-minute cadence is plenty for
            // reminder timeliness without being wasteful.
            // Episodes, once at startup as well as on the timer below.
            // Waiting 300 seconds for the first pass means a fresh launch
            // shows an empty Session History for five minutes with no
            // explanation, which reads as broken rather than pending.
            episodes::enqueue_build(app.handle());
            reconcile::enqueue(app.handle());
            profile::enqueue_refresh_if_stale(app.handle());
            procedural::enqueue_if_due(app.handle());
            portrait::enqueue_if_due(app.handle());
            // A first progress pass soon after launch, so a document
            // worked on before the app started shows on its task within a
            // minute rather than after the first five-minute tick.
            {
                let app_handle = app.handle().clone();
                std::thread::spawn(move || {
                    std::thread::sleep(std::time::Duration::from_secs(45));
                    tasks::track_progress(&app_handle);
                });
            }

            // Asking how it went, for what happened away from the Mac.
            checkin::start(app.handle());
            // New clips in the Clips folder, with nothing asked.
            clips_watch::start(app.handle());
            // Cloud coding jobs being followed when the app closed (cloud_coding.rs).
            cloud_coding::resume();
            // Coding jobs no loop is tied to find theirs, once each, a
            // minute after launch (agents.rs `tie_untied_jobs`).
            {
                let tie_app = app.handle().clone();
                std::thread::spawn(move || {
                    std::thread::sleep(std::time::Duration::from_secs(60));
                    agents::tie_untied_jobs(&tie_app);
                });
            }

            // An agent changed (made, stopped, a coding job started or
            // ended): the loops handed to agents settle soon.
            {
                use tauri::Listener;
                let settle_app = app.handle().clone();
                app.handle().listen_any("agents-changed", move |_| loop_settle::soon(&settle_app));
                // Something newly waiting on the person reaches their phone
                // (phone_push.rs).
                for event in ["tasks-changed", "dream-changed", "agents-changed", "checkins-changed"] {
                    let push_app = app.handle().clone();
                    app.handle().listen_any(event, move |_| phone_push::soon(&push_app));
                }
            }

            let app_handle = app.handle().clone();
            let mut settle_ticks: u64 = 0;
            std::thread::spawn(move || loop {
                std::thread::sleep(std::time::Duration::from_secs(300));
                // Every fifteen minutes, loops handed to agents settle even
                // when no agent said anything.
                settle_ticks += 1;
                if settle_ticks % 3 == 0 {
                    loop_settle::enqueue(&app_handle.state::<Storage>(), 0);
                }
                // For the daily usage row: the observing state this tick
                // found (each mark is five minutes of it), and any "can't
                // think right now" episodes since the last tick.
                {
                    let storage = app_handle.state::<Storage>();
                    let state = app_handle.state::<guard::PrivacyGuard>().state().as_str();
                    storage.mark_usage(&format!("observing_{state}"));
                    for _ in 0..usage::take_trouble_episodes() {
                        storage.mark_usage("reasoning_trouble");
                    }
                }
                tasks::scan_and_remind(&app_handle);
                // And a look for the phone even when nothing said it changed.
                phone_push::soon(&app_handle);
                // Once a week, how much the app did -- counts only, see
                // `usage_ping`.
                usage_ping::maybe_send(&app_handle);
                usage_ping::maybe_send_daily(&app_handle);
                // What the admin has switched on and off since last time.
                crate::rt::block_on(features::refresh(app_handle.clone()));
                onboarding::maybe_send_signup_source(&app_handle);
                // Clicks on a paid plan made offline or before sign-in.
                plan_interest::maybe_send(&app_handle);
                // Same-person checks the background confirmed (never run
                // under the database lock; see `resolution::same_person_cached`).
                let merged = resolution::apply_pending_merges(&app_handle.state::<Storage>());
                if merged > 0 {
                    println!("[resolution] merged {merged} contact(s) found to be the same person");
                }
                // Jelly on iMessage: the sealed tables up, every fifteen
                // minutes while linked and the cloud switch is on.
                line::tick(&app_handle);
                // Work that failed earlier gets another run by itself.
                jobs::revive_failed(&app_handle);
                // Promises made on a call just ended, into Open Loops.
                meeting_loops::scan(&app_handle);
                // A booked call's time has passed: read the story with
                // that person (did it happen? what is next?).
                situation::tick(&app_handle.state::<Storage>());
                // A birthday or anniversary tomorrow becomes a loop today.
                remembered_dates::scan(&app_handle);
                // Work in progress on open tasks, from captures since the
                // last pass -- see `Storage::track_progress` for the
                // signal ladder and what it may close on its own.
                tasks::track_progress(&app_handle);
                // Once: pages from the last month against the open tasks
                // (the done-on-screen judge, 2026-11-09).
                tasks::backfill_screen_once(&app_handle);
                // Which open tasks are software work. Read by the To-do
                // view now (the "i" on a coding task and the offer to
                // watch commits), so it runs whether or not the hand-off
                // button does. One batched call per new set of tasks.
                let newly_dev = dev_export::classify_open(&app_handle.state::<Storage>());
                // A task recorded after the commit that did it: the
                // forward sweep below never sees that commit, so each
                // new coding task looks back through recent history once.
                for (id, description) in &newly_dev {
                    if git_watch::look_back_for(&app_handle.state::<Storage>(), id, description) {
                        let _ = app_handle.emit("tasks-changed", ());
                    }
                }
                // A look back the model could not answer is asked again.
                if git_watch::retry_look_backs(&app_handle.state::<Storage>()) > 0 {
                    let _ = app_handle.emit("tasks-changed", ());
                }
                // Once a day, loops an agent made a code change for are
                // looked back for again.
                if git_watch::daily_recheck(&app_handle.state::<Storage>()) > 0 {
                    let _ = app_handle.emit("tasks-changed", ());
                }
                if git_watch::second_look(&app_handle.state::<Storage>()) > 0 {
                    let _ = app_handle.emit("tasks-changed", ());
                }
                // Commits the reader made since the last look, judged
                // against their open tasks -- see `git_watch`. Proposes,
                // never closes, and reads nothing until the reader has
                // said yes to it.
                // Once: what was read from banking before banking was
                // enforced (2026-10-05) goes -- see `guard::sweep_never_read` (banking and crypto).
                guard::sweep_never_read(&app_handle);
                // LinkedIn posts stored with the author's header as their
                // first words (fixed 2026-10-07) go, to be read again whole.
                let swept = social::sweep_linkedin_header_leak(&app_handle.state::<Storage>());
                if swept > 0 {
                    println!("[social] removed {swept} LinkedIn posts stored with their header in the text");
                }
                if git_watch::sweep(&app_handle.state::<Storage>()) > 0 {
                    let _ = app_handle.emit("tasks-changed", ());
                }
                if git_watch::backfill_advances_once(&app_handle.state::<Storage>()) > 0 {
                    let _ = app_handle.emit("tasks-changed", ());
                }
                // A coding agent ticking a task off in an exported file is
                // the other half of `dev_export` -- see its `sweep`. Held
                // with the button it feeds (`SHOW_SEND_TO_AGENT` in
                // Tasks.tsx): a sweep of three
                // folders every five minutes for files nothing can create.
                if SEND_TO_AGENT_ENABLED {
                    if dev_export::sweep(&app_handle.state::<Storage>()) > 0 {
                        let _ = app_handle.emit("tasks-changed", ());
                    }
                }
                // "Join the meeting" is settled by attending it, and
                // nothing is ever said that resolution could read. Runs
                // here as well as at the call's end so tasks already open
                // when this shipped are picked up -- deterministic and
                // free (two indexed reads, no model call) when there is
                // nothing to match. See `resolve_tasks_from_meetings`.
                if !app_handle.state::<Storage>().resolve_tasks_from_meetings().is_empty() {
                    let _ = app_handle.emit("tasks-changed", ());
                }
                // One-time cleanup per contact; a no-op once the list is
                // settled, since it only reads rows still `unresolved`.
                tasks::classify_people_kinds(&app_handle);
                // What Jelly keeps an eye on: picked once a
                // day from the person's habits; the morning's numbers are read
                // back before the brief, which shows them under Overnight.
                watches::tick(&app_handle, &app_handle.state::<Storage>(), jobs::now_ms());
                vocab::daily(&app_handle.state::<Storage>());
                // Jelly's drafts against what was sent: their edits teach it
                // how they write (`your_voice.rs`).
                your_voice::tick(&app_handle.state::<Storage>());
                commands::maybe_morning_briefing(&app_handle);
                // Today's next meeting, told about unasked: who, when, the
                // web on the people, what to raise (`meeting_brief.rs`).
                meeting_brief::tick(&app_handle);
                // An agent hears about a call with someone it worked on.
                agent_watch::meetings_tick(&app_handle);
                crate::dream::tick(&app_handle);
                // A coding job's end the server has not heard is told again.
                crate::coding::resend_ended();
                // What Jelly gets ready unasked: late promises, clashing invites.
                // A card a pass for the people the reader talks to now.
                person_card::tick(&app_handle);
                initiative::tick(&app_handle);
                // What came of what the briefing said -- see `briefing.rs`.
                briefing::record_outcomes(&app_handle.state::<Storage>(), jobs::now_ms());
                // Mail triage (v9) stage 2: same cadence, same
                // cheap-when-idle reasoning as `scan_and_remind` above --
                // see `mail::sweep_mail_retention`'s own doc comment.
                mail::sweep_mail_retention(&app_handle);
                mail::reclassify_after_rule_change(&app_handle.state::<Storage>());
                // Phase 3.1: a no-op once each person's fact values have
                // been clustered -- see the function's own doc comment.
                tasks::canonicalise_person_facts(&app_handle);
                // Keeps the morning briefing's expiry and ranking working
                // for anything the digest left unlabelled.
                tasks::classify_world_statuses(&app_handle);
                // Free and unambiguous: same name, different kind.
                tasks::tidy_world_entities(&app_handle);
                // Folds settled sessions into episodes. Queued rather than
                // run here so it retries through the job system on a model
                // failure, and so one slow synthesis cannot hold up the
                // rest of this tick.
                episodes::enqueue_build(&app_handle);
                // Feeds what episodes and meetings learned into the world
                // model before the profile is rewritten from it.
                reconcile::enqueue(&app_handle);
                // A no-op while the cached profile is under six hours old.
                profile::enqueue_refresh_if_stale(&app_handle);
                // A no-op while the last pass is under twelve hours old.
                procedural::enqueue_if_due(&app_handle);
                // Once a day: the measured shape of their days, reasoned.
                portrait::enqueue_if_due(&app_handle);
                tasks::extract_edges_from_summaries(&app_handle);
                // And from meetings, which is where relationships are
                // actually stated rather than concluded.
                tasks::extract_edges_from_meetings(&app_handle);
                // Stage 1: stop the queue becoming a log. It reached
                // 632,520 completed rows -- 52.6 MB -- before anything
                // collected them.
                let storage = app_handle.state::<Storage>();
                let purged = storage.purge_done_jobs(500);
                if purged > 0 {
                    println!("[jobs] purged {purged} completed job(s)");
                    // Deleting rows leaves the full-text index holding the
                    // segments they occupied. Merging is what actually
                    // returns the space -- see `optimize_fts`.
                    let _ = storage.optimize_fts();
                }
                // Stage 2: compress older captures, a slice at a time so a
                // pass never blocks the shared connection for long.
                //
                // Under budget pressure the window shortens rather than
                // anything being deleted: compressing more of the corpus
                // is lossless, and is the first thing to try when space
                // runs short. Deletion stays a decision the reader makes.
                let band = storage.pressure_band();
                let window = match band {
                    "over" => 1 * 24 * 3_600_000,
                    "near" => 2 * 24 * 3_600_000,
                    _ => crate::storage::COMPRESS_AFTER_MS,
                };
                if band != "fine" {
                    println!("[storage] budget {band}: compressing anything older than {} day(s)", window / 86_400_000);
                }
                let (rows, saved) = storage.compress_old_events(window, 300);
                if rows > 0 {
                    println!("[storage] compressed {rows} event(s), saved {:.1} MB", saved as f64 / 1e6);
                }
                // Stage 3: keep the semantic layer findable.
                // Stage 3: consolidate finished days, then index what
                // that produced.
                tasks::consolidate_old_sessions(&app_handle);
                tasks::embed_semantic_layer(&app_handle);
            });

            // The voice overlay's window -- built once at startup, hidden,
            // and toggled by `OVERLAY_HOTKEY` from then on (see
            // `toggle_overlay`) rather than created/destroyed per
            // activation. Borderless, floating above
            // everything, tucked into the top-right corner. Tall enough to
            // hold a real multi-turn conversation (the product decision
            // this overlay was scoped around) with room to scroll, not
            // just a single search-bar strip.
            //
            // `.visible_on_all_workspaces(true)` is the fix for a real bug
            // found live: without it, a Tauri window is only associated
            // with whichever macOS Space it was created on (here, whatever
            // Space the main app window happened to be on at startup) --
            // the hotkey would show the overlay only when that same Space
            // was active, not as a true system-wide overlay reachable from
            // any desktop or full-screened app, which defeats the point of
            // a global hotkey entirely.
            // A query string, regenerated fresh on every process launch, is
            // appended to the overlay's URL -- real bug found live: WKWebView
            // persists a disk cache of page content across separate app
            // launches, keyed by URL. `overlay.html` itself isn't
            // content-hashed (only the JS/CSS files *inside* it are, via
            // Vite), so a rebuilt app could still have its overlay window
            // silently served the *previous* build's cached HTML/JS/CSS from
            // disk -- a real, invisible-from-the-code staleness bug, not a
            // logic bug in the overlay itself. Forcing a new URL every launch
            // guarantees a cache miss, at the cost of never caching between
            // launches -- a fine trade for a small local single-page window.
            let cache_bust = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_millis())
                .unwrap_or(0);
            let overlay = tauri::WebviewWindowBuilder::new(
                app,
                "overlay",
                tauri::WebviewUrl::App(format!("overlay.html?v={cache_bust}").into()),
            )
            .title("Jelly")
            .inner_size(OVERLAY_WIDTH, OVERLAY_MIN_HEIGHT)
            .resizable(false)
            .decorations(false)
            .transparent(true)
            .always_on_top(true)
            .visible_on_all_workspaces(true)
            .skip_taskbar(true)
            .visible(false)
            .build()
            .expect("failed to build the voice overlay window");
            // Positioned by `notch::install` below, once the screen has
            // been measured -- it hangs from the notch, not a corner.
            convert_to_nonactivating_panel(&overlay);
            frost(&overlay, 20.0);

            // Mail triage (v9) stage 3: the menu-bar popover -- built once
            // here, same "build hidden, toggle later" shape as the voice
            // overlay just above (including the cache-busting query string,
            // for the same WKWebView disk-cache reason), just anchored
            // under the tray icon (`popover_position_for_tray`) instead of
            // a fixed screen corner.
            build_popover(app.handle()).expect("failed to build the popover window");

            // Quick ask (⌥Space): a text window over any app, built hidden
            // like the popover and shown by `toggle_quick_ask`.
            let quickask = tauri::WebviewWindowBuilder::new(
                app,
                "quickask",
                tauri::WebviewUrl::App(format!("quickask.html?v={cache_bust}").into()),
            )
            .title("Ask Jelly")
            .inner_size(QUICK_ASK_WIDTH, QUICK_ASK_HEIGHT)
            .resizable(false)
            .decorations(false)
            .transparent(true)
            .always_on_top(true)
            .visible_on_all_workspaces(true)
            .skip_taskbar(true)
            .visible(false)
            .build()
            .expect("failed to build the quick ask window");
            convert_to_nonactivating_panel(&quickask);
            allow_typing(&quickask);

            // The sticky note (`show_sticky`): a help card asked for out
            // loud. Same build-hidden, present-later shape as the two above.
            let sticky = tauri::WebviewWindowBuilder::new(
                app,
                "sticky",
                tauri::WebviewUrl::App(format!("sticky.html?v={cache_bust}").into()),
            )
            .title("Jelly's plan")
            .inner_size(STICKY_WIDTH, STICKY_HEIGHT)
            .resizable(false)
            .decorations(false)
            .transparent(true)
            .always_on_top(true)
            .visible_on_all_workspaces(true)
            .skip_taskbar(true)
            .visible(false)
            .build()
            .expect("failed to build the sticky window");
            convert_to_nonactivating_panel(&sticky);
            frost(&sticky, 16.0);

            // The meeting helper's card (`show_card`): one translucent
            // panel, bottom-right, over whatever the call is in. Same
            // build-hidden, present-later shape as the sticky note.
            let card = tauri::WebviewWindowBuilder::new(
                app,
                "card",
                tauri::WebviewUrl::App(format!("card.html?v={cache_bust}").into()),
            )
            .title("Jelly")
            .inner_size(CARD_WIDTH, CARD_HEIGHT)
            .resizable(false)
            .decorations(false)
            .transparent(true)
            .always_on_top(true)
            .visible_on_all_workspaces(true)
            .skip_taskbar(true)
            .focused(false)
            .visible(false)
            .build()
            .expect("failed to build the helper card window");
            convert_to_nonactivating_panel(&card);
            frost(&card, 18.0);
            // The card has a question box (live answers, 2026-09-30), so it
            // must be able to take the keyboard -- but only when the reader
            // clicks into it. `show_card` presents it without making it
            // key, so a card arriving mid-call never takes the keyboard
            // from whatever the reader is typing in.
            allow_typing(&card);

            // Look and explain: one clear layer over the
            // main screen, hidden until ⌥A is held, ignoring the mouse
            // except while circling or over its card.
            let look = tauri::WebviewWindowBuilder::new(
                app,
                look::WINDOW_LABEL,
                tauri::WebviewUrl::App(format!("look.html?v={cache_bust}").into()),
            )
            .title("Jelly look")
            // The board's × and the 3D model take the first click; without
            // this the click only "focused" the layer and nothing closed
            // (could not dismiss the board).
            .accept_first_mouse(true)
            .inner_size(1440.0, 900.0)
            .resizable(false)
            .decorations(false)
            .transparent(true)
            .always_on_top(true)
            .visible_on_all_workspaces(true)
            .skip_taskbar(true)
            .focused(false)
            .visible(false)
            .build()
            .expect("failed to build the look window");
            convert_to_nonactivating_panel(&look);
            look::install(app.handle());
            look::demo_if_asked(app.handle());

            // The notch status surface (see `notch.rs`): built hidden with
            // a placeholder size, then measured, positioned and shown by
            // `notch::install` once it is a real non-activating panel. Same
            // cache-busting query string as the two windows above.
            let notch = tauri::WebviewWindowBuilder::new(
                app,
                notch::WINDOW_LABEL,
                tauri::WebviewUrl::App(format!("notch.html?v={cache_bust}").into()),
            )
            .title("Jelly status")
            .inner_size(200.0, 60.0)
            .resizable(false)
            .decorations(false)
            .transparent(true)
            .always_on_top(true)
            .visible_on_all_workspaces(true)
            .skip_taskbar(true)
            .focused(false)
            .visible(false)
            .build()
            .expect("failed to build the notch status window");
            convert_to_nonactivating_panel(&notch);
            notch::install(app.handle().clone());
            // "Hide Jelly Assisted Messages for Others": the card and the
            // notch kept out of screen shares and recordings, per setting.
            meeting_assist::apply_privacy(app.handle());

            // The reader's own chord, if they picked one. Applied here
            // rather than at plugin-build time because the database is
            // not open until now -- the default is registered first so
            // there is never a moment with no way in, and a stored chord
            // that can no longer be registered (another app took it since)
            // leaves the default in place and says so.
            {
                // Tapping ⌘⌥ together, for readers who would rather not
                // learn a chord at all. Watched always, acted on only when
                // switched on -- starting and stopping an event monitor
                // per setting change is more moving parts than a bool.
                // On unless the reader turned it off (2026-10-06): the
                // switch was gone from Settings since 29 Sep, so for anyone
                // set up after that the tap simply never worked.
                modifier_chord::set_enabled(
                    app.state::<Storage>().get_bool_setting("tap_cmd_opt", true),
                );
                modifier_chord::set_ask_tap(app.state::<Storage>().get_string_setting("ask_key_mode", "tap_or_hold") != "hold");
                modifier_chord::watch(app.handle().clone());

                // One key per feature: Ask Jelly
                // is held ⌘⌥ (modifier_chord.rs), or the Talk button. ⌥A,
                // registered by the plugin above, is let go here, and so is
                // any chord an old picker stored.
                if let Err(e) = set_overlay_hotkey(&app.handle().clone(), "") {
                    println!("[hotkey] could not let go of {OVERLAY_HOTKEY}: {e}");
                }
                // ⌥Space for quick ask, unless the reader made it the
                // overlay's chord, or another app (ChatGPT's own quick ask
                // uses it) already holds it. After the reader's own chord
                // is restored, not before: claimed first, it made a stored
                // ⌥Space choice fail and fall back to ⌥A (0.1.16).
                {
                    use tauri_plugin_global_shortcut::GlobalShortcutExt;
                    if overlay_hotkey() != meeting_assist::HELP_NOW_HOTKEY {
                        match app.global_shortcut().register(meeting_assist::HELP_NOW_HOTKEY) {
                            Ok(()) => {
                                QUICK_ASK_HELD.store(true, std::sync::atomic::Ordering::SeqCst);
                                println!("[hotkey] quick ask is on \u{2325}Space");
                            }
                            Err(e) => println!("[hotkey] quick ask could not take \u{2325}Space ({e}) -- another app holds it"),
                        }
                    }
                }
            }
            startup_mark("setup ends");
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            updater::update_status,
            updater::restart_to_update,
            updater::check_for_updates,
            updater::install_update,
            updater::set_update_auto,
            commands::open_voice_overlay,
            commands::get_notch_mode,
            commands::set_notch_mode,
            commands::get_notch_layout,
            commands::get_user_name,
            commands::open_main_view,
            commands::hide_quick_ask,
            commands::open_chat_in_main,
            meeting_brief::meeting_brief_for,
            initiative::ready_list,
            initiative::ready_for_chat,
            initiative::ready_later,
            initiative::ready_dismiss,
            offers::answer_offer,
            offers::offer_done,
            offers::offer_decided,
            agent_watch::agent_follows,
            agents::agent_unread,
            agent_watch::agent_set_follows,
            offers::ready_later_until,
            offers::meeting_notes_offer,
            offers::meeting_prep_offer,
            offers::ask_in_main,
            meeting_brief::meeting_briefs_unseen,
            checkin::list_checkins,
            checkin::checkin_happened,
            checkin::checkin_understand,
            checkin::checkin_apply,
            checkin::checkin_answer,
            checkin::checkin_undo,
            checkin::list_checkins_open,
            checkin::checkin_later,
            checkin::list_sweep,
            checkin::open_inbox,
            notes_export::copy_meeting_note_markdown,
            notes_export::export_meeting_note,
            notes_export::export_all_meeting_notes,
            meeting_brief::mark_meeting_brief_seen,
            meeting_brief::open_meeting_prep_in_main,
            commands::set_notch_hit_rect,
            commands::set_user_name,
            commands::get_wake_word_enabled,
            commands::get_model_usage,
            commands::get_last_reasoning_backend,
            commands::seed_recent_embeddings,
            commands::reasoning_trouble,
            commands::failed_job_count,
            commands::retry_failed_jobs,
            signin::sign_in_with_google,
            signin::signed_in_as,
            signin::plan_status,
            signin::redeem_invite,
            dock::show_main_window,
            dock::quit_app,
            signin::plan_prices,
            signin::billing_link,
            signin::billing_change,
            tour::tour_notch,
            tour::tour_card,
            tour::tour_hide_card,
            tour::tour_inbox,
            tour::tour_loop_create,
            tour::tour_loop_close,
            tour::tour_note_create,
            tour::tour_cleanup,
            signin::my_invites,
            signin::sign_out,
            commands::build_environment,
            commands::get_jelly_voice,
            commands::set_jelly_voice,
            commands::get_jelly_local_voice,
            commands::set_jelly_local_voice,
            commands::get_jelly_persona,
            commands::get_briefing_schedule,
            commands::set_briefing_schedule,
            commands::get_launch_at_login,
            commands::set_launch_at_login,
            commands::save_about_you,
            commands::set_signup_source,
            commands::record_plan_interest,
            set_onboarding_window,
            log_from_page,
            features::get_features,
            line::line_status,
            line::line_socket_open,
            line::line_link,
            line::line_unlink,
            line::line_set_cloud,
            line::line_sync_now,
            cloud_copy::cloud_copy_status,
            cloud_copy::cloud_copy_contents,
            cloud_copy::cloud_copy_set,
            cloud_copy::cloud_copy_sync_now,
            cloud_copy::cloud_copy_delete,
            line::line_thread,
            line::line_sign_out,
            line::line_stop_task,
            line::line_add_card,
            line::line_remove_card,
            line::line_watch,
            line::line_tasks,
            line::line_current_task,
            agents::agents_list,
            agents::agent_default_id,
            agents::agent_create,
            agents::agent_update,
            agents::agent_forget,
            agents::agent_send,
            agents::agent_hello,
            agents::agent_form_submit,
            agents::agent_shot,
            commands::open_agent_in_main,
            commands::open_loop_in_main,
            agent_browser::agent_connected_sites,
            agent_browser::agent_connect_site,
            coding::coding_status,
            connectors::connectors_list,
            connectors::connector_add,
            connectors::connector_connect,
            connectors::connector_connect_offered,
            connectors::connector_remove,
            connectors::connector_set_perm,
            connectors::connector_add_hosted,
            connectors::connector_set_agents,
            coding::coding_add_folder,
            coding::coding_push_check,
            coding::coding_publish_base,
            coding::coding_job_loop,
            coding::coding_present,
            coding::coding_loop_change,
            coding::coding_job_act,
            coding_setup::coding_setup_get,
            coding_place::coding_view,
            coding_place::coding_view_refresh,
            coding_place::coding_tick,
            coding_place::coding_coder_set,
            coding_place::coding_reach_retry,
            coding_place::coding_job_place,
            coding_place::coding_pending,
            coding_place::coding_pending_continue,
            coding_place::coding_pending_not_now,
            job_trust::coding_plan_answer,
            job_trust::coding_plan_decline,
            job_trust::coding_plan,
            final_step::task_final_step,
            cloud_coding::coding_cloud_connect_start,
            cloud_coding::coding_cloud_connect_poll,
            cloud_coding::coding_cloud_save_key,
            cloud_coding::coding_cloud_set_env,
            cloud_coding::coding_cloud_disconnect,
            cloud_coding::coding_cloud_repos,
            coding::coding_remove_folder,
            coding::agent_code,
            coding::agent_code_action,
            coding::coding_open_url,
            dream::dream_settings_get,
            user_features::open_loops_enabled,
            user_features::set_open_loops_enabled,
            user_features::look_switches,
            user_features::set_look_switch,
            user_features::pre_meeting_notes_enabled,
            user_features::set_pre_meeting_notes_enabled,
            dream::dream_settings_set,
            watches::list_watches,
            vocab::your_words,
            your_voice::your_writing,
            your_voice::set_writing_on,
            your_voice::remove_writing_lesson,
            your_voice::add_writing_avoid,
            vocab::add_your_word,
            vocab::set_your_word,
            vocab::set_words_learning,
            watches::watch_card,
            watches::watch_signin,
            watches::watch_card_dismiss,
            watches::set_watch_enabled,
            watches::add_watch,
            watches::decline_watch,
            dream::dream_report,
            loop_owner::loop_states,
            phone::work_card_act,
            coding::coding_job_state,
            loop_owner::loop_chat,
            dream::dream_history,
            dream::dream_start,
            look::look_circled,
            look::look_card_rect,
            look::look_close,
            look::look_scene_status,
            look::look_scene_snapshot,
            look::look_ask_part,
            look::look_log,
            dream::dream_mark_seen,
            dream::dream_dismiss,
            dream::dream_run_now,
            dream::dream_loop_verdict,
            dream::dream_work_for,
            dream::dream_make_agent_for,
            dream_work::dream_work,
            dream_work::dream_skill,
            agent_browser::agent_screen_start,
            agent_browser::agent_screen_stop,
            agent_browser::agent_screen_input,
            agents::agent_turns,
            agents::agent_turns_cached,
            agent_browser::agent_disconnect_site,
            agent_browser::agent_google_accounts,
            agents::agent_viewing,
            agents::agent_status,
            agents::agent_routines,
            agents::agent_routine_set,
            agents::agent_routine_delete,
            agents::agent_routine_runs,
            agents::agent_routine_run,
            agents::agent_stop_job,
            agents::agent_refresh_task,
            agents::agent_pause,
            agents::agent_resume,
            agents::agent_take_control,
            agents::agent_hand_back,
            agents::agent_watch_url,
            agents::agent_library,
            agents::agent_library_file,
            agents::agent_library_save,
            skills_view::skills_all,
            skills_view::skills_of_agent,
            skills_view::skill_text,
            skills_view::skills_export_all,
            skills_view::skill_export,
            bring_in::bring_in_view,
            bring_in::bring_in_now,
            agents::agent_library_add_text,
            agents::agent_library_add_file,
            agents::agent_library_add_path,
            agents::agent_library_remove,
            agents::agent_sign_out,
            agents::agent_current_task,
            onboarding::list_persona_presets,
            features::refresh_features,
            commands::set_jelly_persona,
            commands::preview_jelly_voice,
            commands::list_jelly_voices,
            commands::agent_start,
            commands::agent_stop,
            commands::agent_active,
            commands::list_system_voices,
            commands::get_cross_app_resolution_enabled,
            commands::set_cross_app_resolution_enabled,
            commands::get_people_context_enabled,
            commands::set_people_context_enabled,
            commands::get_people_for_review,
            commands::confirm_person_relation,
            commands::confirm_person_fact,
            commands::reject_person_fact,
            commands::merge_people,
            commands::split_person_alias,
            commands::forget_person,
            commands::forget_preview,
            commands::forget_apply,
            commands::list_procedures,
            commands::confirm_procedure,
            commands::reject_procedure,
            commands::edit_procedure,
            commands::teach_procedure,
            commands::learn_procedures_now,
            commands::get_portrait,
            commands::confirm_trait,
            commands::reject_trait,
            commands::refresh_portrait_now,
            commands::x_summary,
            commands::x_posts,
            commands::start_collection,
            commands::stop_collection,
            commands::list_collections,
            commands::collection_posts,
            commands::delete_collection,
            commands::forget_x_posts,
            commands::x_posting_guide,
            commands::draft_groups,
            commands::edit_draft,
            commands::delete_draft,
            commands::draft_checks,
            commands::assist_draft,
            commands::save_words,
            commands::draft_topics,
            commands::write_drafts,
            commands::recent_drafts,
            commands::mark_draft_posted,
            commands::my_x_posts,
            commands::skill_detail,
            commands::save_skill_section,
            commands::open_skill_folder,
            commands::list_skills,
            commands::compile_skill,
            commands::read_skill,
            commands::delete_skill,
            commands::task_progress,
            commands::progress_not_yet,
            commands::progress_not_this,
            commands::relearn_recent_conversations,
            commands::ask_routed,
            commands::start_chat,
            commands::list_chats,
            commands::send_chat,
            commands::stop_chat,
            commands::rate_answer,
            commands::screen_now,
            commands::delete_chat,
            commands::rename_chat,
            commands::get_world_entities,
            commands::open_privacy_settings,
            commands::get_memory_graph,
            commands::get_meeting_audio,
            commands::probe_system_audio,
            commands::helper_state,
            commands::set_meeting_helper_mode,
            commands::get_meeting_assist_settings,
            commands::meeting_assist_action,
            commands::meeting_assist_ask,
            commands::helper_show_next,
            resize_card,
            commands::set_meeting_assist_settings,
            commands::helper_set_agenda,
            commands::helper_toggle_quiet,
            commands::helper_dismiss_for_call,
            commands::frontend_ready,
            commands::upcoming_meetings,
            commands::pre_meeting_notes,
            commands::answer_prep_question,
            commands::skip_prep_question,
            commands::drop_prediction,
            commands::add_prediction,
            commands::rebuild_meeting_prep,
            commands::set_prep_participants,
            commands::set_meeting_audio,
            commands::set_meeting_notes_auto,
            commands::accept_meeting_notes,
            commands::decline_meeting_notes,
            commands::stop_meeting_notes,
            commands::start_notes_here,
            commands::list_egress,
            commands::egress_body,
            commands::egress_today,
            commands::model_answers_status,
            commands::clear_model_answers,
            commands::export_training_data,
            commands::export_replay_prompts,
            own_ai::account_mode,
            own_ai::use_own_ai,
            own_ai::use_our_servers,
            own_ai::leave_own_ai,
            email_updates::email_updates_due,
            email_updates::email_updates_dismiss,
            email_updates::email_updates_subscribe,
            carry_on::carry_on_check,
            carry_on::carry_on_start,
            carry_on::carry_on_summary,
            carry_on::carry_on_seen,
            carry_on::moved_away,
            carry_from_pro::pro_carry_check,
            try_pro::try_pro_due,
            try_pro::try_pro_shown,
            own_engine::own_ai_engines,
            own_engine::set_own_ai_engine,
            own_engine::own_ai_options,
            own_engine::set_own_ai_options,
            own_engine::own_ai_limit,
            own_engine::ai_accounts,
            own_engine::ai_account_use,
            own_engine::ai_thinking,
            own_engine::ai_account_options,
            own_engine::set_ai_account_options,
            local_runner::local_run_start,
            local_runner::local_run_stop,
            local_runner::local_run_status,
            commands::own_keys_status,
            commands::set_own_openai_key,
            commands::clear_own_openai_key,
            commands::set_own_deepgram_key,
            commands::clear_own_deepgram_key,
            commands::set_own_model,
            commands::set_prefer_relay,
            commands::known_apps,
            commands::get_observe_only_listed,
            commands::reading_choice,
            commands::reading_now,
            commands::read_this_now,
            commands::read_this_always,
            commands::set_reading_choice,
            commands::set_read_new_sites,
            commands::set_read_all_apps,
            commands::set_observe_only_listed,
            commands::list_meeting_notes,
            commands::list_jelly_notes,
            commands::protected_report,
            commands::delete_jelly_note,
            commands::update_jelly_note,
            commands::write_jelly_note,
            note_change::change_note,
            note_change::note_turns,
            note_change::type_note_into_app,
            commands::helper_history,
            commands::show_notice,
            commands::get_ask_key_mode,
            commands::set_ask_key_mode,
            commands::tour_say,
            commands::tour_closed,
            commands::get_tap_chord,
            commands::set_tap_chord,
            commands::get_git_watch,
            commands::set_git_watch,
            commands::get_usage_ping,
            commands::set_usage_ping,
            commands::usage_ping_preview,
            commands::record_screen_view,
            commands::get_overlay_hotkey,
            commands::set_overlay_hotkey,
            commands::send_task_to_agent,
            commands::get_live_transcript,
            commands::summarise_meeting,
            commands::save_meeting_my_notes,
            commands::probe_transcription,
            commands::probe_languages,
            commands::get_cloud_transcription,
            commands::set_cloud_transcription,
            commands::test_morning_briefing,
            commands::get_capture_sources,
            commands::get_mcp_status,
            commands::set_mcp_enabled,
            commands::mcp_clients,
            commands::connect_mcp_client,
            commands::reopen_mcp_client,
            commands::disconnect_mcp_client,
            agent_apps::agent_apps_list,
            agent_apps::agent_app_connect,
            agent_apps::agent_app_disconnect,
            agent_apps::agent_app_reopen,
            agent_apps::agent_app_detail,
            agent_apps::agent_app_set_perm,
            agent_apps::task_assignee,
            agent_apps::task_assign,
            credit_usage::credit_usage,
            credit_usage::credit_usage_csv,
            credit_usage::credit_usage_last,
            logins::logins_list,
            logins::login_add,
            logins::login_remove,
            logins::password_managers,
            logins::password_manager_connect,
            logins::password_manager_disconnect,
            phone::phone_pair,
            phone::phone_devices,
            phone::phone_revoke,
            phone::phone_waiting,
            phone::phone_check_code,
            phone::phone_confirm,
            phone::phone_pair_cancel,
            // Settings › Your devices, and adding this computer.
            account_sync::devices_list,
            account_sync::pair_begin,
            account_sync::pair_check,
            account_sync::pair_skip,
            account_sync::pair_requests,
            account_sync::pair_give,
            account_sync::pair_refuse,
            account_sync::sync_progress,
            phone::phone_revoke_all,
            google_sync::google_status,
            calendly::calendly_status,
            calendly::connect_calendly,
            calendly::sync_calendly_now,
            calendly::disconnect_calendly,
            import::import_memory_text,
            import::import_memory_file,
            import::import_choose_file,
            brought::find_todos_in_text,
            brought::find_first_todos,
            brought::first_todos_on_screen,
            brought::first_todos_stop,
            brought::first_todo_draft,
            notes_read::allow_reading_notes,
            first_chat::first_chat_state,
            first_chat::first_chat_hide,
            first_chat::first_chat_said,
            supermemory::supermemory_status,
            supermemory::connect_supermemory,
            supermemory::sync_supermemory_now,
            supermemory::set_supermemory_copy,
            supermemory::disconnect_supermemory,
            edits::edits_status,
            edits::connect_edits,
            edits::disconnect_edits,
            edits::set_edits_auto_open,
            edits::reveal_edits_clips,
            edits::edits_bring_in,
            edits::edits_choose_clips,
            edits::open_edits,
            edits_style::edits_style,
            edits_style::edits_study_start,
            edits_style::edits_study_stop,
            home::home_feed,
            home::diary_ahead,
            actions::pending_actions,
            actions::confirm_action,
            actions::cancel_action,
            actions::edit_action,
            google_sync::connect_google,
            google_sync::sync_google_now,
            google_sync::disconnect_google,
            commands::export_to_apple_notes,
            commands::get_export_policy,
            commands::set_export_policy,
            commands::preview_export,
            commands::set_app_excluded,
            commands::forget_world_entity,
            commands::set_wake_word_enabled,
            commands::speak_answer,
            commands::speak_continuous,
            commands::stop_speaking,
            commands::check_accessibility,
            commands::request_accessibility,
            commands::allow_accessibility,
            commands::check_screen_recording,
            commands::allow_screen_recording,
            commands::check_apple_notes_access,
            commands::request_apple_notes_access,
            commands::check_microphone,
            commands::request_microphone,
            commands::check_speech_recognition,
            commands::request_speech_recognition,
            commands::check_voice_available,
            commands::start_voice_listening,
            commands::listen_again,
            commands::stop_voice_listening,
            hide_overlay,
            present_overlay,
            resize_overlay,
            commands::ask_jelly_in_session,
            commands::clean_voice_transcript,
            commands::get_first_run_complete,
            commands::reset_first_run,
            commands::get_intelligence_track,
            commands::set_intelligence_track,
            commands::get_local_intelligence_interest,
            commands::set_local_intelligence_interest,
            commands::set_first_run_complete,
            commands::get_onboarding_step,
            commands::set_onboarding_step,
            commands::get_observation_state,
            commands::set_observation_state,
            commands::list_instructions,
            commands::add_instruction,
            commands::remove_instruction,
            commands::get_dashboard_stats,
            commands::list_sessions,
            commands::list_episodes,
            commands::list_workstreams,
            commands::workstream_detail,
            commands::stale_facts,
            commands::get_profile,
            commands::refresh_profile,
            commands::world_entity_history,
            commands::correct_world_entity,
            memory_edit::edit_profile_section,
            memory_edit::add_memory_person,
            memory_edit::edit_memory_person,
            memory_edit::add_memory_entity,
            memory_edit::edit_memory_entity,
            memory_edit::add_memory_workstream,
            memory_edit::edit_memory_workstream,
            memory_edit::edit_memory_episode,
            memory_edit::edit_trait,
            memory_edit::memory_written_marks,
            memory_edit::export_memory,
            commands::episodes_pending,
            commands::get_episode_turns,
            commands::day_narrative,
            commands::get_guard_state,
            commands::pause_observation,
            commands::resume_observation,
            commands::blind_now,
            commands::list_blind_events,
            commands::list_events,
            commands::hybrid_search,
            commands::ask_jelly,
            commands::get_session_turns,
            commands::get_event_driven_capture_enabled,
            commands::set_event_driven_capture_enabled,
            commands::get_retention_days,
            commands::set_retention_days,
            commands::get_reminder_lead_minutes,
            commands::set_reminder_lead_minutes,
            commands::get_auto_purge_enabled,
            commands::set_auto_purge_enabled,
            commands::purge_events_now,
            commands::list_tasks,
            commands::artifact_work,
            commands::help_with_task,
            commands::note_to_loops,
            commands::save_task_help_to_notes,
            commands::get_task,
            commands::mark_task_done,
            commands::dismiss_task,
            commands::snooze_task,
            commands::keep_task,
            commands::task_kept_times,
            commands::source_suggestions,
            commands::run_task_extraction_now,
            commands::ask_jelly_about_task,
            commands::try_task_summary,
            commands::get_pipeline_stats,
            commands::list_conversations,
            commands::list_mentions,
            commands::reopen_task,
            commands::get_conversation_messages,
            commands::get_background_capture_enabled,
            commands::get_record_leisure,
            commands::set_record_leisure,
            commands::get_notification_capture_enabled,
            commands::set_notification_capture_enabled,
            commands::set_background_capture_enabled,
            commands::list_review_signals,
            commands::training_overview,
            commands::backfill_training_library,
            commands::mark_review_signal_reviewed,
            hide_popover,
            show_popover,
            hide_sticky,
            resize_sticky,
            start_window_drag,
            remember_window_spot,
            reset_window_spot,
            window_moved,
            hide_card_cmd,
            commands::play_briefing,
            commands::list_mail_items,
            commands::mark_mail_items_seen,
            commands::keep_mail_item,
            commands::dismiss_mail_item,
            commands::remind_mail_item_later,
            commands::promote_mail_item,
        ])
        .build(context)
        .expect("error while building tauri application")
        .run(|app, event| {
            // Launching Jelly again (Finder, Spotlight, the Dock) while it
            // runs from the menu bar brings the window back (dock.rs).
            #[cfg(target_os = "macos")]
            if let tauri::RunEvent::Reopen { .. } = event {
                dock::show_main(app);
            }
            // Agents' Chrome on this Mac goes when the app does.
            if let tauri::RunEvent::Exit = event {
                agent_browser::quit_all();
                local_runner::quit();
            }
            #[cfg(not(target_os = "macos"))]
            let _ = (app, event);
        });
}
