//! Putting text in by pasting it: formatted (HTML with headings, bold and
//! bullets, plus a plain copy) or a picture, at the cursor, with ⌘V. The
//! person's own clipboard is put back right after, on every path.
//!
//! Typing key by key (dictation.rs) cannot make a heading or a bullet, and
//! a 3,000 character article took over ten seconds. A paste lands
//! formatted in X Articles, Google Docs, Notion and
//! Gmail, in about a second.
//!
//! Like a key press, ⌘V replaces a selection: the callers check there is
//! none (screen_look's `Selected`) before pasting, except the one place that
//! selects on purpose (`screen_look::format_in_place`).
//!
//! On Windows the same, with Ctrl+V: the words go on the clipboard as
//! plain text and in its "HTML Format", a picture as a bitmap, and what the
//! person had there is put back after (`win` below).

#[cfg(target_os = "macos")]
use objc2_app_kit::{NSPasteboard, NSPasteboardTypeHTML, NSPasteboardTypePNG, NSPasteboardTypeString, NSPasteboardTypeTIFF};
#[cfg(target_os = "macos")]
use objc2_core_graphics::{CGEvent, CGEventFlags, CGEventSource, CGEventSourceStateID, CGEventTapLocation};
#[cfg(target_os = "macos")]
use objc2_foundation::{NSData, NSString};

/// The clipboard as it was: each type of its first item with its bytes.
#[cfg(target_os = "macos")]
struct Saved(Vec<(String, Vec<u8>)>);

#[cfg(target_os = "macos")]
fn save(pb: &NSPasteboard) -> Saved {
    let mut out = Vec::new();
    if let Some(items) = pb.pasteboardItems() {
        if let Some(item) = items.firstObject() {
            for t in item.types().iter() {
                if let Some(data) = item.dataForType(&t) {
                    out.push((t.to_string(), data.to_vec()));
                }
            }
        }
    }
    Saved(out)
}

#[cfg(target_os = "macos")]
fn restore(pb: &NSPasteboard, saved: &Saved) {
    pb.clearContents();
    for (t, bytes) in &saved.0 {
        let data = NSData::with_bytes(bytes);
        let _ = pb.setData_forType(Some(&data), &NSString::from_str(t));
    }
}

/// ⌘ plus one key (a virtual key code): V pastes, A selects all.
#[cfg(target_os = "macos")]
pub fn press_command(code: u16) -> bool {
    let Some(source) = CGEventSource::new(CGEventSourceStateID::HIDSystemState) else { return false };
    for key_down in [true, false] {
        let Some(event) = CGEvent::new_keyboard_event(Some(&source), code, key_down) else { return false };
        CGEvent::set_flags(Some(&event), CGEventFlags::MaskCommand);
        CGEvent::post(CGEventTapLocation::HIDEventTap, Some(&event));
    }
    true
}

#[cfg(target_os = "macos")]
pub const KEY_V: u16 = 9;
#[cfg(target_os = "macos")]
pub const KEY_A: u16 = 0;
#[cfg(target_os = "macos")]
pub const KEY_W: u16 = 13;

/// Ctrl plus one key: where a Mac app takes ⌘, a Windows app takes Ctrl.
#[cfg(windows)]
pub fn press_command(code: u16) -> bool {
    crate::dictation::win_input::press(code, true, false)
}
#[cfg(windows)]
pub const KEY_V: u16 = 0x56;
#[cfg(windows)]
pub const KEY_A: u16 = 0x41;
#[cfg(windows)]
pub const KEY_W: u16 = 0x57;
#[cfg(windows)]
pub use win::{paste_image, paste_text};

/// How long the app has to read the clipboard after ⌘V before it is put
/// back: a web editor reads it a moment after the key.
const READ_WINDOW: std::time::Duration = std::time::Duration::from_millis(600);

/// Pastes at the cursor: `html` when given (formatted), always `plain`
/// alongside it for a box that takes only text. True once ⌘V was pressed.
#[cfg(target_os = "macos")]
pub fn paste_text(html: Option<&str>, plain: &str) -> bool {
    objc2::rc::autoreleasepool(|_| {
        let pb = NSPasteboard::generalPasteboard();
        let saved = save(&pb);
        pb.clearContents();
        let mut ok = true;
        if let Some(h) = html {
            ok &= pb.setString_forType(&NSString::from_str(h), unsafe { NSPasteboardTypeHTML });
        }
        ok &= pb.setString_forType(&NSString::from_str(plain), unsafe { NSPasteboardTypeString });
        let pressed = ok && press_command(KEY_V);
        std::thread::sleep(READ_WINDOW);
        restore(&pb, &saved);
        pressed
    })
}

