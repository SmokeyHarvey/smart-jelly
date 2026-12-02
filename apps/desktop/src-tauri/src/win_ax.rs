//! Windows: the screen is read through UI Automation, behind the names
//! the capture code already uses for macOS Accessibility.
//!
//! `capture.rs` is five thousand lines of walk rules and chat grammars
//! learned from live apps. Rather than write them twice, this file gives
//! Windows the same small surface the Mac crates give (`AXUIElement`,
//! the running apps, the notification stream), so those rules run
//! unchanged and what is stored has one shape on both systems. What an
//! element means in Mac words is decided in `ax_map.rs`.
//!
//! Every element comes with its properties already fetched (a cache
//! request), and a parent's children arrive in one call, so a walk costs
//! one round trip per parent instead of several per node.

use super::ax_map::{self, Props};
use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{mpsc, Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};
use windows::core::{Interface, BOOL, BSTR, PCWSTR, PWSTR};
use windows::Win32::Foundation::{CloseHandle, HWND, LPARAM, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_CLOAKED};
use windows::Win32::Storage::FileSystem::{GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW};
use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED};
use windows::Win32::System::Threading::{GetCurrentThreadId, OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION};
use windows::Win32::UI::Accessibility::*;
use windows::Win32::UI::WindowsAndMessaging::*;

// ---------------------------------------------------------------------
// UI Automation, one client per thread
// ---------------------------------------------------------------------

struct Uia {
    automation: IUIAutomation,
    /// The properties every element is fetched with.
    cache: IUIAutomationCacheRequest,
    everything: IUIAutomationCondition,
}

/// How long a read waits for another app, in milliseconds (0: the system's).
static TIMEOUT_MS: AtomicU32 = AtomicU32::new(0);

impl Uia {
    fn new() -> Option<Self> {
        // SAFETY: plain COM set-up on this thread. A thread that already
        // chose another COM mode keeps it; the calls below still work.
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            let automation: IUIAutomation = CoCreateInstance(&CUIAutomation8, None, CLSCTX_INPROC_SERVER)
                .or_else(|_| CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER))
                .ok()?;
            let cache = automation.CreateCacheRequest().ok()?;
            for id in [
                UIA_ControlTypePropertyId,
                UIA_NamePropertyId,
                UIA_ValueValuePropertyId,
                UIA_ClassNamePropertyId,
                UIA_AriaRolePropertyId,
                UIA_FrameworkIdPropertyId,
                UIA_LandmarkTypePropertyId,
                UIA_IsPasswordPropertyId,
                UIA_IsTextPatternAvailablePropertyId,
                UIA_BoundingRectanglePropertyId,
                UIA_AutomationIdPropertyId,
            ] {
                let _ = cache.AddProperty(id);
            }
            // Every element, not only the ones a screen reader stops on:
            // a page's text nodes are in the raw view.
            if let Ok(raw) = automation.RawViewCondition() {
                let _ = cache.SetTreeFilter(&raw);
            }
            let _ = cache.SetAutomationElementMode(AutomationElementMode_Full);
            let everything = automation.CreateTrueCondition().ok()?;
            let uia = Uia { automation, cache, everything };
            uia.apply_timeout();
            Some(uia)
        }
    }

    fn apply_timeout(&self) {
        let ms = TIMEOUT_MS.load(Ordering::Relaxed);
        if ms == 0 {
            return;
        }
        if let Ok(a2) = self.automation.cast::<IUIAutomation2>() {
            // SAFETY: plain setters on a live client.
            unsafe {
                let _ = a2.SetConnectionTimeout(ms);
                let _ = a2.SetTransactionTimeout(ms);
            }
        }
    }
}

thread_local! {
    static UIA: Option<Uia> = Uia::new();
}

fn with_uia<T>(f: impl FnOnce(&Uia) -> Option<T>) -> Option<T> {
    UIA.with(|u| u.as_ref().and_then(f))
}

