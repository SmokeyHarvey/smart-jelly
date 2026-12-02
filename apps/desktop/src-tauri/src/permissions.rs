//! Real TCC permission checks for Accessibility, Screen Recording,
//! Microphone, and Speech Recognition. Reuses the exact mechanisms
//! validated in Phase 0's spikes (`spikes/ax-capture-spike`,
//! `spikes/visual-capture-spike`), swapped for simpler, purpose-built
//! check/request APIs where one exists -- a permission screen only needs
//! status, not a full capture stream.

#[cfg(target_os = "macos")]
mod mac {
use objc2_av_foundation::{AVAuthorizationStatus, AVCaptureDevice, AVMediaTypeAudio};
use objc2_speech::{SFSpeechRecognizerAuthorizationStatus, SFSpeechRecognizer};
use objc2_core_graphics::{
    CGEvent, CGEventTapLocation, CGEventTapOptions, CGEventTapPlacement, CGEventTapProxy,
    CGEventType,
};
use std::ffi::c_void;
use std::ptr::NonNull;
use std::sync::mpsc;

/// Required by `CGEventTapCreate`'s signature but never actually invoked:
/// the tap this is used with is never enabled (`CGEventTapEnable`) and
/// never attached to a run loop, so macOS has no path that calls back into
/// it. Passes the event through unmodified as a defensive no-op in case
/// that invariant is ever violated by a future edit.
unsafe extern "C-unwind" fn noop_tap_callback(
    _proxy: CGEventTapProxy,
    _event_type: CGEventType,
    event: NonNull<CGEvent>,
    _user_info: *mut c_void,
) -> *mut CGEvent {
    event.as_ptr()
}

/// A truly live Accessibility-trust probe. `AXIsProcessTrusted` (wrapped by
/// `axuielement::is_process_trusted`, used below) caches its answer
/// in-process on macOS 13+ -- if the user grants Accessibility while Jelly
/// is already running, the cached check keeps reporting "denied" until
/// relaunch, which would silently leave observation off with no way for
/// the Permissions screen to recover short of restarting the app.
/// `CGEventTapCreate` with an *active* (non-`ListenOnly`) tap only
/// succeeds if the process currently holds real Accessibility trust,
/// re-checked on every call -- so creating and immediately tearing one
/// down (never enabled, never scheduled on a run loop) gives a genuinely
/// current answer. `events_of_interest = 0` (empty mask) is deliberate:
/// this tap is never meant to receive real events, and an empty mask
/// still requires trust to construct.
fn check_accessibility_live() -> bool {
    // SAFETY: `noop_tap_callback` matches `CGEventTapCallBack` exactly and
    // is never invoked (see its doc comment); `user_info` is unused.
    let tap = unsafe {
        CGEvent::tap_create(
            CGEventTapLocation::HIDEventTap,
            CGEventTapPlacement::HeadInsertEventTap,
            CGEventTapOptions::Default,
            0,
            Some(noop_tap_callback),
            std::ptr::null_mut(),
        )
    };
    match tap {
        Some(port) => {
            // CFMachPort's teardown contract is distinct from plain
            // CFRelease-on-drop -- invalidate explicitly rather than
            // relying on the CFRetained wrapper's Drop alone.
            port.invalidate();
            true
        }
        None => false,
    }
}

/// Live-checked (see `check_accessibility_live`) rather than the raw
/// cached `AXIsProcessTrusted` -- this is what the Permissions screen
/// polls every 2s specifically to catch a grant made while the app is
/// already running, so staleness here is directly user-visible.
pub fn check_accessibility() -> bool {
    let granted = check_accessibility_live();
    println!("[permissions] check_accessibility -> {granted}");
    granted
}

/// Wraps `AXIsProcessTrustedWithOptions` with the prompt option set --
/// triggers the system dialog if not already shown for this app identity.
pub fn request_accessibility() -> bool {
    println!("[permissions] request_accessibility: calling AXIsProcessTrustedWithOptions(prompt=true)");
    let granted = axuielement::is_process_trusted_with_prompt();
    println!("[permissions] request_accessibility -> {granted}");
    granted
}

/// Simpler than the visual-capture-spike's approach (attempting
/// `SCShareableContent::get()`) -- this is the purpose-built check API and
/// doesn't require standing up a capture stream just to know the status.
pub fn check_microphone() -> &'static str {
    // SAFETY: AVMediaTypeAudio is a constant NSString provided by the OS;
    // reading the static is safe, and the returned reference outlives this
    // call (it's a process-lifetime constant).
    let media_type = unsafe { AVMediaTypeAudio }.expect("AVMediaTypeAudio unavailable");
    // SAFETY: standard AVFoundation usage per Apple's documented API.
    let status = unsafe { AVCaptureDevice::authorizationStatusForMediaType(media_type) };
    let result = match status {
        AVAuthorizationStatus::NotDetermined => "not_determined",
        AVAuthorizationStatus::Restricted => "restricted",
        AVAuthorizationStatus::Denied => "denied",
        AVAuthorizationStatus::Authorized => "authorized",
        _ => "unknown",
    };
    println!("[permissions] check_microphone -> {result}");
    result
}

