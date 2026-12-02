//! Typing into whatever text field the user is focused on, no clipboard, and
//! reading that field back: what Jelly types when asked (`screen_look.rs`,
//! `agent.rs`). It began as dictation's typist; dictation itself was removed
//! (2026-11-25).
//!
//! It is done the cleanest way macOS offers -- **synthesize keyboard events
//! that carry the text as a Unicode string** (`CGEventKeyboardSetUnicodeString`),
//! so the characters are inserted exactly as typed. Deliberately NOT clipboard + Cmd-V: that
//! clobbers whatever the user had copied, and pasting isn't typing (some fields
//! treat a paste differently). This never touches the pasteboard.
//!
//! Requires the Accessibility permission -- the same one the capture engine
//! already needs to read the screen, so a working Jelly already has it. Without
//! it, `CGEvent::post` is silently dropped by the OS (no error, no crash); the
//! text is simply not inserted.
//!
//! On Windows the same is done with key presses that carry the character
//! itself, and the box is read through UI Automation (win_input.rs). No
//! permission is asked for there; an app run as administrator takes no
//! keys from Jelly, and then nothing is typed.

#[cfg(target_os = "macos")]
use objc2_core_graphics::{CGEvent, CGEventFlags, CGEventSource, CGEventSourceStateID, CGEventTapLocation};

// Declared here, not in lib.rs: everything that types for the person
// reaches Windows through this one file.
#[cfg(windows)]
#[path = "win_input.rs"]
pub mod win_input;
// The same calls the Mac code makes, answered by UI Automation.
#[cfg(windows)]
use win_input::axuielement;

/// The keys Jelly presses by name: each system numbers them its own way.
#[cfg(target_os = "macos")]
pub const KEY_RETURN: u16 = 36;
#[cfg(target_os = "macos")]
pub const KEY_TAB: u16 = 48;
#[cfg(target_os = "macos")]
pub const KEY_RIGHT: u16 = 124;
#[cfg(windows)]
pub const KEY_RETURN: u16 = win_input::VK_RETURN;
#[cfg(windows)]
pub const KEY_TAB: u16 = win_input::VK_TAB;
#[cfg(windows)]
pub const KEY_RIGHT: u16 = win_input::VK_RIGHT;

/// `CGEventKeyboardSetUnicodeString` reliably carries only a short run of
/// One character per event, as a keyboard sends them. Sixteen UTF-16
/// units per event used to be posted for speed, and a plain text box took
/// them whole; a web editor that handles its own keys sees a sixteen
/// character "key" as no key at all and drops it (VS Code's Claude chat
/// box after its 23 Oct 2026 update: 73 words "typed", nothing on screen).
/// A character that spans two units (an astral scalar) stays one event.
#[cfg(target_os = "macos")]
const CHUNK_UTF16_UNITS: usize = 2;

/// Type `text` into the focused field by synthesizing keyboard events whose
/// payload is the text itself. Returns `false` if the OS wouldn't let us create
/// an event source (e.g. Accessibility not granted), in which case nothing was
/// typed.
pub fn type_text(text: &str) -> bool {
    type_units(text.trim())
}

/// Types `text` exactly, leading and trailing spaces included.
pub fn type_raw(text: &str) -> bool {
    type_units(text)
}

/// Windows: one key per character, a line break as Shift+Enter, and any
/// modifier the person still holds let go first (win_input.rs).
#[cfg(windows)]
fn type_units(text: &str) -> bool {
    if text.is_empty() {
        return true; // nothing to type is not a failure
    }
    if !win_input::type_text(text) {
        println!("[dictation] the keys were not taken -- is the app in front run as administrator?");
        return false;
    }
    println!("[dictation] typed {} chars into the focused field", text.chars().count());
    true
}