/// What a cached element says about itself.
fn props_of(el: &IUIAutomationElement) -> (Props, String) {
    let text = |r: windows::core::Result<BSTR>| r.map(|b| b.to_string()).unwrap_or_default();
    // SAFETY: reads of properties fetched with the element; no round trip.
    unsafe {
        let variant = |id| el.GetCachedPropertyValue(id).ok();
        let rect: RECT = el.CachedBoundingRectangle().unwrap_or_default();
        let props = Props {
            control_type: el.CachedControlType().map(|c| c.0).unwrap_or(0),
            name: text(el.CachedName()),
            value: variant(UIA_ValueValuePropertyId).and_then(|v| BSTR::try_from(&v).ok()).map(|b| b.to_string()).unwrap_or_default(),
            class_name: text(el.CachedClassName()),
            aria_role: text(el.CachedAriaRole()),
            framework: text(el.CachedFrameworkId()),
            landmark: variant(UIA_LandmarkTypePropertyId).and_then(|v| i32::try_from(&v).ok()).unwrap_or(0),
            // Unknown counts as a password: never read what might be one.
            is_password: el.CachedIsPassword().map(|b| b.as_bool()).unwrap_or(true),
            has_text_pattern: variant(UIA_IsTextPatternAvailablePropertyId).and_then(|v| bool::try_from(&v).ok()).unwrap_or(false),
            width: (rect.right - rect.left).max(0) as f64,
            height: (rect.bottom - rect.top).max(0) as f64,
        };
        (props, text(el.CachedAutomationId()))
    }
}

// ---------------------------------------------------------------------
// Windows and the programs that own them
// ---------------------------------------------------------------------

fn hwnd_of(h: isize) -> HWND {
    HWND(h as *mut c_void)
}

fn window_text(h: isize) -> String {
    let mut buf = [0u16; 1024];
    // SAFETY: the buffer is ours and its length is passed.
    let n = unsafe { GetWindowTextW(hwnd_of(h), &mut buf) };
    String::from_utf16_lossy(&buf[..n.max(0) as usize])
}

fn window_pid(h: isize) -> u32 {
    let mut pid = 0u32;
    // SAFETY: writes one u32.
    unsafe { GetWindowThreadProcessId(hwnd_of(h), Some(&mut pid)) };
    pid
}

unsafe extern "system" fn collect_window(hwnd: HWND, lparam: LPARAM) -> BOOL {
    // SAFETY: `lparam` is the Vec the caller passed for exactly this.
    let out = unsafe { &mut *(lparam.0 as *mut Vec<isize>) };
    out.push(hwnd.0 as isize);
    BOOL(1)
}

/// A program's full path.
pub fn exe_path(pid: u32) -> Option<String> {
    // SAFETY: a query handle, closed before returning; the buffer is ours.
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = [0u16; 1024];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(handle, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len).is_ok();
        let _ = CloseHandle(handle);
        ok.then(|| String::from_utf16_lossy(&buf[..len as usize]))
    }
}

fn file_stem(path: &str) -> String {
    std::path::Path::new(path).file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default()
}

/// The process a window belongs to. A Store app's window is held by a
/// shared frame host; the app itself owns a window inside it.
fn owner_pid(h: isize) -> u32 {
    let pid = window_pid(h);
    let hosted = exe_path(pid).is_some_and(|p| file_stem(&p).eq_ignore_ascii_case("ApplicationFrameHost"));
    if !hosted {
        return pid;
    }
    let mut inside: Vec<isize> = Vec::new();
    // SAFETY: the callback only pushes into `inside`, which outlives the call.
    unsafe {
        let _ = EnumChildWindows(Some(hwnd_of(h)), Some(collect_window), LPARAM(&mut inside as *mut Vec<isize> as isize));
    }
    inside.into_iter().map(window_pid).find(|p| *p != 0 && *p != pid).unwrap_or(pid)
}