/// Requests microphone access, showing the system dialog if the status is
/// still "not determined". Apple's API is completion-handler based and runs
/// the handler on an arbitrary dispatch queue; this blocks the calling
/// thread on a channel until it fires, so callers should invoke this from
/// an async Tauri command (see `commands.rs`) rather than the main thread.
/// Opens the System Settings pane for one privacy category.
///
/// macOS prompts for a permission exactly ONCE. After a denial,
/// `requestAccess` returns the stored answer immediately without showing
/// anything -- so a button wired straight to it does nothing, says
/// nothing, and looks broken. This is the only route back.
pub fn open_privacy_settings(pane: &str) -> bool {
    let anchor = match pane {
        "microphone" => "Privacy_Microphone",
        "speech" => "Privacy_SpeechRecognition",
        "accessibility" => "Privacy_Accessibility",
        "screen" => "Privacy_ScreenCapture",
        // Meeting notes go through a Core Audio process tap, which macOS
        // files under its own narrower pane -- not Screen Recording.
        "audio" => "Privacy_AudioCapture",
        "automation" => "Privacy_Automation",
        _ => "Privacy",
    };
    // Keyboard is its own pane, not a privacy one ("Press 🌐 key to").
    let url = if pane == "keyboard" { "x-apple.systempreferences:com.apple.Keyboard-Settings.extension".to_string() } else { format!("x-apple.systempreferences:com.apple.preference.security?{anchor}") };
    println!("[permissions] opening System Settings at {anchor}");
    std::process::Command::new("/usr/bin/open").arg(&url).status().is_ok()
}

/// Accessibility from the Permissions page's Allow: when it is not working,
/// macOS may still show Jelly switched on under an older build's signature
/// (staging, live 2026-10-28: dictation typed nothing while the switch read
/// on). Clearing this app's own entry first lets the prompt add a fresh one
/// the reader can switch on; then the pane opens. Never touches another app.
pub fn allow_accessibility(bundle_id: &str) -> bool {
    if check_accessibility() {
        return true;
    }
    let reset = std::process::Command::new("/usr/bin/tccutil").args(["reset", "Accessibility", bundle_id]).output();
    match reset {
        Ok(o) if o.status.success() => println!("[permissions] cleared the old Accessibility entry for {bundle_id}"),
        Ok(o) => println!("[permissions] tccutil reset for {bundle_id} failed: {}", String::from_utf8_lossy(&o.stderr).trim()),
        Err(e) => println!("[permissions] tccutil could not run: {e}"),
    }
    let granted = request_accessibility();
    if !granted {
        open_privacy_settings("accessibility");
    }
    granted
}

#[repr(C)]
struct AeDesc {
    descriptor_type: u32,
    data_handle: *mut c_void,
}

#[link(name = "CoreServices", kind = "framework")]
extern "C" {
    fn AECreateDesc(type_code: u32, data: *const c_void, size: isize, result: *mut AeDesc) -> i16;
    fn AEDisposeDesc(desc: *mut AeDesc) -> i16;
    fn AEDeterminePermissionToAutomateTarget(target: *const AeDesc, event_class: u32, event_id: u32, ask_user_if_needed: u8) -> i32;
}

