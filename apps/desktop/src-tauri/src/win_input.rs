//! What typing for the person needs from Windows: reading the box with
//! the cursor (UI Automation), pressing keys (SendInput), finding an app's
//! window and bringing it forward, and picturing a window.
//!
//! The rules on when Jelly may type live in screen_look.rs and are the same
//! on every system. So this file speaks the same small vocabulary the Mac
//! code reads Accessibility with (`axuielement` below: roles, value,
//! selected range, children), and those rules run unchanged on top of it.

use std::ffi::c_void;

use windows::core::{Interface, BSTR, PCWSTR, PWSTR};
use windows::Win32::Foundation::{CloseHandle, HWND, LPARAM, RECT};
use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED};
use windows::Win32::UI::Accessibility::*;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYBD_EVENT_FLAGS, KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP, KEYEVENTF_UNICODE, VIRTUAL_KEY,
};
use windows::Win32::UI::WindowsAndMessaging::*;

// ------------------------------------------------------------------ keys

/// Marks a key press as Jelly's own, so the key watcher (modifier_chord.rs)
/// never takes Jelly's typing for the person's.
pub const OURS: usize = 0x4A45_4C59;

pub const VK_BACK: u16 = 0x08;
pub const VK_TAB: u16 = 0x09;
pub const VK_RETURN: u16 = 0x0D;
pub const VK_SHIFT: u16 = 0x10;
pub const VK_CONTROL: u16 = 0x11;
pub const VK_RIGHT: u16 = 0x27;
pub const VK_LWIN: u16 = 0x5B;
pub const VK_RWIN: u16 = 0x5C;
pub const VK_LSHIFT: u16 = 0xA0;
pub const VK_RSHIFT: u16 = 0xA1;
pub const VK_LCONTROL: u16 = 0xA2;
pub const VK_RCONTROL: u16 = 0xA3;
pub const VK_LMENU: u16 = 0xA4;
pub const VK_RMENU: u16 = 0xA5;
/// A key no keyboard has. Pressed before Alt or the Windows key is let go
/// for the person, so that letting go opens no menu and no Start.
const VK_MASK: u16 = 0xE8;

fn extended(vk: u16) -> bool {
    matches!(vk, VK_RCONTROL | VK_RMENU | VK_LWIN | VK_RWIN | 0x21..=0x28 | 0x2D | 0x2E)
}