/// Pastes a picture (PNG or JPEG bytes; TIFF is what every app reads) at
/// the cursor.
#[cfg(target_os = "macos")]
pub fn paste_image(bytes: &[u8], png: bool) -> bool {
    objc2::rc::autoreleasepool(|_| {
        let pb = NSPasteboard::generalPasteboard();
        let saved = save(&pb);
        pb.clearContents();
        let data = NSData::with_bytes(bytes);
        let mut ok = false;
        if png {
            ok |= pb.setData_forType(Some(&data), unsafe { NSPasteboardTypePNG });
        }
        if let Some(tiff) = tiff_of(&data) {
            ok |= pb.setData_forType(Some(&tiff), unsafe { NSPasteboardTypeTIFF });
        }
        let pressed = ok && press_command(KEY_V);
        std::thread::sleep(std::time::Duration::from_millis(1_200));
        restore(&pb, &saved);
        pressed
    })
}

/// Any picture's bytes as TIFF, through NSImage.
#[cfg(target_os = "macos")]
fn tiff_of(data: &NSData) -> Option<objc2::rc::Retained<NSData>> {
    use objc2::AllocAnyThread;
    let img = objc2_app_kit::NSImage::initWithData(objc2_app_kit::NSImage::alloc(), data)?;
    img.TIFFRepresentation()
}

// ----------------------------------------------------------------- windows

/// HTML as the Windows clipboard carries it ("HTML Format"): a short
/// header that says, in bytes, where the page and the piece to paste start
/// and end, then the page. An app that reads the header wrongly pastes
/// nothing, so the numbers are counted from the finished bytes.
#[cfg_attr(not(windows), allow(dead_code))]
pub fn clipboard_html(fragment: &str) -> Vec<u8> {
    const HEAD: &str = "Version:0.9\r\nStartHTML:0000000000\r\nEndHTML:0000000000\r\nStartFragment:0000000000\r\nEndFragment:0000000000\r\n";
    const OPEN: &str = "<html><body><!--StartFragment-->";
    const CLOSE: &str = "<!--EndFragment--></body></html>";
    let start_html = HEAD.len();
    let start_fragment = start_html + OPEN.len();
    let end_fragment = start_fragment + fragment.len();
    let end_html = end_fragment + CLOSE.len();
    format!("Version:0.9\r\nStartHTML:{start_html:010}\r\nEndHTML:{end_html:010}\r\nStartFragment:{start_fragment:010}\r\nEndFragment:{end_fragment:010}\r\n{OPEN}{fragment}{CLOSE}").into_bytes()
}

/// A picture as the Windows clipboard's plain bitmap (a 40-byte header,
/// then the rows bottom row first), from rows of four bytes a pixel given
/// top row first. `None` when the bytes are not that picture.
#[cfg_attr(not(windows), allow(dead_code))]
pub fn clipboard_bitmap(width: u32, height: u32, top_down: &[u8]) -> Option<Vec<u8>> {
    let row = width as usize * 4;
    if row == 0 || height == 0 || top_down.len() != row * height as usize {
        return None;
    }
    let mut out = Vec::with_capacity(40 + top_down.len());
    out.extend(40u32.to_le_bytes());
    out.extend((width as i32).to_le_bytes());
    out.extend((height as i32).to_le_bytes());
    out.extend(1u16.to_le_bytes()); // planes
    out.extend(32u16.to_le_bytes()); // bits a pixel
    out.extend(0u32.to_le_bytes()); // not compressed
    out.extend((top_down.len() as u32).to_le_bytes());
    out.extend([0u8; 16]); // resolution and palette: unused
    for r in (0..height as usize).rev() {
        out.extend(&top_down[r * row..(r + 1) * row]);
    }
    Some(out)
}

/// Plain text as the Windows clipboard keeps it: UTF-16, lines ended
/// CR LF (an older plain box shows a bare line feed as nothing), then a
/// zero.
#[cfg_attr(not(windows), allow(dead_code))]
pub fn clipboard_text(plain: &str) -> Vec<u8> {
    let crlf = plain.replace("\r\n", "\n").replace('\r', "\n").replace('\n', "\r\n");
    crlf.encode_utf16().chain(std::iter::once(0)).flat_map(|u| u.to_le_bytes()).collect()
}

