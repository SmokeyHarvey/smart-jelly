//! The daily journal, written into Apple Notes.
//!
//! Chosen over a cloud destination first because it needs no network at
//! all: `osascript` hands the text to Notes.app on this machine, so the
//! egress guard is never involved and no token has to be stored.
//!
//! It is still an export. Everything goes through `export::Exporter`, so
//! the redaction policy applies exactly as it does over MCP -- and the one
//! honest caveat is stated in the UI rather than buried here: **Notes
//! syncs to iCloud** if the reader has that on, so "no network from
//! Jellysync" is not the same as "stays on this machine".

use crate::export::{ExportPolicy, Exporter};
use crate::storage::Storage;

/// Everything that happened today, as material for the model.
///
/// Gathering is deliberately separate from synthesis: this function is
/// pure and testable, and it is where "today" is defined once rather than
/// in four filters that could drift apart.
///
/// Redaction applies here, before anything is written or sent, so the
/// policy governs the journal exactly as it governs an MCP read.
pub fn todays_material(storage: &Storage, policy: ExportPolicy) -> String {
    let ex = Exporter::new(storage, policy);
    let start = start_of_today_ms();
    let mut out = String::new();

    out.push_str(&format!(
        "Today is {}.\n\n",
        chrono::Local::now().format("%A %-d %B %Y")
    ));

    // The spine. Tasks, meetings and mail say what changed; only episodes
    // say what the day was actually spent on, and a journal written
    // without them can describe a morning's work solely by the one task it
    // happened to close.
    let episodes = storage.episodes_between(start, start + 86_400_000);
    if !episodes.is_empty() {
        out.push_str(&format!("EPISODES ({}):\n", episodes.len()));
        for e in &episodes {
            out.push_str(&format!(
                "  - {} ({} min) [{}] {}{}\n",
                crate::episodes::clock_time(e.started_at),
                e.duration_minutes.max(1),
                e.activity,
                crate::export::redact(&e.title, policy),
                e.subject
                    .as_deref()
                    .map(|s| format!(" -- {}", crate::export::redact(s, policy)))
                    .unwrap_or_default()
            ));
            if let Some(sum) = e.summary.as_deref().filter(|s| !s.trim().is_empty()) {
                out.push_str(&format!("      {}\n", crate::export::redact(sum, policy).trim()));
            }
        }
        out.push('\n');
    }

    let all = storage.list_tasks();

    let closed: Vec<_> = all
        .iter()
        .filter(|t| t.status == "done" && t.completed_at.is_some_and(|c| c >= start))
        .collect();
    if closed.is_empty() {
        out.push_str("CLOSED TODAY: nothing.\n");
    } else {
        out.push_str(&format!("CLOSED TODAY ({}):\n", closed.len()));
        for t in &closed {
            // How it closed is the interesting part: something Jelly
            // noticed by itself reads very differently in a journal from
            // something ticked off by hand.
            let how = match t.completed_by.as_deref() {
                Some("auto") => t
                    .completion_understanding
                    .as_deref()
                    .or(t.completion_evidence.as_deref())
                    .map(|e| format!(" -- closed itself: {}", crate::export::redact(e, policy)))
                    .unwrap_or_else(|| " -- closed itself".to_string()),
                _ => " -- you marked it done".to_string(),
            };
            out.push_str(&format!(
                "  - {}{}{}\n",
                crate::export::redact(&t.description, policy),
                t.contact.as_deref().map(|c| format!(" (with {c})")).unwrap_or_default(),
                how
            ));
        }
    }

    let arrived: Vec<_> = all.iter().filter(|t| t.created_at >= start).collect();
    if !arrived.is_empty() {
        out.push_str(&format!("\nASKED OF YOU TODAY ({}):\n", arrived.len()));
        for t in &arrived {
            out.push_str(&format!(
                "  - {}{}{}\n",
                crate::export::redact(&t.description, policy),
                t.contact.as_deref().map(|c| format!(" (from {c})")).unwrap_or_default(),
                t.deadline_label.as_deref().map(|d| format!(" [due {d}]")).unwrap_or_default()
            ));
        }
    }

    let meetings: Vec<_> = storage
        .list_meeting_notes(20)
        .into_iter()
        .filter(|m| m.started_at >= start)
        .collect();
    if !meetings.is_empty() {
        out.push_str(&format!("\nCONVERSATIONS TODAY ({}):\n", meetings.len()));
        for m in &meetings {
            out.push_str(&format!(
                "  - {} ({})\n",
                crate::export::redact(&m.display_title, policy),
                if m.participants.is_empty() { m.service.clone() } else { m.participants.join(", ") }
            ));
            if let Some(sum) = m.summary.as_deref().filter(|s| !s.trim().is_empty()) {
                // The summary is already prose; a few lines of it is
                // enough for the journal to say what was decided.
                for line in crate::export::redact(sum, policy).lines().take(6) {
                    if !line.trim().is_empty() {
                        out.push_str(&format!("      {}\n", line.trim()));
                    }
                }
            }
        }
    }

    let open = ex.tasks(20);
    if !open.is_empty() {
        out.push_str(&format!("\nSTILL OPEN ({}):\n", open.len()));
        for t in &open {
            out.push_str(&format!(
                "  - {}{}{}\n",
                t.description,
                t.deadline.as_deref().filter(|d| !d.is_empty()).map(|d| format!(" [{d}]")).unwrap_or_default(),
                t.contact.as_deref().map(|c| format!(" (with {c})")).unwrap_or_default()
            ));
        }
    }

    let mail = ex.mail(10);
    if !mail.is_empty() {
        out.push_str(&format!("\nMAIL WANTING ATTENTION ({}):\n", mail.len()));
        for m in &mail {
            out.push_str(&format!("  - [{}] {} -- {}\n", m.category, m.sender, m.summary));
        }
    }

    out
}