fn key(vk: u16, up: bool) -> INPUT {
    let mut flags = KEYBD_EVENT_FLAGS(0);
    if up {
        flags |= KEYEVENTF_KEYUP;
    }
    if extended(vk) {
        flags |= KEYEVENTF_EXTENDEDKEY;
    }
    INPUT { r#type: INPUT_KEYBOARD, Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: VIRTUAL_KEY(vk), wScan: 0, dwFlags: flags, time: 0, dwExtraInfo: OURS } } }
}

/// One UTF-16 unit as a key that carries the character itself.
fn unit(u: u16, up: bool) -> INPUT {
    let flags = if up { KEYEVENTF_UNICODE | KEYEVENTF_KEYUP } else { KEYEVENTF_UNICODE };
    INPUT { r#type: INPUT_KEYBOARD, Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: VIRTUAL_KEY(0), wScan: u, dwFlags: flags, time: 0, dwExtraInfo: OURS } } }
}

pub fn is_down(vk: u16) -> bool {
    (unsafe { GetAsyncKeyState(vk as i32) } as u16) & 0x8000 != 0
}

/// Lets go, for the system only, of any modifier the person is still
/// holding: a character typed while Ctrl or Alt is down is a shortcut, not
/// a letter (the Mac lesson of 2026-10-24, words typed while the dictation
/// key was held vanished). Their finger stays where it is.
fn release_held(out: &mut Vec<INPUT>) {
    let held: Vec<u16> = [VK_LCONTROL, VK_RCONTROL, VK_LSHIFT, VK_RSHIFT, VK_LMENU, VK_RMENU, VK_LWIN, VK_RWIN].into_iter().filter(|k| is_down(*k)).collect();
    if held.iter().any(|k| matches!(*k, VK_LMENU | VK_RMENU | VK_LWIN | VK_RWIN)) {
        out.push(key(VK_MASK, false));
        out.push(key(VK_MASK, true));
    }
    out.extend(held.into_iter().map(|k| key(k, true)));
}

/// Sends the presses as one run nothing else can land inside of.
fn send(body: Vec<INPUT>) -> bool {
    if body.is_empty() {
        return true;
    }
    let mut all = Vec::with_capacity(body.len() + 10);
    release_held(&mut all);
    all.extend(body);
    let sent = unsafe { SendInput(&all, std::mem::size_of::<INPUT>() as i32) };
    sent as usize == all.len()
}

/// One key, down and up, alone or with Ctrl or Shift.
pub fn press(vk: u16, ctrl: bool, shift: bool) -> bool {
    let mut v = Vec::new();
    if ctrl {
        v.push(key(VK_CONTROL, false));
    }
    if shift {
        v.push(key(VK_SHIFT, false));
    }
    v.push(key(vk, false));
    v.push(key(vk, true));
    if shift {
        v.push(key(VK_SHIFT, true));
    }
    if ctrl {
        v.push(key(VK_CONTROL, true));
    }
    send(v)
}

/// Types `text` at the cursor, each character as its own key. A line
/// break is Shift+Enter, never a bare Enter: in a chat a bare Enter sends.
pub fn type_text(text: &str) -> bool {
    let text = text.replace("\r\n", "\n").replace('\r', "\n");
    let mut run: Vec<INPUT> = Vec::new();
    let mut chars = 0usize;
    for c in text.chars() {
        if c == '\n' {
            run.extend([key(VK_SHIFT, false), key(VK_RETURN, false), key(VK_RETURN, true), key(VK_SHIFT, true)]);
        } else {
            // Both halves of a two-unit character go down before either
            // comes up, so the box never sees half of one.
            let mut buf = [0u16; 2];
            let units = c.encode_utf16(&mut buf);
            run.extend(units.iter().map(|u| unit(*u, false)));
            run.extend(units.iter().map(|u| unit(*u, true)));
        }
        chars += 1;
        // Short runs with a breath between them: an editor that works on
        // every key falls behind a burst of thousands.
        if chars % 40 == 0 {
            if !send(std::mem::take(&mut run)) {
                return false;
            }
            std::thread::sleep(std::time::Duration::from_millis(4));
        }
    }
    send(run)
}

/// Backspace, `n` times.
pub fn backspace(n: usize) -> bool {
    let mut done = 0;
    while done < n {
        let now = (n - done).min(40);
        let mut run = Vec::with_capacity(now * 2);
        for _ in 0..now {
            run.push(key(VK_BACK, false));
            run.push(key(VK_BACK, true));
        }
        if !send(run) {
            return false;
        }
        done += now;
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    true
}

// --------------------------------------------------------- UI Automation

struct Uia {
    auto: IUIAutomation,
    cache: IUIAutomationCacheRequest,
    view: IUIAutomationCondition,
    /// Older Windows has no long description to keep with each element.
    describes: bool,
}

thread_local! {
    static UIA: Option<Uia> = Uia::new();
}

impl Uia {
    fn new() -> Option<Uia> {
        unsafe {
            // Already set up on this thread, in either mode, is fine.
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            let auto: IUIAutomation = CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER).ok()?;
            // Read with each element in one trip: a walk of thousands of
            // elements would otherwise ask the other app several times each.
            let cache = auto.CreateCacheRequest().ok()?;
            for p in [
                UIA_ControlTypePropertyId,
                UIA_NamePropertyId,
                UIA_BoundingRectanglePropertyId,
                UIA_IsPasswordPropertyId,
                UIA_HelpTextPropertyId,
                UIA_ProcessIdPropertyId,
                UIA_IsValuePatternAvailablePropertyId,
                UIA_IsTextPatternAvailablePropertyId,
            ] {
                cache.AddProperty(p).ok()?;
            }
            let describes = cache.AddProperty(UIA_FullDescriptionPropertyId).is_ok();
            let view = auto.ControlViewCondition().ok()?;
            Some(Uia { auto, cache, view, describes })
        }
    }
}

fn with_uia<T>(f: impl FnOnce(&Uia) -> Option<T>) -> Option<T> {
    UIA.with(|u| u.as_ref().and_then(f))
}

/// COM for this thread, for the picture and clipboard helpers that need it.
pub fn com_ready() {
    UIA.with(|_| ());
}

/// Line ends as Jelly writes them, whatever the box keeps (CR LF in a
/// plain box, a lone CR in a rich one).
fn lines(s: String) -> String {
    if s.contains('\r') {
        s.replace("\r\n", "\n").replace('\r', "\n")
    } else {
        s
    }
}

fn units(s: &str) -> isize {
    s.encode_utf16().count() as isize
}

/// The Mac's Accessibility calls, answered by UI Automation. Only what
/// dictation.rs and screen_look.rs ask for.
pub mod axuielement {
    use super::*;

    pub mod ax_attribute {
        pub const AX_VALUE_ATTRIBUTE: &str = "AXValue";
        pub const AX_ROLE_ATTRIBUTE: &str = "AXRole";
        pub const AX_PLACEHOLDER_VALUE_ATTRIBUTE: &str = "AXPlaceholderValue";
        pub const AX_SELECTED_TEXT_RANGE_ATTRIBUTE: &str = "AXSelectedTextRange";
        pub const AX_TITLE_ATTRIBUTE: &str = "AXTitle";
        pub const AX_DESCRIPTION_ATTRIBUTE: &str = "AXDescription";
        pub const AX_HELP_ATTRIBUTE: &str = "AXHelp";
    }

    /// A caret or selection in UTF-16 units, counted over the text with
    /// its line ends as `\n`.
    #[derive(Clone, Copy, Debug, PartialEq)]
    pub struct AXRange {
        pub location: isize,
        pub length: isize,
    }

    pub struct Size {
        pub width: f64,
        pub height: f64,
    }

    pub struct Point {
        pub x: f64,
        pub y: f64,
    }

    #[derive(Clone)]
    enum Kind {
        /// `kept`: read together with what the cache request names.
        Node { el: IUIAutomationElement, kept: bool },
        /// A running app: its windows are its children.
        App(i32),
    }

    #[derive(Clone)]
    pub struct AXUIElement(Kind);

    pub mod system_wide {
        use super::super::*;
        use super::{AXUIElement, Kind};

        pub struct SystemWide;

        pub fn system_wide() -> Option<SystemWide> {
            with_uia(|_| Some(SystemWide))
        }

        impl SystemWide {
            /// The element with the keyboard.
            pub fn focused_ui_element(&self) -> Result<Option<AXUIElement>, ()> {
                Ok(with_uia(|u| unsafe { u.auto.GetFocusedElementBuildCache(&u.cache) }.ok()).map(|el| AXUIElement(Kind::Node { el, kept: true })))
            }
        }
    }

    fn of_window(hwnd: HWND) -> Option<AXUIElement> {
        with_uia(|u| unsafe { u.auto.ElementFromHandleBuildCache(hwnd, &u.cache) }.ok()).map(|el| AXUIElement(Kind::Node { el, kept: true }))
    }

    impl AXUIElement {
        pub fn from_pid(pid: i32) -> Option<AXUIElement> {
            with_uia(|_| Some(AXUIElement(Kind::App(pid))))
        }

        fn node(&self) -> Option<(&IUIAutomationElement, bool)> {
            match &self.0 {
                Kind::Node { el, kept } => Some((el, *kept)),
                Kind::App(_) => None,
            }
        }

        fn name(&self) -> Option<String> {
            let (el, kept) = self.node()?;
            let b = unsafe { if kept { el.CachedName() } else { el.CurrentName() } }.ok()?;
            Some(b.to_string())
        }

        fn kind(&self) -> i32 {
            self.node().and_then(|(el, kept)| unsafe { if kept { el.CachedControlType() } else { el.CurrentControlType() } }.ok()).map(|t| t.0).unwrap_or(0)
        }

        fn rect(&self) -> Option<RECT> {
            let (el, kept) = self.node()?;
            unsafe { if kept { el.CachedBoundingRectangle() } else { el.CurrentBoundingRectangle() } }.ok()
        }

        fn is_password(&self) -> bool {
            self.node().and_then(|(el, kept)| unsafe { if kept { el.CachedIsPassword() } else { el.CurrentIsPassword() } }.ok()).is_some_and(|b| b.as_bool())
        }

        fn property(&self, id: UIA_PROPERTY_ID) -> Option<windows::Win32::System::Variant::VARIANT> {
            let (el, kept) = self.node()?;
            unsafe { if kept { el.GetCachedPropertyValue(id) } else { el.GetCurrentPropertyValue(id) } }.ok()
        }

        fn flag(&self, id: UIA_PROPERTY_ID) -> bool {
            self.property(id).and_then(|v| bool::try_from(&v).ok()).unwrap_or(false)
        }

        fn value_pattern(&self) -> Option<IUIAutomationValuePattern> {
            if !self.flag(UIA_IsValuePatternAvailablePropertyId) {
                return None;
            }
            unsafe { self.node()?.0.GetCurrentPatternAs(UIA_ValuePatternId) }.ok()
        }

        fn text_pattern(&self) -> Option<IUIAutomationTextPattern> {
            if !self.flag(UIA_IsTextPatternAvailablePropertyId) {
                return None;
            }
            unsafe { self.node()?.0.GetCurrentPatternAs(UIA_TextPatternId) }.ok()
        }

        /// Whether its text can be changed, as the app says. `None` when
        /// it does not say.
        fn editable(&self) -> Option<bool> {
            if let Some(v) = self.value_pattern() {
                return unsafe { v.CurrentIsReadOnly() }.ok().map(|ro| !ro.as_bool());
            }
            let doc = unsafe { self.text_pattern()?.DocumentRange() }.ok()?;
            let ro = unsafe { doc.GetAttributeValue(UIA_IsReadOnlyAttributeId) }.ok()?;
            bool::try_from(&ro).ok().map(|ro| !ro)
        }

        /// The Mac's name for what this is. A web page is a document too,
        /// so a document counts as a text area only when it can be edited.
        #[allow(non_upper_case_globals)]
        fn role(&self) -> &'static str {
            if self.node().is_none() {
                return "AXApplication";
            }
            if self.is_password() {
                return "AXSecureTextField";
            }
            match UIA_CONTROLTYPE_ID(self.kind()) {
                UIA_EditControlTypeId => "AXTextField",
                UIA_DocumentControlTypeId => {
                    if self.editable() == Some(true) {
                        "AXTextArea"
                    } else {
                        "AXWebArea"
                    }
                }
                UIA_ComboBoxControlTypeId => {
                    if self.editable() == Some(true) {
                        "AXComboBox"
                    } else {
                        "AXPopUpButton"
                    }
                }
                UIA_ButtonControlTypeId => "AXButton",
                UIA_ListItemControlTypeId => "AXRow",
                UIA_DataItemControlTypeId => "AXCell",
                UIA_MenuItemControlTypeId => "AXMenuItem",
                UIA_TextControlTypeId => "AXStaticText",
                UIA_TreeItemControlTypeId => "AXOutlineRow",
                UIA_GroupControlTypeId => "AXGroup",
                UIA_WindowControlTypeId => "AXWindow",
                _ => "AXUnknown",
            }
        }

        /// A place for writing: its text is read. Never a password box,
        /// and never a whole web page.
        fn takes_text(&self) -> bool {
            !self.is_password() && (UIA_CONTROLTYPE_ID(self.kind()) == UIA_EditControlTypeId || self.editable() == Some(true))
        }

        fn value(&self) -> Option<String> {
            if !self.takes_text() {
                return None;
            }
            // The text side first: the caret is counted over the same text.
            if let Some(t) = self.text_pattern() {
                if let Ok(s) = unsafe { t.DocumentRange().and_then(|d| d.GetText(-1)) } {
                    return Some(lines(s.to_string()));
                }
            }
            let v = unsafe { self.value_pattern()?.CurrentValue() }.ok()?;
            Some(lines(v.to_string()))
        }

        /// The first selection (an empty one is the caret), with the text
        /// before it.
        fn selection(&self) -> Option<(IUIAutomationTextRange, IUIAutomationTextRange)> {
            if !self.takes_text() {
                return None;
            }
            let t = self.text_pattern()?;
            unsafe {
                let all = t.GetSelection().ok()?;
                if all.Length().ok()? < 1 {
                    return None;
                }
                let sel = all.GetElement(0).ok()?;
                let before = t.DocumentRange().ok()?.Clone().ok()?;
                before.MoveEndpointByRange(TextPatternRangeEndpoint_End, &sel, TextPatternRangeEndpoint_Start).ok()?;
                Some((before, sel))
            }
        }

        fn range_text(r: &IUIAutomationTextRange) -> Option<String> {
            unsafe { r.GetText(-1) }.ok().map(|b: BSTR| lines(b.to_string()))
        }

        pub fn string_attribute(&self, name: &str) -> Result<Option<String>, ()> {
            let filled = |s: Option<String>| s.filter(|s| !s.is_empty());
            Ok(match (&self.0, name) {
                (Kind::App(pid), "AXTitle") => filled(Some(app_name(*pid))),
                (Kind::App(_), "AXRole") => Some(self.role().to_string()),
                (Kind::App(_), _) => None,
                (_, "AXRole") => Some(self.role().to_string()),
                (_, "AXValue") => self.value(),
                (_, "AXTitle") => filled(self.name()),
                (_, "AXHelp") => filled(self.property(UIA_HelpTextPropertyId).and_then(|v| BSTR::try_from(&v).ok()).map(|b| b.to_string())),
                (_, "AXDescription") => {
                    if with_uia(|u| Some(u.describes)) != Some(true) {
                        None
                    } else {
                        filled(self.property(UIA_FullDescriptionPropertyId).and_then(|v| BSTR::try_from(&v).ok()).map(|b| b.to_string()))
                    }
                }
                (_, "AXSelectedText") => self.selection().and_then(|(_, sel)| Self::range_text(&sel)),
                // Windows keeps a box's grey hint in its name, not apart.
                _ => None,
            })
        }

        pub fn range_attribute(&self, name: &str) -> Result<Option<AXRange>, ()> {
            if name != "AXSelectedTextRange" {
                return Ok(None);
            }
            Ok(self.selection().and_then(|(before, sel)| Some(AXRange { location: units(&Self::range_text(&before)?), length: units(&Self::range_text(&sel)?) })))
        }

        pub fn set_range_attribute(&self, name: &str, range: AXRange) -> Result<(), ()> {
            if name != "AXSelectedTextRange" || !self.takes_text() {
                return Err(());
            }
            let t = self.text_pattern().ok_or(())?;
            unsafe {
                let doc = t.DocumentRange().map_err(|_| ())?;
                let r = doc.Clone().map_err(|_| ())?;
                let all = units(&Self::range_text(&doc).ok_or(())?);
                if range.location >= all {
                    // The end of the text: where "add it after" types.
                    r.MoveEndpointByRange(TextPatternRangeEndpoint_Start, &doc, TextPatternRangeEndpoint_End).map_err(|_| ())?;
                } else {
                    r.MoveEndpointByRange(TextPatternRangeEndpoint_End, &doc, TextPatternRangeEndpoint_Start).map_err(|_| ())?;
                    r.Move(TextUnit_Character, range.location.max(0) as i32).map_err(|_| ())?;
                }
                r.Select().map_err(|_| ())
            }
        }

        pub fn i64_attribute(&self, name: &str) -> Result<Option<i64>, ()> {
            Ok(match name {
                "AXNumberOfCharacters" => self.value().map(|v| units(&v) as i64),
                _ => None,
            })
        }

        pub fn element_attribute(&self, name: &str) -> Result<Option<AXUIElement>, ()> {
            Ok(match (&self.0, name) {
                (Kind::App(pid), "AXFocusedWindow") => front_window_of(*pid).and_then(of_window),
                (Kind::Node { el, .. }, "AXTitleUIElement") => unsafe { el.CurrentLabeledBy() }.ok().map(|el| AXUIElement(Kind::Node { el, kept: false })),
                _ => None,
            })
        }

        pub fn is_attribute_settable(&self, name: &str) -> Result<bool, ()> {
            Ok(name == "AXValue" && !self.is_password() && self.editable() == Some(true))
        }

        pub fn set_bool_attribute(&self, name: &str, on: bool) -> Result<(), ()> {
            match (&self.0, name, on) {
                (Kind::Node { el, .. }, "AXFocused", true) => unsafe { el.SetFocus() }.map_err(|_| ()),
                // Apps here build their accessibility tree when it is
                // first asked for; there is nothing to switch on.
                _ => Ok(()),
            }
        }

        pub fn point_attribute(&self, name: &str) -> Result<Option<Point>, ()> {
            Ok(if name == "AXPosition" { self.rect().map(|r| Point { x: r.left as f64, y: r.top as f64 }) } else { None })
        }

        pub fn size_attribute(&self, name: &str) -> Result<Option<Size>, ()> {
            Ok(if name == "AXSize" { self.rect().map(|r| Size { width: (r.right - r.left) as f64, height: (r.bottom - r.top) as f64 }) } else { None })
        }

        pub fn children(&self) -> Result<Vec<AXUIElement>, ()> {
            match &self.0 {
                Kind::App(pid) => Ok(top_windows().into_iter().filter(|w| w.pid == *pid && w.on_screen).filter_map(|w| of_window(w.hwnd())).collect()),
                Kind::Node { el, .. } => with_uia(|u| unsafe {
                    let found = el.FindAllBuildCache(TreeScope_Children, &u.view, &u.cache).ok()?;
                    let n = found.Length().ok()?;
                    Some((0..n).filter_map(|i| found.GetElement(i).ok()).map(|el| AXUIElement(Kind::Node { el, kept: true })).collect())
                })
                .ok_or(()),
            }
        }
    }
}

// --------------------------------------------------------------- windows

/// One top-level window, front to back.
pub struct TopWin {
    pub id: usize,
    pub pid: i32,
    pub app: String,
    pub title: String,
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    /// Showing on this desktop now: not minimised, not on another desktop.
    pub on_screen: bool,
}

impl TopWin {
    pub fn hwnd(&self) -> HWND {
        hwnd_of(self.id)
    }
}

pub fn hwnd_of(id: usize) -> HWND {
    HWND(id as *mut c_void)
}

unsafe extern "system" fn collect(hwnd: HWND, into: LPARAM) -> windows::core::BOOL {
    let v = unsafe { &mut *(into.0 as *mut Vec<HWND>) };
    v.push(hwnd);
    true.into()
}

fn pid_of(hwnd: HWND) -> i32 {
    let mut pid = 0u32;
    unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
    pid as i32
}

pub fn foreground_pid() -> Option<i32> {
    let fg = unsafe { GetForegroundWindow() };
    (!fg.is_invalid()).then(|| pid_of(fg)).filter(|p| *p != 0)
}

/// The window of this app the person is in, or its frontmost one.
fn front_window_of(pid: i32) -> Option<HWND> {
    let fg = unsafe { GetForegroundWindow() };
    if !fg.is_invalid() && pid_of(fg) == pid {
        return Some(fg);
    }
    let all = top_windows();
    all.iter().find(|w| w.pid == pid && w.on_screen).or_else(|| all.iter().find(|w| w.pid == pid)).map(|w| w.hwnd())
}

/// The desktop, the taskbar and other parts of Windows itself.
fn is_shell(class: &str) -> bool {
    matches!(class, "Progman" | "WorkerW" | "Shell_TrayWnd" | "Shell_SecondaryTrayWnd" | "Windows.UI.Core.CoreWindow" | "XamlExplorerHostIslandWindow")
}

/// Every real window, front to back: the ones a person can look at and
/// click into. Overlays that take no clicks or focus are left out.
pub fn top_windows() -> Vec<TopWin> {
    use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_CLOAKED};
    let mut found: Vec<HWND> = Vec::new();
    let _ = unsafe { EnumWindows(Some(collect), LPARAM(&mut found as *mut Vec<HWND> as isize)) };
    let mut names: std::collections::HashMap<i32, String> = std::collections::HashMap::new();
    let mut out = Vec::new();
    for hwnd in found {
        unsafe {
            if !IsWindowVisible(hwnd).as_bool() {
                continue;
            }
            let ex = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
            if ex & (WS_EX_TOOLWINDOW.0 | WS_EX_NOACTIVATE.0 | WS_EX_TRANSPARENT.0) != 0 {
                continue;
            }
            let mut class = [0u16; 128];
            let n = GetClassNameW(hwnd, &mut class).max(0) as usize;
            if is_shell(&String::from_utf16_lossy(&class[..n])) {
                continue;
            }
            let mut r = RECT::default();
            if GetWindowRect(hwnd, &mut r).is_err() {
                continue;
            }
            let minimised = IsIconic(hwnd).as_bool();
            let (w, h) = ((r.right - r.left) as f64, (r.bottom - r.top) as f64);
            if !minimised && (w <= 0.0 || h <= 0.0) {
                continue;
            }
            // On another desktop, or an app Windows has put to sleep.
            let mut cloaked = 0u32;
            let _ = DwmGetWindowAttribute(hwnd, DWMWA_CLOAKED, &mut cloaked as *mut u32 as *mut c_void, 4);
            let mut buf = [0u16; 512];
            let n = GetWindowTextW(hwnd, &mut buf).max(0) as usize;
            let title = String::from_utf16_lossy(&buf[..n]);
            let pid = pid_of(hwnd);
            let mut app = names.entry(pid).or_insert_with(|| app_name(pid)).clone();
            // Store apps all run inside one host; the window says which.
            if app.eq_ignore_ascii_case("Application Frame Host") || app.eq_ignore_ascii_case("ApplicationFrameHost") {
                app = title.clone();
            }
            out.push(TopWin { id: hwnd.0 as usize, pid, app, title, x: r.left as f64, y: r.top as f64, width: w, height: h, on_screen: !minimised && cloaked == 0 });
        }
    }
    out
}