#[cfg(windows)]
mod win {
    use super::{clipboard_bitmap, clipboard_html, clipboard_text, press_command, KEY_V, READ_WINDOW};
    use windows::core::w;
    use windows::Win32::Foundation::{GlobalFree, HANDLE, HGLOBAL};
    use windows::Win32::System::DataExchange::{CloseClipboard, EmptyClipboard, EnumClipboardFormats, GetClipboardData, OpenClipboard, RegisterClipboardFormatW, SetClipboardData};
    use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock, GMEM_MOVEABLE};

    const CF_UNICODETEXT: u32 = 13;
    const CF_DIB: u32 = 8;

    /// The clipboard as it was: each kind on it with its bytes.
    struct Saved(Vec<(u32, Vec<u8>)>);

    /// Another app may hold the clipboard for a moment: asked a few times.
    fn open() -> bool {
        for _ in 0..15 {
            if unsafe { OpenClipboard(None) }.is_ok() {
                return true;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        false
    }

    /// Kinds that are drawing handles, not bytes: they cannot be copied
    /// out, and Windows makes them again from the bitmap bytes that can.
    fn is_bytes(format: u32) -> bool {
        !matches!(format, 2 | 3 | 9 | 14 | 0x80 | 0x82 | 0x83 | 0x8E | 0x200..=0x2FF | 0x300..=0x3FF)
    }

    /// With the clipboard open.
    fn save() -> Saved {
        let mut out = Vec::new();
        let mut format = 0u32;
        loop {
            format = unsafe { EnumClipboardFormats(format) };
            if format == 0 {
                break;
            }
            if !is_bytes(format) {
                continue;
            }
            unsafe {
                let Ok(h) = GetClipboardData(format) else { continue };
                let mem = HGLOBAL(h.0);
                let size = GlobalSize(mem);
                let p = GlobalLock(mem) as *const u8;
                if p.is_null() {
                    continue;
                }
                if size > 0 {
                    out.push((format, std::slice::from_raw_parts(p, size).to_vec()));
                }
                let _ = GlobalUnlock(mem);
            }
        }
        Saved(out)
    }

    /// With the clipboard open: one kind of content, handed to Windows.
    fn put(format: u32, bytes: &[u8]) -> bool {
        unsafe {
            let Ok(mem) = GlobalAlloc(GMEM_MOVEABLE, bytes.len().max(1)) else { return false };
            let p = GlobalLock(mem) as *mut u8;
            if p.is_null() {
                let _ = GlobalFree(Some(mem));
                return false;
            }
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), p, bytes.len());
            let _ = GlobalUnlock(mem);
            // Windows owns the memory once it takes it.
            if SetClipboardData(format, Some(HANDLE(mem.0))).is_err() {
                let _ = GlobalFree(Some(mem));
                return false;
            }
            true
        }
    }

    /// With the clipboard open: Jelly's text or picture is there for a
    /// second, and is not theirs to find in clipboard history or on their
    /// other devices.
    fn keep_out_of_history() {
        unsafe {
            put(RegisterClipboardFormatW(w!("ExcludeClipboardContentFromMonitorProcessing")), &[0]);
            put(RegisterClipboardFormatW(w!("CanIncludeInClipboardHistory")), &0u32.to_le_bytes());
            put(RegisterClipboardFormatW(w!("CanUploadToCloudClipboard")), &0u32.to_le_bytes());
        }
    }

    fn restore(saved: &Saved) {
        if !open() {
            println!("[paste] the clipboard was busy; what was on it could not be put back");
            return;
        }
        unsafe {
            let _ = EmptyClipboard();
            for (format, bytes) in &saved.0 {
                put(*format, bytes);
            }
            let _ = CloseClipboard();
        }
    }

    /// Puts `fill`'s content on the clipboard, presses Ctrl+V, gives the
    /// app `read_for` to take it, and puts back what the person had.
    fn paste_with(fill: impl FnOnce() -> bool, read_for: std::time::Duration) -> bool {
        if !open() {
            println!("[paste] the clipboard was busy; nothing pasted");
            return false;
        }
        let saved = save();
        let ok = unsafe {
            let _ = EmptyClipboard();
            let ok = fill();
            keep_out_of_history();
            let _ = CloseClipboard();
            ok
        };
        let pressed = ok && press_command(KEY_V);
        std::thread::sleep(read_for);
        restore(&saved);
        pressed
    }

    /// Pastes at the cursor: `html` when given (formatted), always `plain`
    /// alongside it for a box that takes only text. True once Ctrl+V was
    /// pressed.
    pub fn paste_text(html: Option<&str>, plain: &str) -> bool {
        paste_with(
            || {
                let mut ok = true;
                if let Some(h) = html {
                    let mut bytes = clipboard_html(h);
                    bytes.push(0);
                    ok &= put(unsafe { RegisterClipboardFormatW(w!("HTML Format")) }, &bytes);
                }
                ok & put(CF_UNICODETEXT, &clipboard_text(plain))
            },
            READ_WINDOW,
        )
    }

    /// Pastes a picture (PNG or JPEG bytes) at the cursor: as a plain
    /// bitmap, which every app reads, and as the PNG itself when it is one.
    pub fn paste_image(bytes: &[u8], png: bool) -> bool {
        let bitmap = crate::dictation::win_input::decode_picture(bytes).and_then(|(w, h, px)| clipboard_bitmap(w, h, &px));
        let is_png = png && bytes.starts_with(&[0x89, b'P', b'N', b'G']);
        paste_with(
            || {
                let mut ok = false;
                if is_png {
                    ok |= put(unsafe { RegisterClipboardFormatW(w!("PNG")) }, bytes);
                }
                if let Some(b) = &bitmap {
                    ok |= put(CF_DIB, b);
                }
                ok
            },
            std::time::Duration::from_millis(1_200),
        )
    }
}