/// Local midnight. Defined once, because "today" appearing in four
/// filters is four chances for them to disagree at a day boundary.
fn start_of_today_ms() -> i64 {
    use chrono::Local;
    Local::now()
        .date_naive()
        .and_hms_opt(0, 0, 0)
        .and_then(|naive| naive.and_local_timezone(Local).single())
        .map(|d| d.timestamp_millis())
        .unwrap_or(0)
}

/// Builds the note body. Separated from the writing so it can be tested
/// without touching Notes.app.
pub fn build_digest(storage: &Storage, policy: ExportPolicy) -> String {
    let ex = Exporter::new(storage, policy);
    let mut out = String::new();

    let tasks = ex.tasks(30);
    out.push_str(&format!("Open ({})\n", tasks.len()));
    if tasks.is_empty() {
        out.push_str("  Nothing open.\n");
    }
    for t in &tasks {
        let when = t.deadline.as_deref().filter(|d| !d.is_empty());
        match (when, t.contact.as_deref()) {
            (Some(d), Some(c)) => out.push_str(&format!("  • {}, due {} ({})\n", t.description, d, c)),
            (Some(d), None) => out.push_str(&format!("  • {}, due {}\n", t.description, d)),
            (None, Some(c)) => out.push_str(&format!("  • {} ({})\n", t.description, c)),
            (None, None) => out.push_str(&format!("  • {}\n", t.description)),
        }
    }

    let mail = ex.mail(15);
    if !mail.is_empty() {
        out.push_str(&format!("\nMail wanting attention ({})\n", mail.len()));
        for m in &mail {
            out.push_str(&format!("  • [{}] {}: {}\n", m.category, m.sender, m.summary));
        }
    }

    // Says what was withheld, so a note that looks thin is not mistaken
    // for a quiet week.
    out.push_str(&match policy {
        ExportPolicy::Minimal => "\nWritten with content withheld (Minimal).\n".to_string(),
        ExportPolicy::Standard => {
            "\nPhone numbers, emails and handles removed (Standard).\n".to_string()
        }
        ExportPolicy::Full => "\nWritten in full.\n".to_string(),
    });
    out
}