fn exe_path(pid: i32) -> Option<String> {
    use windows::Win32::System::Threading::{OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION};
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid as u32).ok()?;
        let mut buf = [0u16; 1024];
        let mut n = buf.len() as u32;
        let got = QueryFullProcessImageNameW(h, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut n);
        let _ = CloseHandle(h);
        got.ok()?;
        Some(String::from_utf16_lossy(&buf[..n as usize]))
    }
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// The name the program gives itself ("Google Chrome"), from its file.
fn file_description(path: &str) -> Option<String> {
    use windows::Win32::Storage::FileSystem::{GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW};
    let wpath = wide(path);
    unsafe {
        let size = GetFileVersionInfoSizeW(PCWSTR(wpath.as_ptr()), None);
        if size == 0 {
            return None;
        }
        let mut data = vec![0u8; size as usize];
        GetFileVersionInfoW(PCWSTR(wpath.as_ptr()), None, size, data.as_mut_ptr() as *mut c_void).ok()?;
        let mut p: *mut c_void = std::ptr::null_mut();
        let mut len = 0u32;
        let key = wide("\\VarFileInfo\\Translation");
        if !VerQueryValueW(data.as_ptr() as *const c_void, PCWSTR(key.as_ptr()), &mut p, &mut len).as_bool() || p.is_null() || len < 4 {
            return None;
        }
        let pair = std::slice::from_raw_parts(p as *const u16, 2);
        let key = wide(&format!("\\StringFileInfo\\{:04x}{:04x}\\FileDescription", pair[0], pair[1]));
        let mut p: *mut c_void = std::ptr::null_mut();
        let mut len = 0u32;
        if !VerQueryValueW(data.as_ptr() as *const c_void, PCWSTR(key.as_ptr()), &mut p, &mut len).as_bool() || p.is_null() || len == 0 {
            return None;
        }
        let text = std::slice::from_raw_parts(p as *const u16, len as usize);
        let s = String::from_utf16_lossy(text).trim_matches(|c: char| c == '\0' || c.is_whitespace()).to_string();
        (!s.is_empty()).then_some(s)
    }
}