/// Whether Jelly may send Apple Events to Notes (Save to Notes, and
/// reading recent notes for to-dos), without
/// asking: "authorized", "denied", "not_determined", or "unknown" when
/// Notes is not running (macOS can only answer for a running target).
pub fn check_apple_notes() -> &'static str {
    const TYPE_BUNDLE_ID: u32 = u32::from_be_bytes(*b"bund");
    const WILDCARD: u32 = u32::from_be_bytes(*b"****");
    let bundle = b"com.apple.Notes";
    let mut desc = AeDesc { descriptor_type: 0, data_handle: std::ptr::null_mut() };
    // SAFETY: plain Apple Event Manager calls; `desc` is disposed below.
    let status = unsafe {
        if AECreateDesc(TYPE_BUNDLE_ID, bundle.as_ptr() as *const c_void, bundle.len() as isize, &mut desc) != 0 {
            return "unknown";
        }
        let s = AEDeterminePermissionToAutomateTarget(&desc, WILDCARD, WILDCARD, 0);
        AEDisposeDesc(&mut desc);
        s
    };
    let result = match status {
        0 => "authorized",
        -1743 => "denied",
        -1744 => "not_determined",
        _ => "unknown",
    };
    println!("[permissions] check_apple_notes -> {result} ({status})");
    result
}

/// Asks Notes for its name, which is what makes macOS show its "control
/// Notes" prompt the first time (it opens Notes if it is closed).
pub fn request_apple_notes() -> bool {
    let ok = std::process::Command::new("/usr/bin/osascript")
        .args(["-e", "tell application \"Notes\" to get name"])
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false);
    println!("[permissions] request_apple_notes -> {ok}");
    ok
}

pub fn request_microphone() -> bool {
    let media_type = unsafe { AVMediaTypeAudio }.expect("AVMediaTypeAudio unavailable");
    let (tx, rx) = mpsc::channel::<bool>();
    let handler = block2::RcBlock::new(move |granted: objc2::runtime::Bool| {
        let _ = tx.send(granted.as_bool());
    });
    // SAFETY: standard AVFoundation usage; the handler is kept alive by
    // `RcBlock` for as long as Apple's runtime needs to invoke it.
    unsafe {
        AVCaptureDevice::requestAccessForMediaType_completionHandler(media_type, &handler);
    }
    rx.recv().unwrap_or(false)
}

/// Speech Recognition is a distinct TCC category from Microphone on macOS
/// (`NSSpeechRecognitionUsageDescription`, separate from
/// `NSMicrophoneUsageDescription`) -- the voice overlay needs both granted
/// before it can listen: Microphone to capture audio at all, Speech
/// Recognition to transcribe it. `SFSpeechRecognizer::authorizationStatus`
/// is a plain synchronous class method, unlike the completion-handler-based
/// `AVCaptureDevice` check above.
pub fn check_speech_recognition() -> &'static str {
    let status = unsafe { SFSpeechRecognizer::authorizationStatus() };
    let result = match status {
        SFSpeechRecognizerAuthorizationStatus::NotDetermined => "not_determined",
        SFSpeechRecognizerAuthorizationStatus::Restricted => "restricted",
        SFSpeechRecognizerAuthorizationStatus::Denied => "denied",
        SFSpeechRecognizerAuthorizationStatus::Authorized => "authorized",
        _ => "unknown",
    };
    println!("[permissions] check_speech_recognition -> {result}");
    result
}

/// Same completion-handler-to-blocking-channel bridge as
/// `request_microphone` above -- `SFSpeechRecognizer::requestAuthorization`
/// is also completion-handler based and Apple also runs that handler on an
/// arbitrary dispatch queue, not necessarily the calling thread.
pub fn request_speech_recognition() -> bool {
    let (tx, rx) = mpsc::channel::<bool>();
    let handler = block2::RcBlock::new(move |status: SFSpeechRecognizerAuthorizationStatus| {
        let _ = tx.send(status == SFSpeechRecognizerAuthorizationStatus::Authorized);
    });
    // SAFETY: standard Speech framework usage; the handler is kept alive by
    // `RcBlock` for as long as Apple's runtime needs to invoke it.
    unsafe {
        SFSpeechRecognizer::requestAuthorization(&handler);
    }
    rx.recv().unwrap_or(false)
}
}