/// Escapes a string for embedding in an AppleScript literal.
///
/// Task text is arbitrary: it contains quotes, backslashes and newlines
/// copied out of other people's messages. Without this, a message
/// containing a double quote ends the literal early and the rest is
/// interpreted as AppleScript -- so this is an injection boundary, not
/// cosmetics.
fn applescript_literal(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 16);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => {}
            // Control characters have no business in a note body and
            // several are meaningful to osascript.
            c if (c as u32) < 0x20 => out.push(' '),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// Writes the digest into Notes, in a folder of its own.
///
/// Creates one note per day rather than appending: an appended note grows
/// without bound and the reader cannot tell today's from last week's.
pub fn write_to_notes(title: &str, body: &str) -> Result<(), String> {
    // A PC has no Notes app to hand it to (save_task_help_to_notes keeps
    // it in Jelly's own Notepad there instead).
    if cfg!(windows) {
        return Err("Jelly couldn't save it to Notes on this PC.".into());
    }
    let script = format!(
        r#"
tell application "Notes"
    if not (exists folder "Smart Jelly") then
        make new folder with properties {{name:"Smart Jelly"}}
    end if
    make new note at folder "Smart Jelly" with properties {{name:{}, body:{}}}
end tell
"#,
        applescript_literal(title),
        // Notes treats the body as HTML, so the title line and the line
        // breaks have to be markup or everything collapses into one line.
        applescript_literal(&to_note_html(title, body)),
    );
    let out = std::process::Command::new("/usr/bin/osascript")
        .arg("-e")
        .arg(script)
        .output()
        .map_err(|e| format!("could not run osascript: {e}"))?;
    if out.status.success() {
        return Ok(());
    }
    let err = String::from_utf8_lossy(&out.stderr);
    // The common real failure is macOS not having been granted automation
    // access for Notes, which reports as error -1743.
    if err.contains("-1743") || err.to_lowercase().contains("not authorized") {
        return Err(
            "macOS has not allowed Smart Jelly to control Notes. Allow it in \
             System Settings → Privacy & Security → Automation, then try again."
                .to_string(),
        );
    }
    Err(format!("Notes refused the write: {}", err.trim()))
}