/// An app's name as a person knows it: what the program calls itself, or
/// else its file name without ".exe". Empty when it cannot be asked.
pub fn app_name(pid: i32) -> String {
    let Some(path) = exe_path(pid) else { return String::new() };
    file_description(&path).unwrap_or_else(|| std::path::Path::new(&path).file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default())
}

/// An app's file name without ".exe" ("chrome"): a second name it may be
/// asked for by.
pub fn exe_stem(pid: i32) -> String {
    exe_path(pid).and_then(|p| std::path::Path::new(&p).file_stem().map(|s| s.to_string_lossy().to_string())).unwrap_or_default()
}

/// Asks Windows to put this window in front. Windows only lets the app in
/// front hand over the keyboard, so Jelly joins that app's input for the
/// moment of asking. The caller checks that it took.
pub fn bring_to_front(id: usize) {
    use windows::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
    let hwnd = hwnd_of(id);
    unsafe {
        if IsIconic(hwnd).as_bool() {
            let _ = ShowWindow(hwnd, SW_RESTORE);
        }
        let fg = GetForegroundWindow();
        let theirs = if fg.is_invalid() { 0 } else { GetWindowThreadProcessId(fg, None) };
        let mine = GetCurrentThreadId();
        let joined = theirs != 0 && theirs != mine && AttachThreadInput(mine, theirs, true).as_bool();
        let _ = BringWindowToTop(hwnd);
        let _ = SetForegroundWindow(hwnd);
        if joined {
            let _ = AttachThreadInput(mine, theirs, false);
        }
    }
}