#[cfg(target_os = "macos")]
fn type_units(text: &str) -> bool {
    if text.is_empty() {
        return true; // nothing to type is not a failure
    }

    // A HID-system source makes the synthesized events look like real typing to
    // the rest of the system (the same class the keyboard itself posts).
    let source = match CGEventSource::new(CGEventSourceStateID::HIDSystemState) {
        Some(s) => s,
        None => {
            println!("[dictation] couldn't create an event source -- is Accessibility granted?");
            return false;
        }
    };

    // A line break is never typed as a bare Return: in WhatsApp, Slack and
    // the Claude box in VS Code that SENDS what is above it (a drafted
    // brief once went out to a group in pieces, one per paragraph). Shift+Return is a new line in every chat app; Messages
    // takes Option+Return.
    let newline_flags = if crate::capture::frontmost_app_name().is_some_and(|a| a.trim_matches(|c: char| !c.is_alphanumeric()).eq_ignore_ascii_case("messages")) {
        CGEventFlags(0x0008_0000) // Option
    } else {
        CGEventFlags(0x0002_0000) // Shift
    };
    // UTF-16 is what CGEvent wants; a code unit is not a char (astral scalars
    // and combining marks span several), so we chunk on unit boundaries and let
    // a split pair reunite in the field -- both halves are posted in order.
    let text = text.replace("\r\n", "\n").replace('\r', "\n");
    for c in text.chars() {
        if c == '\n' {
            for key_down in [true, false] {
                let Some(event) = CGEvent::new_keyboard_event(Some(&source), 36, key_down) else { return false };
                CGEvent::set_flags(Some(&event), newline_flags);
                CGEvent::post(CGEventTapLocation::HIDEventTap, Some(&event));
            }
            continue;
        }
        let chunk = c.encode_utf16(&mut [0u16; CHUNK_UTF16_UNITS]).to_vec();
        let chunk = chunk.as_slice();
        // A key-down carrying the Unicode string inserts it; the matching
        // key-up keeps the synthesized key from looking stuck-down to anything
        // watching event pairs. Virtual key 0 is a placeholder -- the Unicode
        // string, not the key code, is what gets typed.
        for key_down in [true, false] {
            let Some(event) = CGEvent::new_keyboard_event(Some(&source), 0, key_down) else {
                println!("[dictation] couldn't create a keyboard event -- aborting insert");
                return false;
            };
            // SAFETY: `chunk` outlives this call; `len` matches the slice, and
            // the pointer is a valid `*const UniChar` for that length.
            unsafe {
                CGEvent::keyboard_set_unicode_string(
                    Some(&event),
                    chunk.len() as core::ffi::c_ulong,
                    chunk.as_ptr(),
                );
            }
            // No modifiers, whatever keys are physically down (2026-10-24):
            // a HID-system event otherwise carries the held fn key, and macOS
            // reads fn+letter as its own shortcuts (fn+A shows the Dock, fn+E
            // emoji, fn+F full screen). Words typed while fn was still held
            // then vanished and the Dock slid up. An explicit empty set wins
            // over the source's modifier state.
            CGEvent::set_flags(Some(&event), CGEventFlags(0));
            CGEvent::post(CGEventTapLocation::HIDEventTap, Some(&event));
        }
    }
    println!("[dictation] typed {} chars into the focused field", text.chars().count());
    true
}

/// What can be known about the focused text box: its text when the app
/// shares it, and its length either way. WhatsApp's message box hides its
/// text ("value missing", 2026-10-30) but still reports how many characters
/// it holds; that is enough to tell empty from not, and Jelly's draft from
/// one the person changed.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct BoxState {
    pub value: Option<String>,
    /// In UTF-16 units, as Accessibility counts.
    pub len: Option<usize>,
}

pub fn focused_box() -> BoxState {
    use axuielement::ax_attribute::{AX_ROLE_ATTRIBUTE, AX_SELECTED_TEXT_RANGE_ATTRIBUTE, AX_VALUE_ATTRIBUTE};
    let Some(el) = axuielement::system_wide::system_wide().and_then(|s| s.focused_ui_element().ok().flatten()) else { return BoxState::default() };
    if el.string_attribute(AX_ROLE_ATTRIBUTE).ok().flatten().as_deref() == Some("AXSecureTextField") {
        return BoxState::default();
    }
    if let Some(v) = el.string_attribute(AX_VALUE_ATTRIBUTE).ok().flatten() {
        // An empty box's grey hint is not its text: VS Code's Claude box
        // read "⌘ Esc to focus or unfocus Claude" (32) as its length, and a
        // draft typed into it could then never be sent.
        let placeholder = el.string_attribute(axuielement::ax_attribute::AX_PLACEHOLDER_VALUE_ATTRIBUTE).ok().flatten().unwrap_or_default();
        if (!placeholder.trim().is_empty() && placeholder.trim() == v.trim()) || looks_like_hint(&v) {
            return BoxState { value: Some(String::new()), len: Some(0) };
        }
        let len = v.encode_utf16().count();
        return BoxState { value: Some(v), len: Some(len) };
    }
    let len = el
        .i64_attribute("AXNumberOfCharacters")
        .ok()
        .flatten()
        .map(|n| n.max(0) as usize)
        // Last resort: where the caret is, which is the end right after typing.
        .or_else(|| el.range_attribute(AX_SELECTED_TEXT_RANGE_ATTRIBUTE).ok().flatten().map(|r| (r.location.max(0) + r.length.max(0)) as usize));
    BoxState { value: None, len }
}