/// Markdown from the model into the HTML subset Notes.app accepts.
///
/// Notes renders a small amount of HTML and ignores Markdown entirely, so
/// a journal written with `##` headings arrived as literal hash marks.
/// Handled here rather than by asking the model for HTML: a model asked
/// for markup produces markup that mostly works, and "mostly" in a string
/// that gets embedded in an AppleScript literal is not a good trade.
///
/// Escaping happens before any tag is added, so nothing in the content can
/// introduce one.
fn to_note_html(title: &str, body: &str) -> String {
    let escape = |s: &str| s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");

    // `**bold**` and `*italic*`, applied after escaping so a literal
    // asterisk in someone's message cannot open a tag.
    fn inline(escaped: &str) -> String {
        let mut out = escaped.to_string();
        for (mark, tag) in [("**", "b"), ("*", "i")] {
            let mut parts = out.split(mark);
            let mut rebuilt = parts.next().unwrap_or_default().to_string();
            let rest: Vec<&str> = parts.collect();
            for (i, part) in rest.iter().enumerate() {
                if i % 2 == 0 && i + 1 <= rest.len() - 1 {
                    rebuilt.push_str(&format!("<{tag}>{part}</{tag}>"));
                } else if i % 2 == 0 {
                    rebuilt.push_str(mark);
                    rebuilt.push_str(part);
                } else {
                    rebuilt.push_str(part);
                }
            }
            out = rebuilt;
        }
        out
    }

    let mut html = format!("<div><h1>{}</h1></div>", escape(title));
    for raw in body.lines() {
        let line = raw.trim_end();
        let t = line.trim_start();
        if t.is_empty() {
            html.push_str("<div><br></div>");
        } else if let Some(h) = t.strip_prefix("### ") {
            html.push_str(&format!("<div><h3>{}</h3></div>", inline(&escape(h))));
        } else if let Some(h) = t.strip_prefix("## ") {
            html.push_str(&format!("<div><h2>{}</h2></div>", inline(&escape(h))));
        } else if let Some(h) = t.strip_prefix("# ") {
            html.push_str(&format!("<div><h1>{}</h1></div>", inline(&escape(h))));
        } else if let Some(b) = t.strip_prefix("- ").or_else(|| t.strip_prefix("* ")) {
            html.push_str(&format!("<ul><li>{}</li></ul>", inline(&escape(b))));
        } else {
            html.push_str(&format!("<div>{}</div>", inline(&escape(line))));
        }
    }
    html
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The injection boundary. A task containing a quote must not be able
    /// to close the literal and have the rest read as AppleScript.
    #[test]
    fn quotes_and_backslashes_cannot_escape_the_literal() {
        let nasty = "say \"hi\" \\ then quit";
        let lit = applescript_literal(nasty);
        assert!(lit.starts_with('"') && lit.ends_with('"'));
        // Every inner quote is escaped, so the only unescaped quotes are
        // the two delimiters.
        let unescaped = lit
            .char_indices()
            .filter(|(i, c)| {
                *c == '"' && (*i == 0 || lit.as_bytes()[i - 1] != b'\\')
            })
            .count();
        assert_eq!(unescaped, 2, "a quote escaped the literal: {lit}");
    }

    #[test]
    fn markdown_headings_and_bullets_become_notes_html() {
        let html = to_note_html("Journal", "## What you got done\n- Sent the proposal\n\nPlain line.");
        assert!(html.contains("<h2>What you got done</h2>"), "{html}");
        assert!(html.contains("<li>Sent the proposal</li>"), "{html}");
        assert!(html.contains("<div>Plain line.</div>"), "{html}");
        // The literal marks must not survive: Notes ignores Markdown, so a
        // leftover "##" is what the reader would actually see.
        assert!(!html.contains("##"), "{html}");
    }

    /// The escaping boundary: content becomes text, never markup. A task
    /// description is arbitrary text copied out of someone's messages.
    #[test]
    fn content_cannot_introduce_html() {
        let html = to_note_html("T", "- <script>alert(1)</script> & \"quoted\"");
        assert!(!html.contains("<script>"), "{html}");
        assert!(html.contains("&lt;script&gt;"), "{html}");
        assert!(html.contains("&amp;"), "{html}");
    }

    #[test]
    fn emphasis_renders_but_a_lone_asterisk_survives_as_text() {
        assert!(to_note_html("T", "**done**").contains("<b>done</b>"));
        // "2 * 3" is arithmetic in someone's message, not an open tag.
        let html = to_note_html("T", "2 * 3 = 6");
        assert!(!html.contains("<i>"), "{html}");
    }

    #[test]
    fn newlines_and_control_characters_are_neutralised() {
        let lit = applescript_literal("line one\nline two\u{7}\r");
        assert!(lit.contains("\\n"), "newlines become escapes, not real breaks: {lit}");
        assert!(!lit.contains('\u{7}'), "control characters are stripped: {lit}");
        assert!(!lit.contains('\r'));
    }

    /// The note is HTML to Notes.app, so user text must be escaped there
    /// too -- a task containing "<b>" should not format the note.
    #[test]
    fn html_in_a_task_does_not_become_markup() {
        let html = to_note_html("Today", "check <b>this</b> & that");
        assert!(html.contains("&lt;b&gt;"), "{html}");
        assert!(html.contains("&amp;"), "{html}");
    }

    #[test]
    fn the_digest_says_what_was_withheld() {
        let storage = Storage::in_memory_for_tests();
        let minimal = build_digest(&storage, ExportPolicy::Minimal);
        assert!(minimal.contains("Minimal"), "a thin note must say why: {minimal}");
        let standard = build_digest(&storage, ExportPolicy::Standard);
        assert!(standard.contains("removed"), "{standard}");
        assert!(standard.contains("Nothing open."), "an empty list says so: {standard}");
    }
}