// ---------------------------------------------------------------- markdown

/// A piece as Jelly writes it ("# Heading", "**bold**", "- point", "1. step",
/// blank lines between paragraphs) as HTML for a paste, and as plain text
/// with the marks taken out for a box that takes only text.
pub fn markdown(src: &str) -> (String, String) {
    let mut html = String::new();
    let mut plain: Vec<String> = Vec::new();
    let mut list: Option<&'static str> = None;
    let close = |html: &mut String, list: &mut Option<&'static str>| {
        if let Some(tag) = list.take() {
            html.push_str(&format!("</{tag}>"));
        }
    };
    for raw in src.replace("\r\n", "\n").lines() {
        let line = raw.trim_end();
        let t = line.trim_start();
        if t.is_empty() {
            close(&mut html, &mut list);
            if plain.last().is_some_and(|l| !l.is_empty()) {
                plain.push(String::new());
            }
            continue;
        }
        let level = t.chars().take_while(|c| *c == '#').count();
        if (1..=6).contains(&level) && t[level..].starts_with(' ') {
            close(&mut html, &mut list);
            let text = t[level..].trim();
            let tag = if level <= 1 { "h1" } else if level == 2 { "h2" } else { "h3" };
            html.push_str(&format!("<{tag}>{}</{tag}>", inline(text)));
            plain.push(strip(text));
            continue;
        }
        let bullet = ["- ", "* ", "• "].iter().find_map(|m| t.strip_prefix(m));
        let numbered = t.split_once(". ").filter(|(n, _)| !n.is_empty() && n.len() <= 3 && n.chars().all(|c| c.is_ascii_digit())).map(|(_, rest)| rest);
        if let Some(item) = bullet.or(numbered) {
            let tag = if bullet.is_some() { "ul" } else { "ol" };
            if list != Some(tag) {
                close(&mut html, &mut list);
                html.push_str(&format!("<{tag}>"));
                list = Some(tag);
            }
            html.push_str(&format!("<li>{}</li>", inline(item)));
            plain.push(format!("{} {}", if bullet.is_some() { "•" } else { "-" }, strip(item)));
            continue;
        }
        close(&mut html, &mut list);
        html.push_str(&format!("<p>{}</p>", inline(t)));
        plain.push(strip(t));
    }
    close(&mut html, &mut list);
    while plain.last().is_some_and(|l| l.is_empty()) {
        plain.pop();
    }
    (format!("<meta charset=\"utf-8\">{html}"), plain.join("\n"))
}

fn escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

/// **bold** and *italic* inside a line.
fn inline(s: &str) -> String {
    let e = escape(s);
    let mut out = String::new();
    let mut rest = e.as_str();
    while let Some(i) = rest.find("**") {
        let Some(j) = rest[i + 2..].find("**") else { break };
        out.push_str(&rest[..i]);
        out.push_str(&format!("<strong>{}</strong>", &rest[i + 2..i + 2 + j]));
        rest = &rest[i + 2 + j + 2..];
    }
    out.push_str(rest);
    out
}

/// The words without the marks.
pub fn strip(s: &str) -> String {
    s.replace("**", "").replace("__", "")
}