/// Whether the cursor is in a password field.
pub fn focused_is_secure() -> bool {
    use axuielement::ax_attribute::AX_ROLE_ATTRIBUTE;
    axuielement::system_wide::system_wide()
        .and_then(|s| s.focused_ui_element().ok().flatten())
        .and_then(|el| el.string_attribute(AX_ROLE_ATTRIBUTE).ok().flatten())
        .is_some_and(|r| r == "AXSecureTextField")
}

/// Whether the cursor is in a box that takes text: a text field or area,
/// or a web page's editor (it has an editable ancestor, or a value that
/// can be set along with a caret). Never a password field.
pub fn focused_is_text_box() -> bool {
    use axuielement::ax_attribute::{AX_ROLE_ATTRIBUTE, AX_SELECTED_TEXT_RANGE_ATTRIBUTE, AX_VALUE_ATTRIBUTE};
    let Some(el) = axuielement::system_wide::system_wide().and_then(|s| s.focused_ui_element().ok().flatten()) else { return false };
    let role = el.string_attribute(AX_ROLE_ATTRIBUTE).ok().flatten().unwrap_or_default();
    if role == "AXSecureTextField" {
        return false;
    }
    if matches!(role.as_str(), "AXTextField" | "AXTextArea" | "AXSearchField" | "AXComboBox") {
        return true;
    }
    el.element_attribute("AXEditableAncestor").ok().flatten().is_some()
        || (el.is_attribute_settable(AX_VALUE_ATTRIBUTE).unwrap_or(false) && el.range_attribute(AX_SELECTED_TEXT_RANGE_ATTRIBUTE).ok().flatten().is_some())
}

/// The whole text of the focused field. `None` for a field that cannot be
/// read or a password field.
pub fn focused_value() -> Option<String> {
    use axuielement::ax_attribute::{AX_ROLE_ATTRIBUTE, AX_VALUE_ATTRIBUTE};
    let system = axuielement::system_wide::system_wide()?;
    let el = system.focused_ui_element().ok().flatten()?;
    if el.string_attribute(AX_ROLE_ATTRIBUTE).ok().flatten().as_deref() == Some("AXSecureTextField") {
        return None;
    }
    el.string_attribute(AX_VALUE_ATTRIBUTE).ok().flatten()
}

/// A field's text that is a hint, not writing: a keyboard shortcut glyph
/// plus "to focus", the shape every editor's empty chat box shows.
pub fn looks_like_hint(value: &str) -> bool {
    let v = value.trim();
    v.chars().count() < 80 && ['⌘', '⌥', '⌃'].iter().any(|g| v.contains(*g)) && (v.to_lowercase().contains(" to ") || v.to_lowercase().starts_with("press "))
}

/// Presses Return: SENDS in a chat. Only `screen_look::send_typed` calls
/// it, after the person asked to send and the box was checked to hold
/// Jelly's draft. Everything else types a line break as Shift+Return.
pub fn press_return_to_send() -> bool {
    press_key(KEY_RETURN)
}

/// Presses one key (a virtual key code, no modifiers): Tab to take a
/// mention from a suggestion list.
#[cfg(windows)]
pub fn press_key(code: u16) -> bool {
    win_input::press(code, false, false)
}

#[cfg(target_os = "macos")]
pub fn press_key(code: u16) -> bool {
    let Some(source) = CGEventSource::new(CGEventSourceStateID::HIDSystemState) else { return false };
    for key_down in [true, false] {
        let Some(event) = CGEvent::new_keyboard_event(Some(&source), code, key_down) else { return false };
        CGEvent::set_flags(Some(&event), CGEventFlags(0));
        CGEvent::post(CGEventTapLocation::HIDEventTap, Some(&event));
    }
    true
}

/// Deletes `units` UTF-16 code units before the cursor, one Backspace
/// each: how a spoken "delete that" takes back the sentence just typed.
#[cfg(windows)]
pub fn press_backspace(units: usize) -> bool {
    win_input::backspace(units)
}

#[cfg(target_os = "macos")]
pub fn press_backspace(units: usize) -> bool {
    if units == 0 {
        return true;
    }
    let Some(source) = CGEventSource::new(CGEventSourceStateID::HIDSystemState) else { return false };
    const DELETE: u16 = 51;
    for i in 0..units {
        for key_down in [true, false] {
            let Some(event) = CGEvent::new_keyboard_event(Some(&source), DELETE, key_down) else { return false };
            CGEvent::post(CGEventTapLocation::HIDEventTap, Some(&event));
        }
        // A burst of thousands lands reliably only when paced a little.
        if i % 40 == 39 {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }
    true
}