// ---------------------------------------------------------------------
// Meeting notes as files. One Markdown file per meeting, laid
// out the way the meeting page reads: when and with whom, your notes,
// Jelly's notes, the transcript. The reader's own data into their own
// Downloads folder, so nothing is redacted here.

use crate::storage::MeetingNote;

/// The meeting page as Markdown: the notes, never the transcript: the
/// summary is what people need.
pub fn meeting_note_markdown(note: &MeetingNote) -> String {
    use chrono::TimeZone;
    let title = note.display_title.trim();
    let start = chrono::Local.timestamp_millis_opt(note.started_at).single();
    let mut head: Vec<String> = Vec::new();
    if let Some(d) = start {
        head.push(d.format("%A %-d %B %Y, %-I:%M %p").to_string());
    }
    if let Some(end) = note.ended_at {
        head.push(format!("{} min", ((end - note.started_at) / 60_000).max(1)));
    }
    head.push(note.service.clone());
    if let Some(code) = note.meeting_code.as_deref().filter(|c| !c.trim().is_empty()) {
        head.push(code.to_string());
    }
    let mut out = format!("# {title}\n\n{}\n", head.join(" · "));
    if !note.participants.is_empty() {
        out.push_str(&format!("On the call: {}\n", note.participants.join(", ")));
    }
    if !note.my_notes.trim().is_empty() {
        out.push_str("\n## Your notes\n\n");
        out.push_str(note.my_notes.trim());
        out.push('\n');
    }
    if let Some(summary) = note.summary.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        // The file has its title; the summary's own top heading (often the
        // topic, 2026-11-25) is not repeated under it.
        let body = match summary.split_once('\n') {
            Some((first, rest)) if first.starts_with("# ") || first.trim_start_matches('#').trim().eq_ignore_ascii_case(title) => rest.trim(),
            _ => summary,
        };
        out.push_str("\n## Notes\n\n");
        out.push_str(body);
        out.push('\n');
    }
    out
}

/// Whether the file would have notes in it: Jelly's summary, or at least
/// the reader's own lines.
fn has_notes(note: &MeetingNote) -> bool {
    note.summary.as_deref().is_some_and(|s| !s.trim().is_empty()) || !note.my_notes.trim().is_empty()
}

/// The note with its summary written, writing it first when a transcript
/// exists but no notes do (`true` when it was written here). A meeting
/// with neither is not exportable.
fn with_summary(storage: &Storage, id: &str) -> Result<(MeetingNote, bool), String> {
    let note = note_by_id(storage, id)?;
    if note.summary.as_deref().is_some_and(|s| !s.trim().is_empty()) {
        return Ok((note, false));
    }
    if note.transcript.trim().is_empty() {
        return if has_notes(&note) { Ok((note, false)) } else { Err("There are no notes for this meeting yet, and nothing was heard to write them from.".to_string()) };
    }
    crate::commands::summarise_meeting_inner(storage, id)?;
    note_by_id(storage, id).map(|n| (n, true))
}

/// Text onto the Mac's clipboard, from here rather than the web view:
/// a browser only allows a clipboard write at the moment of the click,
/// and writing the notes first takes seconds (live 2026-10-22: "Copy as
/// Markdown" copied nothing).
fn copy_to_clipboard(text: &str) -> Result<(), String> {
    // A PC has no pbcopy: Windows' own clipboard
    // ("Copy the notes as Markdown" failed with a raw error).
    #[cfg(windows)]
    return crate::win_shell::copy_text(text).map_err(|e| {
        println!("[notes] clipboard: {e}");
        "Jelly couldn't copy the notes. Try again.".to_string()
    });
    #[cfg(not(windows))]
    copy_to_clipboard_mac(text)
}