/// The words of a text, lowercased, marks and punctuation off: what a
/// reformat must keep.
pub fn words(s: &str) -> Vec<String> {
    s.split_whitespace()
        .map(|w| w.trim_matches(|c: char| !c.is_alphanumeric()).to_lowercase())
        .filter(|w| !w.is_empty())
        .collect()
}

/// The share of `original`'s words still present in `after` (counted with
/// repeats): 1.0 when every word is kept.
pub fn kept_share(original: &str, after: &str) -> f64 {
    let mut have: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    for w in words(after) {
        *have.entry(w).or_default() += 1;
    }
    let orig = words(original);
    if orig.is_empty() {
        return 1.0;
    }
    let mut kept = 0usize;
    for w in &orig {
        if let Some(n) = have.get_mut(w) {
            if *n > 0 {
                *n -= 1;
                kept += 1;
            }
        }
    }
    kept as f64 / orig.len() as f64
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn markdown_becomes_headings_bold_and_lists() {
        let (html, plain) = markdown("# Title\n\nWhy **less** is more.\n\n## Reasons\n- one\n- two\n\n1. first\n2. second");
        assert!(html.contains("<h1>Title</h1>"), "{html}");
        assert!(html.contains("<p>Why <strong>less</strong> is more.</p>"), "{html}");
        assert!(html.contains("<h2>Reasons</h2><ul><li>one</li><li>two</li></ul>"), "{html}");
        assert!(html.contains("<ol><li>first</li><li>second</li></ol>"), "{html}");
        assert_eq!(plain, "Title\n\nWhy less is more.\n\nReasons\n• one\n• two\n\n- first\n- second");
    }

    /// The four numbers in the header are where those places really are.
    #[test]
    fn the_windows_html_header_points_at_the_piece() {
        for piece in ["<p>Hello</p>", "<meta charset=\"utf-8\"><h1>T\u{e9}l\u{e9} \u{1f600}</h1><p>caf\u{e9}</p>", ""] {
            let bytes = clipboard_html(piece);
            let text = String::from_utf8(bytes.clone()).unwrap();
            let at = |key: &str| -> usize {
                let line = text.lines().find(|l| l.starts_with(key)).unwrap();
                line[key.len()..].parse().unwrap()
            };
            assert!(text.starts_with("Version:0.9\r\n"));
            assert_eq!(&bytes[at("StartFragment:")..at("EndFragment:")], piece.as_bytes());
            assert!(bytes[at("StartHTML:")..].starts_with(b"<html>"));
            assert_eq!(at("EndHTML:"), bytes.len());
            assert!(bytes[..at("StartFragment:")].ends_with(b"<!--StartFragment-->"));
            assert!(bytes[at("EndFragment:")..].starts_with(b"<!--EndFragment-->"));
        }
    }

    #[test]
    fn a_windows_bitmap_is_the_rows_bottom_first() {
        // Two pixels wide, two rows: the top row is 1s, the bottom 2s.
        let px = [1u8, 1, 1, 1, 1, 1, 1, 1, 2, 2, 2, 2, 2, 2, 2, 2];
        let b = clipboard_bitmap(2, 2, &px).unwrap();
        assert_eq!(b.len(), 40 + 16);
        assert_eq!(&b[0..4], &40u32.to_le_bytes());
        assert_eq!(&b[4..8], &2i32.to_le_bytes());
        assert_eq!(&b[8..12], &2i32.to_le_bytes());
        assert_eq!(&b[14..16], &32u16.to_le_bytes());
        assert_eq!(&b[40..48], &[2u8; 8]);
        assert_eq!(&b[48..56], &[1u8; 8]);
        assert_eq!(clipboard_bitmap(2, 2, &px[..8]), None);
        assert_eq!(clipboard_bitmap(0, 2, &[]), None);
    }

    #[test]
    fn windows_plain_text_ends_its_lines_the_windows_way() {
        let units: Vec<u16> = clipboard_text("a\nb\r\nc").chunks(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
        assert_eq!(String::from_utf16(&units).unwrap(), "a\r\nb\r\nc\0");
    }

    #[test]
    fn html_in_the_words_is_shown_not_run() {
        let (html, _) = markdown("a <script> & b");
        assert!(html.contains("a &lt;script&gt; &amp; b"));
    }

    #[test]
    fn a_reformat_must_keep_the_words() {
        let original = "More context is not always better. Agents get lost.";
        assert_eq!(kept_share(original, "## Why\n**More context** is not always better.\n\n- Agents get lost."), 1.0);
        assert!(kept_share(original, "Context matters.") < 0.5);
    }
}