/// The windows a person can see, front to back.
fn top_windows() -> Vec<isize> {
    let mut all: Vec<isize> = Vec::new();
    // SAFETY: the callback only pushes into `all`, which outlives the call.
    unsafe {
        let _ = EnumWindows(Some(collect_window), LPARAM(&mut all as *mut Vec<isize> as isize));
    }
    all.into_iter()
        .filter(|h| {
            let hwnd = hwnd_of(*h);
            // SAFETY: plain queries about a window handle.
            unsafe {
                if !IsWindowVisible(hwnd).as_bool() || GetWindowTextLengthW(hwnd) == 0 {
                    return false;
                }
                if GetWindowLongW(hwnd, GWL_EXSTYLE) as u32 & WS_EX_TOOLWINDOW.0 != 0 {
                    return false;
                }
                // Windows keeps hidden "cloaked" windows for Store apps
                // and other desktops; nobody is looking at those.
                let mut cloaked = 0u32;
                let _ = DwmGetWindowAttribute(hwnd, DWMWA_CLOAKED, &mut cloaked as *mut u32 as *mut c_void, 4);
                cloaked == 0
            }
        })
        .collect()
}

fn front_window() -> Option<isize> {
    // SAFETY: plain queries.
    let h = unsafe {
        let front = GetForegroundWindow();
        if front.0.is_null() {
            return None;
        }
        let root = GetAncestor(front, GA_ROOT);
        if root.0.is_null() { front } else { root }
    };
    Some(h.0 as isize)
}

/// The process in front, or 0.
pub fn front_pid() -> i32 {
    front_window().map(|h| owner_pid(h) as i32).unwrap_or(0)
}