#[cfg(not(windows))]
fn copy_to_clipboard_mac(text: &str) -> Result<(), String> {
    use std::io::Write;
    let mut child = std::process::Command::new("pbcopy")
        .stdin(std::process::Stdio::piped())
        .spawn()
        .map_err(|e| format!("Jelly could not reach the clipboard: {e}"))?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(text.as_bytes()).map_err(|e| format!("Jelly could not reach the clipboard: {e}"))?;
    }
    child.wait().map_err(|e| format!("Jelly could not reach the clipboard: {e}"))?;
    Ok(())
}

/// The list and the open page re-read after notes were written here.
fn notes_changed(app: &tauri::AppHandle) {
    use tauri::Emitter;
    let _ = app.emit("meeting-notes-changed", ());
}

/// "2026-10-21 16.00 Google Meet with Arnav.md": sorts by date, two
/// calls on one day stay apart, and the title reads in Finder.
pub fn meeting_note_filename(note: &MeetingNote) -> String {
    use chrono::TimeZone;
    let day = chrono::Local
        .timestamp_millis_opt(note.started_at)
        .single()
        .map(|d| d.format("%Y-%m-%d %H.%M").to_string())
        .unwrap_or_else(|| "undated".to_string());
    let title: String = note
        .display_title
        .chars()
        .map(|c| if matches!(c, '/' | '\\' | ':' | '"' | '\n' | '\r' | '\t') { '-' } else { c })
        .collect();
    let title = title.split_whitespace().collect::<Vec<_>>().join(" ");
    let title: String = title.chars().take(80).collect();
    format!("{day} {}.md", if title.is_empty() { "Meeting" } else { title.trim() })
}

/// ~/Downloads/Smart Jelly notes, made on first use.
pub fn export_folder() -> Result<std::path::PathBuf, String> {
    let home = dirs::home_dir().ok_or("Jelly could not find your home folder.")?;
    let dir = home.join("Downloads").join("Smart Jelly notes");
    std::fs::create_dir_all(&dir).map_err(|e| format!("Jelly could not make the folder: {e}"))?;
    Ok(dir)
}

pub fn write_meeting_note(note: &MeetingNote) -> Result<std::path::PathBuf, String> {
    let path = export_folder()?.join(meeting_note_filename(note));
    std::fs::write(&path, meeting_note_markdown(note)).map_err(|e| format!("Jelly could not write the file: {e}"))?;
    Ok(path)
}

pub(crate) fn note_by_id(storage: &Storage, id: &str) -> Result<MeetingNote, String> {
    storage.list_meeting_notes(100_000).into_iter().find(|n| n.id == id).ok_or_else(|| "That meeting is gone.".to_string())
}

#[derive(serde::Serialize)]
pub struct ExportReport {
    pub count: usize,
    /// How many had their notes written first.
    pub written: usize,
    /// How many were skipped for having nothing to write from.
    pub skipped: usize,
    pub folder: String,
}

/// The notes onto the clipboard as Markdown, written first if need be.
///
/// Off the async pool: writing the notes is a blocking model call, and a
/// `block_on` on a runtime thread panics ("Cannot start a runtime from
/// within a runtime"), which left "Writing…" up forever (2026-10-22).
#[tauri::command]
pub async fn copy_meeting_note_markdown(app: tauri::AppHandle, id: String) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || copy_meeting_note_markdown_blocking(&app, &id)).await.map_err(|e| e.to_string())?
}

fn copy_meeting_note_markdown_blocking(app: &tauri::AppHandle, id: &str) -> Result<(), String> {
    use tauri::Manager;
    let storage = app.state::<Storage>();
    let (note, wrote) = with_summary(&storage, id)?;
    copy_to_clipboard(&meeting_note_markdown(&note))?;
    if wrote {
        notes_changed(app);
    }
    Ok(())
}

/// One meeting to a file, shown in Finder.
#[tauri::command]
pub async fn export_meeting_note(app: tauri::AppHandle, id: String) -> Result<String, String> {
    tauri::async_runtime::spawn_blocking(move || export_meeting_note_blocking(&app, &id)).await.map_err(|e| e.to_string())?
}