#[cfg(target_os = "macos")]
pub use mac::*;

/// Windows has no Accessibility, Screen Recording or Speech Recognition
/// grants: any desktop app may read other windows and the screen. Only
/// the microphone has a privacy switch, and Windows never prompts a
/// desktop app for it: the answer is in Settings, read here.
#[cfg(windows)]
mod win {
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::ERROR_SUCCESS;
    use windows::Win32::System::Registry::{RegGetValueW, HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ};

    pub fn check_accessibility() -> bool {
        true
    }

    pub fn request_accessibility() -> bool {
        true
    }

    /// Nothing to clear or ask for on Windows.
    pub fn allow_accessibility(_bundle_id: &str) -> bool {
        true
    }

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    /// One "Allow" / "Deny" switch from Settings > Privacy > Microphone.
    fn consent(root: HKEY, key: &str) -> Option<String> {
        let key = wide(key);
        let name = wide("Value");
        let mut buf = [0u16; 64];
        let mut size = std::mem::size_of_val(&buf) as u32;
        // SAFETY: both names are NUL-terminated; `size` is the buffer's
        // size in bytes, as the call expects.
        let status = unsafe {
            RegGetValueW(root, PCWSTR(key.as_ptr()), PCWSTR(name.as_ptr()), RRF_RT_REG_SZ, None, Some(buf.as_mut_ptr() as *mut core::ffi::c_void), Some(&mut size))
        };
        if status != ERROR_SUCCESS {
            return None;
        }
        let len = buf.iter().position(|c| *c == 0).unwrap_or(buf.len());
        Some(String::from_utf16_lossy(&buf[..len]))
    }

    /// The three switches that can keep a desktop app from the
    /// microphone: the PC's, this person's, and "Let desktop apps access
    /// your microphone". A missing one means Windows' default, allowed.
    pub fn check_microphone() -> &'static str {
        const STORE: &str = r"Software\Microsoft\Windows\CurrentVersion\CapabilityAccessManager\ConsentStore\microphone";
        let denied = [
            consent(HKEY_LOCAL_MACHINE, STORE),
            consent(HKEY_CURRENT_USER, STORE),
            consent(HKEY_CURRENT_USER, &format!(r"{STORE}\NonPackaged")),
        ]
        .iter()
        .any(|v| v.as_deref().is_some_and(|v| v.eq_ignore_ascii_case("Deny")));
        let result = if denied { "denied" } else { "authorized" };
        println!("[permissions] check_microphone -> {result}");
        result
    }

    /// Windows shows no prompt to a desktop app, so asking is reading the
    /// switch again; when it is off, only Settings can turn it on.
    pub fn request_microphone() -> bool {
        let granted = check_microphone() == "authorized";
        if !granted {
            open_privacy_settings("microphone");
        }
        granted
    }

    /// Opens the Settings page for one privacy category. `false` for the
    /// ones Windows has no page for, because it has no such switch.
    pub fn open_privacy_settings(pane: &str) -> bool {
        let page = match pane {
            "microphone" | "audio" => "ms-settings:privacy-microphone",
            "speech" => "ms-settings:privacy-speech",
            _ => return false,
        };
        println!("[permissions] opening Settings at {page}");
        crate::win_shell::open(page).is_ok()
    }

    /// Apple Notes is a Mac app; there is nothing to save into or read here.
    pub fn check_apple_notes() -> &'static str {
        "denied"
    }

    pub fn request_apple_notes() -> bool {
        false
    }

    /// Speech is transcribed by Jelly's own service, which Windows does
    /// not gate; the microphone switch above is the one that matters.
    pub fn check_speech_recognition() -> &'static str {
        "authorized"
    }

    pub fn request_speech_recognition() -> bool {
        true
    }
}

#[cfg(windows)]
pub use win::*;