/// The name a program gives itself ("Google Chrome", "Slack"), from its
/// file's description; the file's own name when it has none.
fn friendly_name(path: &str) -> String {
    static NAMES: Mutex<Option<HashMap<String, String>>> = Mutex::new(None);
    if let Some(known) = NAMES.lock().unwrap().get_or_insert_with(HashMap::new).get(path) {
        return known.clone();
    }
    let name = file_description(path).map(|d| d.trim().to_string()).filter(|d| !d.is_empty()).unwrap_or_else(|| file_stem(path));
    NAMES.lock().unwrap().get_or_insert_with(HashMap::new).insert(path.to_string(), name.clone());
    name
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

fn file_description(path: &str) -> Option<String> {
    let file = wide(path);
    // SAFETY: the version block is copied into `data`; the pointers
    // `VerQueryValueW` hands back point inside it and are read before it
    // is dropped, within the lengths it reports.
    unsafe {
        let size = GetFileVersionInfoSizeW(PCWSTR(file.as_ptr()), None);
        if size == 0 {
            return None;
        }
        let mut data = vec![0u8; size as usize];
        GetFileVersionInfoW(PCWSTR(file.as_ptr()), None, size, data.as_mut_ptr() as *mut c_void).ok()?;
        let mut at: *mut c_void = std::ptr::null_mut();
        let mut len = 0u32;
        let langs = wide("\\VarFileInfo\\Translation");
        if !VerQueryValueW(data.as_ptr() as *const c_void, PCWSTR(langs.as_ptr()), &mut at, &mut len).as_bool() || at.is_null() || len < 4 {
            return None;
        }
        let pair = std::slice::from_raw_parts(at as *const u16, 2);
        let key = wide(&format!("\\StringFileInfo\\{:04x}{:04x}\\FileDescription", pair[0], pair[1]));
        let mut text: *mut c_void = std::ptr::null_mut();
        let mut chars = 0u32;
        if !VerQueryValueW(data.as_ptr() as *const c_void, PCWSTR(key.as_ptr()), &mut text, &mut chars).as_bool() || text.is_null() || chars == 0 {
            return None;
        }
        let units = std::slice::from_raw_parts(text as *const u16, chars as usize);
        Some(String::from_utf16_lossy(units).trim_end_matches('\0').to_string())
    }
}

// ---------------------------------------------------------------------
// The element
// ---------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct AxError(String);

impl std::fmt::Display for AxError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Size {
    pub width: f64,
    pub height: f64,
}

/// One attribute's value.
#[derive(Debug, Clone)]
pub enum AxValue {
    Missing,
    Text(String),
    Size(Size),
    List(Vec<AxValue>),
}

impl AxValue {
    pub fn as_string(&self) -> Option<String> {
        match self {
            AxValue::Text(s) => Some(s.clone()),
            _ => None,
        }
    }
    pub fn as_size(&self) -> Option<Size> {
        match self {
            AxValue::Size(s) => Some(*s),
            _ => None,
        }
    }
    pub fn as_array(&self) -> Option<Vec<AxValue>> {
        match self {
            AxValue::List(l) => Some(l.clone()),
            _ => None,
        }
    }
    fn text(s: Option<String>) -> AxValue {
        s.map_or(AxValue::Missing, AxValue::Text)
    }
}

/// Kept for the call's shape: every attribute is always tried.
pub struct AXCopyMultipleAttributeOptions;
impl AXCopyMultipleAttributeOptions {
    pub const NONE: Self = Self;
}

struct Loaded {
    el: IUIAutomationElement,
    props: Props,
}

enum Kind {
    System,
    App(u32),
    /// A top-level window. Its title and place come from the window
    /// itself; its element is fetched only when something reads inside.
    Window { hwnd: isize, loaded: OnceLock<Option<Loaded>> },
    Node { loaded: Loaded, window: isize },
}

struct Inner {
    kind: Kind,
    children: OnceLock<Vec<AXUIElement>>,
    title_and_label: OnceLock<(Option<String>, Option<String>)>,
}

// SAFETY: UI Automation's client objects are free-threaded: they may be
// called from any thread that has COM set up, which `with_uia` and
// `Uia::new` see to. `MeetMicWatch` and the capture loop hand elements
// between threads the same way they do on the Mac.
unsafe impl Send for Inner {}
unsafe impl Sync for Inner {}

#[derive(Clone)]
pub struct AXUIElement(Arc<Inner>);

impl AXUIElement {
    fn new(kind: Kind) -> Self {
        AXUIElement(Arc::new(Inner { kind, children: OnceLock::new(), title_and_label: OnceLock::new() }))
    }

    pub fn from_pid(pid: i32) -> Option<Self> {
        (pid > 0).then(|| Self::new(Kind::App(pid as u32)))
    }

    pub fn system_wide() -> Option<Self> {
        Some(Self::new(Kind::System))
    }

    fn window(hwnd: isize) -> Self {
        Self::new(Kind::Window { hwnd, loaded: OnceLock::new() })
    }

    /// How long any read waits for another app, in seconds.
    pub fn set_timeout(&self, seconds: f32) -> Result<(), AxError> {
        TIMEOUT_MS.store((seconds * 1000.0).max(1.0) as u32, Ordering::Relaxed);
        with_uia(|u| {
            u.apply_timeout();
            Some(())
        })
        .ok_or_else(|| AxError("no automation client".into()))
    }

    fn loaded(&self) -> Option<&Loaded> {
        match &self.0.kind {
            Kind::Node { loaded, .. } => Some(loaded),
            Kind::Window { hwnd, loaded } => loaded
                .get_or_init(|| {
                    with_uia(|u| {
                        // SAFETY: one cached fetch of a window's element.
                        let el = unsafe { u.automation.ElementFromHandleBuildCache(hwnd_of(*hwnd), &u.cache) }.ok()?;
                        let (props, _) = props_of(&el);
                        Some(Loaded { el, props })
                    })
                })
                .as_ref(),
            _ => None,
        }
    }

    fn top_window(&self) -> Option<isize> {
        match &self.0.kind {
            Kind::Node { window, .. } => Some(*window),
            Kind::Window { hwnd, .. } => Some(*hwnd),
            _ => None,
        }
    }

    fn app_windows(pid: u32) -> Vec<AXUIElement> {
        top_windows().into_iter().filter(|h| owner_pid(*h) == pid).map(Self::window).collect()
    }

    /// The app's window in front: the one in front of everything when it
    /// is this app's, else its topmost.
    fn app_front_window(pid: u32) -> Option<AXUIElement> {
        if let Some(front) = front_window().filter(|h| owner_pid(*h) == pid) {
            return Some(Self::window(front));
        }
        Self::app_windows(pid).into_iter().next()
    }

    fn children(&self) -> &Vec<AXUIElement> {
        self.0.children.get_or_init(|| match &self.0.kind {
            Kind::System => Vec::new(),
            Kind::App(pid) => Self::app_windows(*pid),
            _ => {
                let Some(loaded) = self.loaded() else { return Vec::new() };
                // Nothing under a password field is ever read.
                if loaded.props.is_password {
                    return Vec::new();
                }
                let window = self.top_window().unwrap_or(0);
                with_uia(|u| {
                    // SAFETY: one call for all the children, each with
                    // its properties cached.
                    unsafe {
                        let found = loaded.el.FindAllBuildCache(TreeScope_Children, &u.everything, &u.cache).ok()?;
                        let n = found.Length().unwrap_or(0);
                        let mut out = Vec::with_capacity(n.max(0) as usize);
                        for i in 0..n {
                            let Ok(el) = found.GetElement(i) else { continue };
                            let (props, _) = props_of(&el);
                            out.push(Self::new(Kind::Node { loaded: Loaded { el, props }, window }));
                        }
                        Some(out)
                    }
                })
                .unwrap_or_default()
            }
        })
    }

    /// The text nodes under this element, a few levels down, for telling
    /// a name that repeats them from a real label.
    fn texts_under(&self, depth: usize, budget: &mut usize, out: &mut Vec<String>) {
        for child in self.children() {
            if *budget == 0 {
                return;
            }
            *budget -= 1;
            let Some(l) = child.loaded() else { continue };
            if ax_map::role(&l.props) == "AXStaticText" {
                out.push(l.props.name.clone());
            } else if depth > 0 {
                child.texts_under(depth - 1, budget, out);
            }
        }
    }

    fn title_and_label(&self) -> &(Option<String>, Option<String>) {
        self.0.title_and_label.get_or_init(|| {
            let Some(l) = self.loaded() else { return (None, None) };
            ax_map::title_and_label(&l.props, || {
                let (mut budget, mut texts) = (40usize, Vec::new());
                self.texts_under(3, &mut budget, &mut texts);
                ax_map::name_is_from_contents(&l.props.name, &texts)
            })
        })
    }

    fn get(&self, attr: &str) -> AxValue {
        match &self.0.kind {
            Kind::System => AxValue::Missing,
            Kind::App(pid) => match attr {
                "AXRole" => AxValue::Text("AXApplication".into()),
                "AXTitle" => AxValue::text(exe_path(*pid).map(|p| friendly_name(&p))),
                _ => AxValue::Missing,
            },
            Kind::Window { hwnd, .. } => match attr {
                "AXRole" => AxValue::Text("AXWindow".into()),
                "AXTitle" => AxValue::Text(window_text(*hwnd)),
                "AXSize" => {
                    let mut r = RECT::default();
                    // SAFETY: writes one RECT.
                    let _ = unsafe { GetWindowRect(hwnd_of(*hwnd), &mut r) };
                    AxValue::Size(Size { width: (r.right - r.left) as f64, height: (r.bottom - r.top) as f64 })
                }
                _ => AxValue::Missing,
            },
            Kind::Node { loaded, window } => {
                let p = &loaded.props;
                match attr {
                    "AXRole" => AxValue::Text(ax_map::role(p).into()),
                    "AXSubrole" => AxValue::text(ax_map::subrole(p, || self.children().is_empty()).map(str::to_string)),
                    "AXTitle" => AxValue::text(self.title_and_label().0.clone()),
                    "AXDescription" => AxValue::text(self.title_and_label().1.clone()),
                    "AXValue" => {
                        let value = ax_map::value(p);
                        // A native document or box keeps its text in the
                        // Text pattern when it has no plain value.
                        let wants_text = matches!(ax_map::role(p), "AXTextArea" | "AXTextField") && !p.is_password && p.has_text_pattern && !ax_map::is_web(p);
                        if wants_text && value.as_deref().is_none_or(str::is_empty) {
                            return AxValue::text(document_text(&loaded.el).or(value));
                        }
                        AxValue::text(value)
                    }
                    "AXSize" => AxValue::Size(Size { width: p.width, height: p.height }),
                    "AXURL" => {
                        let url = ax_map::url(p);
                        if url.is_none() && ax_map::role(p) == "AXWebArea" {
                            return AxValue::text(address_bar(*window));
                        }
                        AxValue::text(url)
                    }
                    "AXDOMClassList" => AxValue::List(ax_map::class_list(p).into_iter().map(AxValue::Text).collect()),
                    // "AXDocument" (the file a window shows) has no
                    // equivalent here: answered as absent.
                    _ => AxValue::Missing,
                }
            }
        }
    }

    pub fn attribute(&self, attr: impl AsRef<str>) -> Result<Option<AxValue>, AxError> {
        Ok(match self.get(attr.as_ref()) {
            AxValue::Missing => None,
            v => Some(v),
        })
    }

    pub fn string_attribute(&self, attr: impl AsRef<str>) -> Result<Option<String>, AxError> {
        Ok(self.get(attr.as_ref()).as_string())
    }

    pub fn copy_multiple_attribute_values(&self, attrs: &[&str], _options: AXCopyMultipleAttributeOptions) -> Result<Vec<AxValue>, AxError> {
        Ok(attrs.iter().map(|a| self.get(a)).collect())
    }

    pub fn element_array_attribute(&self, attr: impl AsRef<str>) -> Result<Vec<AXUIElement>, AxError> {
        match (attr.as_ref(), &self.0.kind) {
            ("AXChildren", _) => Ok(self.children().clone()),
            ("AXWindows", Kind::App(pid)) => Ok(Self::app_windows(*pid)),
            (other, _) => Err(AxError(format!("{other} is not a list here"))),
        }
    }

    pub fn element_attribute(&self, attr: impl AsRef<str>) -> Result<Option<AXUIElement>, AxError> {
        match (attr.as_ref(), &self.0.kind) {
            ("AXFocusedWindow" | "AXMainWindow", Kind::App(pid)) => Ok(Self::app_front_window(*pid)),
            _ => Ok(None),
        }
    }

    /// The Mac asks a Chromium app to build its page tree with two
    /// switches. Windows has none to set: a browser builds the tree when
    /// UI Automation first asks for it, which every read here does.
    pub fn set_bool_attribute(&self, _attr: impl AsRef<str>, _on: bool) -> Result<(), AxError> {
        Ok(())
    }
}

/// A document's whole text through the Text pattern, capped like a file read.
fn document_text(el: &IUIAutomationElement) -> Option<String> {
    const MAX_CHARS: i32 = 300_000;
    // SAFETY: pattern calls on a live element; failures come back as Err.
    unsafe {
        let pattern: IUIAutomationTextPattern = el.GetCurrentPatternAs(UIA_TextPatternId).ok()?;
        let all = pattern.DocumentRange().ok()?;
        all.GetText(MAX_CHARS).ok().map(|b| b.to_string())
    }
}

/// The page's address from the browser's address bar, for a page that
/// does not state it. Looked for in the window's own controls only,
/// never inside the page, and never while the person is typing in it.
fn address_bar(window: isize) -> Option<String> {
    static LAST: Mutex<Option<(isize, String, Instant, Option<String>)>> = Mutex::new(None);
    let title = window_text(window);
    if let Some((w, t, at, found)) = LAST.lock().unwrap().as_ref() {
        if *w == window && *t == title && at.elapsed() < Duration::from_secs(3) {
            return found.clone();
        }
    }
    let found = with_uia(|u| {
        // SAFETY: cached fetches and one focus query on live elements.
        unsafe {
            let root = u.automation.ElementFromHandleBuildCache(hwnd_of(window), &u.cache).ok()?;
            let mut queue = std::collections::VecDeque::from([root]);
            let mut seen = 0usize;
            while let Some(el) = queue.pop_front() {
                seen += 1;
                if seen > 600 {
                    break;
                }
                let (props, automation_id) = props_of(&el);
                // Chrome and Edge name the box by class, Firefox by id.
                if props.control_type == ax_map::CT_EDIT && !props.is_password && (props.class_name == "OmniboxViewViews" || automation_id == "urlbar-input") {
                    if el.CurrentHasKeyboardFocus().map(|b| b.as_bool()).unwrap_or(true) {
                        return None;
                    }
                    return ax_map::address_from_bar(&props.value);
                }
                if props.control_type == ax_map::CT_DOCUMENT {
                    continue;
                }
                if let Ok(kids) = el.FindAllBuildCache(TreeScope_Children, &u.everything, &u.cache) {
                    for i in 0..kids.Length().unwrap_or(0) {
                        if let Ok(k) = kids.GetElement(i) {
                            queue.push_back(k);
                        }
                    }
                }
            }
            None
        }
    });
    *LAST.lock().unwrap() = Some((window, title, Instant::now(), found.clone()));
    found
}

/// Windows asks no permission before another app's screen is read.
pub fn is_process_trusted() -> bool {
    true
}

// ---------------------------------------------------------------------
// The same names the Mac crates use, so `capture.rs` reads one way
// ---------------------------------------------------------------------

pub mod axuielement {
    pub mod prelude {
        pub use super::super::{is_process_trusted, AXCopyMultipleAttributeOptions, AXUIElement};
    }

    pub mod ax_attribute {
        pub const AX_CHILDREN_ATTRIBUTE: &str = "AXChildren";
        pub const AX_DESCRIPTION_ATTRIBUTE: &str = "AXDescription";
        pub const AX_FOCUSED_WINDOW_ATTRIBUTE: &str = "AXFocusedWindow";
        pub const AX_ROLE_ATTRIBUTE: &str = "AXRole";
        pub const AX_SIZE_ATTRIBUTE: &str = "AXSize";
        pub const AX_SUBROLE_ATTRIBUTE: &str = "AXSubrole";
        pub const AX_TITLE_ATTRIBUTE: &str = "AXTitle";
        pub const AX_VALUE_ATTRIBUTE: &str = "AXValue";
        pub const AXURL_ATTRIBUTE: &str = "AXURL";
    }

    pub mod ax_notification {
        pub const AX_FOCUSED_WINDOW_CHANGED_NOTIFICATION: &str = "AXFocusedWindowChanged";
        pub const AX_FOCUSED_UI_ELEMENT_CHANGED_NOTIFICATION: &str = "AXFocusedUIElementChanged";
        pub const AX_TITLE_CHANGED_NOTIFICATION: &str = "AXTitleChanged";
    }

    pub mod async_api {
        pub use super::super::AXNotificationStream;
    }
}

pub mod objc2 {
    pub mod rc {
        /// The Mac drains its temporary objects here; Windows has none.
        pub fn autoreleasepool<T>(f: impl FnOnce(()) -> T) -> T {
            f(())
        }
    }
}

pub mod objc2_app_kit {
    pub use super::{NSRunningApplication, NSWorkspace};
}

pub mod objc2_foundation {
    pub use super::NSBundle;
}

/// The apps with a window on screen, and the one in front.
pub struct NSWorkspace;

impl NSWorkspace {
    #[allow(non_snake_case)]
    pub fn sharedWorkspace() -> Self {
        NSWorkspace
    }

    #[allow(non_snake_case)]
    pub fn frontmostApplication(&self) -> Option<NSRunningApplication> {
        let pid = owner_pid(front_window()?);
        (pid != 0).then(|| NSRunningApplication::of(pid))
    }

    /// One entry per program that owns a visible window, front to back.
    #[allow(non_snake_case)]
    pub fn runningApplications(&self) -> Vec<NSRunningApplication> {
        let mut pids: Vec<u32> = Vec::new();
        for h in top_windows() {
            let pid = owner_pid(h);
            if pid != 0 && !pids.contains(&pid) {
                pids.push(pid);
            }
        }
        pids.into_iter().map(NSRunningApplication::of).collect()
    }
}

pub struct NSRunningApplication {
    pid: u32,
    path: Option<String>,
}

/// Where a program lives.
pub struct BundleUrl(String);

impl BundleUrl {
    pub fn path(&self) -> Option<String> {
        Some(self.0.clone())
    }
}

#[allow(non_snake_case)]
impl NSRunningApplication {
    fn of(pid: u32) -> Self {
        NSRunningApplication { pid, path: exe_path(pid) }
    }

    pub fn processIdentifier(&self) -> i32 {
        self.pid as i32
    }

    pub fn localizedName(&self) -> Option<String> {
        self.path.as_deref().map(friendly_name).filter(|n| !n.is_empty())
    }

    /// The program's file name ("chrome.exe"): what stands for a bundle id.
    pub fn bundleIdentifier(&self) -> Option<String> {
        let path = self.path.as_deref()?;
        std::path::Path::new(path).file_name().map(|n| n.to_string_lossy().to_lowercase())
    }

    /// The folder the program runs from: its helper processes live there
    /// too, which is how the microphone check finds a browser's call.
    pub fn bundleURL(&self) -> Option<BundleUrl> {
        let path = self.path.as_deref()?;
        std::path::Path::new(path).parent().map(|d| BundleUrl(d.to_string_lossy().to_string()))
    }
}

pub struct NSBundle(String);

#[allow(non_snake_case)]
impl NSBundle {
    pub fn mainBundle() -> Self {
        let dir = std::env::current_exe().ok().and_then(|p| p.parent().map(|d| d.to_string_lossy().to_string()));
        NSBundle(dir.unwrap_or_default())
    }

    pub fn bundlePath(&self) -> String {
        self.0.clone()
    }
}

// ---------------------------------------------------------------------
// "Something changed in the front app"
// ---------------------------------------------------------------------

thread_local! {
    static EVENT_TX: RefCell<Option<mpsc::Sender<()>>> = const { RefCell::new(None) };
}

unsafe extern "system" fn on_win_event(_hook: HWINEVENTHOOK, event: u32, _hwnd: HWND, id_object: i32, id_child: i32, _thread: u32, _time: u32) {
    // Names change all over a page; only a window's own title is news.
    if event == EVENT_OBJECT_NAMECHANGE && (id_object != OBJID_WINDOW.0 || id_child != 0) {
        return;
    }
    EVENT_TX.with(|tx| {
        if let Some(tx) = tx.borrow().as_ref() {
            let _ = tx.send(());
        }
    });
}

/// Wakes the capture loop when the app in front moves to another window,
/// another field, or a new title. A thread of its own listens (system
/// event hooks need a message loop); dropping this ends it.
pub struct AXNotificationStream {
    rx: mpsc::Receiver<()>,
    thread: u32,
}

impl AXNotificationStream {
    pub fn subscribe_many(app: &AXUIElement, _notifications: &[&str], _buffer: usize) -> Result<Self, AxError> {
        let Kind::App(pid) = &app.0.kind else {
            return Err(AxError("not an app".into()));
        };
        let pid = *pid;
        let (tx, rx) = mpsc::channel();
        let (ready_tx, ready_rx) = mpsc::channel::<Option<u32>>();
        std::thread::spawn(move || {
            EVENT_TX.with(|slot| *slot.borrow_mut() = Some(tx));
            // SAFETY: hooks are set and removed on this thread, which
            // pumps messages for them until asked to quit.
            unsafe {
                let mut msg = MSG::default();
                // Makes this thread's message queue before its id is
                // handed out, so the quit message can always be posted.
                let _ = PeekMessageW(&mut msg, None, WM_USER, WM_USER, PM_NOREMOVE);
                let hooks: Vec<HWINEVENTHOOK> = [EVENT_SYSTEM_FOREGROUND, EVENT_OBJECT_FOCUS, EVENT_OBJECT_NAMECHANGE]
                    .into_iter()
                    .map(|e| SetWinEventHook(e, e, None, Some(on_win_event), pid, 0, WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS))
                    .filter(|h| !h.0.is_null())
                    .collect();
                if hooks.is_empty() {
                    let _ = ready_tx.send(None);
                    return;
                }
                let _ = ready_tx.send(Some(GetCurrentThreadId()));
                while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
                for h in hooks {
                    let _ = UnhookWinEvent(h);
                }
            }
        });
        match ready_rx.recv_timeout(Duration::from_secs(2)) {
            Ok(Some(thread)) => Ok(AXNotificationStream { rx, thread }),
            _ => Err(AxError("could not listen for changes".into())),
        }
    }

    pub fn try_next(&self) -> Option<()> {
        self.rx.try_recv().ok()
    }
}

impl Drop for AXNotificationStream {
    fn drop(&mut self) {
        // SAFETY: posts a quit to the listening thread's queue.
        unsafe {
            let _ = PostThreadMessageW(self.thread, WM_QUIT, WPARAM(0), LPARAM(0));
        }
    }
}