fn export_meeting_note_blocking(app: &tauri::AppHandle, id: &str) -> Result<String, String> {
    use tauri::Manager;
    let storage = app.state::<Storage>();
    let (note, wrote) = with_summary(&storage, id)?;
    let path = write_meeting_note(&note)?;
    // On a PC the file is shown in Explorer; `open` is the Mac's.
    #[cfg(not(windows))]
    let _ = std::process::Command::new("open").arg("-R").arg(&path).spawn();
    #[cfg(windows)]
    crate::win_shell::reveal(&path);
    if wrote {
        notes_changed(app);
    }
    Ok(path.to_string_lossy().to_string())
}

/// Every meeting to its own file, then the folder opens.
#[tauri::command]
pub async fn export_all_meeting_notes(app: tauri::AppHandle) -> Result<ExportReport, String> {
    tauri::async_runtime::spawn_blocking(move || export_all_meeting_notes_blocking(&app)).await.map_err(|e| e.to_string())?
}

/// Every call that has notes, as files, at once. Calls without notes are
/// counted and left alone: writing them here meant one model call per
/// call, minutes with nothing on screen. A single call's export
/// still writes its notes first.
fn export_all_meeting_notes_blocking(app: &tauri::AppHandle) -> Result<ExportReport, String> {
    use tauri::Manager;
    let storage = app.state::<Storage>();
    let notes = storage.list_meeting_notes(100_000);
    let folder = export_folder()?;
    let (mut count, mut skipped) = (0, 0);
    for note in &notes {
        if !has_notes(note) {
            skipped += 1;
            continue;
        }
        if write_meeting_note(note).is_ok() {
            count += 1;
        }
    }
    println!("[notes] exported {count} call(s) to {}, {skipped} without notes", folder.display());
    #[cfg(not(windows))]
    let _ = std::process::Command::new("open").arg(&folder).spawn();
    #[cfg(windows)]
    let _ = crate::win_shell::open(&folder.to_string_lossy());
    Ok(ExportReport { count, written: 0, skipped, folder: folder.to_string_lossy().to_string() })
}

#[cfg(test)]
mod export_file_tests {
    use super::*;

    #[test]
    fn a_meeting_becomes_one_readable_markdown_file() {
        let storage = Storage::in_memory_for_tests();
        let id = storage.start_meeting_note("Google Meet", None);
        storage.set_meeting_participants(&id, &["Nishant".to_string(), "Arnav Rao".to_string()]);
        storage.end_meeting_note(&id, "You: the notes are coming today\nOthers: great, thanks", 0);
        storage.set_meeting_summary(&id, "# Google Meet with Arnav\n\n**What was decided**\n- A two-week pilot in November.\n\n**You said you would**\n- Send the pricing sheet by Friday.");
        storage.set_meeting_my_notes(&id, "ask about the pilot team");
        let note = storage.list_meeting_notes(10).into_iter().find(|n| n.id == id).unwrap();
        let md = meeting_note_markdown(&note);
        assert!(md.starts_with("# Google Meet with Arnav Rao\n"), "{md}");
        assert!(md.contains("On the call: Nishant, Arnav Rao"));
        assert!(md.contains("## Your notes\n\nask about the pilot team"));
        assert!(md.contains("## Notes\n\n**What was decided**"), "the summary's own title is not repeated: {md}");
        assert!(!md.contains("Transcript") && !md.contains("the notes are coming today"), "the transcript never goes in the file: {md}");
        assert!(has_notes(&note));
        let bare = storage.start_meeting_note("Zoom", None);
        assert!(!has_notes(&storage.list_meeting_notes(10).into_iter().find(|n| n.id == bare).unwrap()));
        let name = meeting_note_filename(&note);
        assert!(name.ends_with(" Google Meet with Arnav Rao.md"), "{name}");
        assert!(name.chars().take(10).all(|c| c.is_ascii_digit() || c == '-'), "{name}");
    }
}