/// The second try, when the plain request did not take: two taps of Alt
/// lift Windows' hold on the front app (the second closes the menu the
/// first may open), and the window is asked forward again.
pub fn bring_to_front_harder(id: usize) {
    let tap = || {
        let run = vec![key(VK_LMENU, false), key(VK_LMENU, true)];
        unsafe { SendInput(&run, std::mem::size_of::<INPUT>() as i32) };
    };
    tap();
    tap();
    unsafe {
        let _ = SetForegroundWindow(hwnd_of(id));
    }
}

// ---------------------------------------------------------------- pictures

fn imaging() -> Option<windows::Win32::Graphics::Imaging::IWICImagingFactory> {
    com_ready();
    unsafe { CoCreateInstance(&windows::Win32::Graphics::Imaging::CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER) }.ok()
}

/// A picture of one window as a JPEG file at `path`, no wider than
/// `max_width`. Err is for the log.
pub fn window_jpeg(id: usize, max_width: u32, path: &std::path::Path) -> Result<(), String> {
    use windows::Win32::Graphics::Gdi::*;
    use windows::Win32::Graphics::Imaging::*;
    use windows::Win32::Storage::Xps::{PrintWindow, PRINT_WINDOW_FLAGS};
    let hwnd = hwnd_of(id);
    let factory = imaging().ok_or("imaging did not start")?;
    unsafe {
        let mut r = RECT::default();
        GetWindowRect(hwnd, &mut r).map_err(|e| e.to_string())?;
        let (w, h) = (r.right - r.left, r.bottom - r.top);
        if w <= 0 || h <= 0 {
            return Err("the window has no size".into());
        }
        let screen = GetDC(None);
        let mem = CreateCompatibleDC(Some(screen));
        let bitmap = CreateCompatibleBitmap(screen, w, h);
        let old = SelectObject(mem, HGDIOBJ(bitmap.0));
        // 2: the window as it draws itself, hardware-drawn parts included
        // (a browser's page is black without it).
        let mut drawn = PrintWindow(hwnd, mem, PRINT_WINDOW_FLAGS(2)).as_bool();
        if !drawn {
            drawn = BitBlt(mem, 0, 0, w, h, Some(screen), r.left, r.top, SRCCOPY).is_ok();
        }
        SelectObject(mem, old);
        let made = if drawn { factory.CreateBitmapFromHBITMAP(bitmap, HPALETTE::default(), WICBitmapIgnoreAlpha).map_err(|e| e.to_string()) } else { Err("the window could not be drawn".to_string()) };
        let _ = DeleteObject(HGDIOBJ(bitmap.0));
        let _ = DeleteDC(mem);
        ReleaseDC(None, screen);
        let source: IWICBitmapSource = made?.cast().map_err(|e| e.to_string())?;
        let (mut ow, mut oh) = (w as u32, h as u32);
        let source = if ow > max_width {
            oh = (oh as u64 * max_width as u64 / ow as u64).max(1) as u32;
            ow = max_width;
            let scaler = factory.CreateBitmapScaler().map_err(|e| e.to_string())?;
            scaler.Initialize(&source, ow, oh, WICBitmapInterpolationModeFant).map_err(|e| e.to_string())?;
            scaler.cast::<IWICBitmapSource>().map_err(|e| e.to_string())?
        } else {
            source
        };
        let wpath = wide(&path.to_string_lossy());
        let stream = factory.CreateStream().map_err(|e| e.to_string())?;
        // GENERIC_WRITE
        stream.InitializeFromFilename(PCWSTR(wpath.as_ptr()), 0x4000_0000).map_err(|e| e.to_string())?;
        let encoder = factory.CreateEncoder(&GUID_ContainerFormatJpeg, std::ptr::null()).map_err(|e| e.to_string())?;
        encoder.Initialize(&stream, WICBitmapEncoderNoCache).map_err(|e| e.to_string())?;
        let mut frame: Option<IWICBitmapFrameEncode> = None;
        let mut options = None;
        encoder.CreateNewFrame(&mut frame, &mut options).map_err(|e| e.to_string())?;
        let frame = frame.ok_or("no frame")?;
        frame.Initialize(options.as_ref()).map_err(|e| e.to_string())?;
        frame.SetSize(ow, oh).map_err(|e| e.to_string())?;
        let mut format = GUID_WICPixelFormat24bppBGR;
        frame.SetPixelFormat(&mut format).map_err(|e| e.to_string())?;
        frame.WriteSource(&source, std::ptr::null()).map_err(|e| e.to_string())?;
        frame.Commit().map_err(|e| e.to_string())?;
        encoder.Commit().map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// Any picture's bytes (PNG, JPEG) as rows of blue, green, red and one
/// spare byte, top row first: (width, height, pixels).
pub fn decode_picture(bytes: &[u8]) -> Option<(u32, u32, Vec<u8>)> {
    use windows::Win32::Graphics::Imaging::*;
    let factory = imaging()?;
    unsafe {
        let stream = factory.CreateStream().ok()?;
        stream.InitializeFromMemory(bytes).ok()?;
        let decoder = factory.CreateDecoderFromStream(&stream, std::ptr::null(), WICDecodeMetadataCacheOnDemand).ok()?;
        let frame = decoder.GetFrame(0).ok()?;
        let conv = factory.CreateFormatConverter().ok()?;
        conv.Initialize(&frame, &GUID_WICPixelFormat32bppBGR, WICBitmapDitherTypeNone, None, 0.0, WICBitmapPaletteTypeCustom).ok()?;
        let (mut w, mut h) = (0u32, 0u32);
        conv.GetSize(&mut w, &mut h).ok()?;
        if w == 0 || h == 0 || (w as u64 * h as u64) > 120_000_000 {
            return None;
        }
        let mut px = vec![0u8; w as usize * h as usize * 4];
        conv.CopyPixels(std::ptr::null(), w * 4, &mut px).ok()?;
        Some((w, h, px))
    }
}
