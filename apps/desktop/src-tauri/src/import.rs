//! Import memory: what the person brings from other AI apps and from
//! files other apps export.
//!
//! * Another AI app: the person pastes what it wrote about them. It is kept
//!   in their own words for Jelly's profile, and learned from part by part.
//! * Meeting notes export (CSV): each row is a meeting with its summary and
//!   transcript, added to Meetings; the usual passes index and learn it.
//! * Dictation history (ZIP): a data download. The readable files in it are
//!   learned from part by part.
//!
//! Everything is read from a file the person picked or text they pasted,
//! on this Mac. Nothing is fetched.

use crate::storage::{ImportedMeeting, Storage};
use std::io::Read;
use std::sync::atomic::{AtomicBool, Ordering};
use tauri::{AppHandle, Emitter, Manager};

/// The pasted profile kept for Jelly's own: enough for a full export,
/// short enough to ride along with every answer.
const PROFILE_CHARS: usize = 8_000;
/// Text read from one import, in characters.
const TEXT_MAX_CHARS: usize = 600_000;
/// One file inside a download bigger than this is not opened.
const ENTRY_MAX_BYTES: u64 = 30 * 1024 * 1024;
/// Where a dictation history's parts say they came from.
pub const DICTATION_SOURCE: &str = "Dictation history";

#[derive(serde::Serialize, Debug, PartialEq)]
pub struct ImportRow {
    pub label: String,
    pub desc: String,
    pub count: i64,
}

/// What an import added, as the screen shows it.
#[derive(serde::Serialize, Debug, PartialEq)]
pub struct ImportDone {
    pub lead: String,
    pub rows: Vec<ImportRow>,
    pub note: String,
}

fn now_ms() -> i64 {
    crate::jobs::now_ms()
}

fn clean(text: &str) -> String {
    crate::scrub::scrub(text.trim()).text
}

fn never_read(title: &str, text: &str) -> bool {
    crate::guard::is_never_read_event(Some(title), text)
}

/// Keeps text as parts to learn from. Returns how many were new.
fn keep_parts(storage: &Storage, source: &str, title: &str, text: &str) -> usize {
    let text: String = text.chars().take(TEXT_MAX_CHARS).collect();
    crate::storage::split_parts(&text).iter().filter(|p| !never_read(title, p)).filter(|p| storage.add_import_part(source, title, &clean(p), now_ms())).count()
}

// ---- Another AI app ----------------------------------------------------------

fn add_text(storage: &Storage, text: &str) -> Result<ImportDone, String> {
    let text = text.trim();
    if text.chars().count() < 40 {
        return Err("There is not enough here to add. Paste the whole answer from your other AI app.".into());
    }
    let added = keep_parts(storage, "Another AI app", "What another AI app knows about them", text);
    if added == 0 {
        return Err("This is already in your memory.".into());
    }
    // Newest first, in their own words; older pastes stay below it.
    let earlier = storage.get_string_setting(crate::profile::IMPORTED_PROFILE, "");
    let kept: String = format!("{}\n\n{}", clean(text), earlier).trim().chars().take(PROFILE_CHARS).collect();
    storage.set_string_setting(crate::profile::IMPORTED_PROFILE, &kept);
    crate::profile::mark_stale(storage);
    Ok(ImportDone {
        lead: "Added what your other AI app knows about you.".into(),
        rows: Vec::new(),
        note: "Jelly is reading it now. It shows in answers within a few minutes.".into(),
    })
}

// ---- Meeting notes export (CSV) ----------------------------------------------

/// The column whose heading holds one of these words. Headings are the
/// file's own labels, not a person's words, so they are matched as written.
fn column(headers: &[String], words: &[&str]) -> Option<usize> {
    words.iter().find_map(|w| headers.iter().position(|h| h.contains(w)))
}

/// A date as export files write it, in local time when no zone is given.
pub fn when_ms(s: &str) -> Option<i64> {
    use chrono::{DateTime, Local, NaiveDate, NaiveDateTime, TimeZone};
    let s = s.trim();
    if s.is_empty() {
        return None;
    }
    if let Ok(n) = s.parse::<i64>() {
        // Seconds or milliseconds since 1970.
        return Some(if n < 100_000_000_000 { n * 1000 } else { n });
    }
    if let Ok(t) = DateTime::parse_from_rfc3339(s) {
        return Some(t.timestamp_millis());
    }
    for f in ["%Y-%m-%d %H:%M:%S%.f", "%Y-%m-%dT%H:%M:%S%.f", "%Y-%m-%d %H:%M", "%m/%d/%Y %H:%M:%S", "%m/%d/%Y %H:%M", "%m/%d/%Y %I:%M %p", "%d %b %Y %H:%M", "%b %d, %Y %I:%M %p"] {
        if let Ok(t) = NaiveDateTime::parse_from_str(s, f) {
            return Local.from_local_datetime(&t).single().map(|t| t.timestamp_millis());
        }
    }
    for f in ["%Y-%m-%d", "%m/%d/%Y", "%d %b %Y", "%b %d, %Y", "%B %d, %Y"] {
        if let Ok(d) = NaiveDate::parse_from_str(s, f) {
            let noon = d.and_hms_opt(12, 0, 0)?;
            return Local.from_local_datetime(&noon).single().map(|t| t.timestamp_millis());
        }
    }
    None
}

/// The people in an attendees cell: names, or the address when no name.
fn people_of(cell: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for p in cell.split([',', ';', '\n']) {
        let name = p.split('<').next().unwrap_or("").trim().trim_matches('"').trim();
        let name = if name.is_empty() { p.trim().trim_matches(['<', '>']) } else { name };
        if !name.is_empty() && !out.iter().any(|x| x.eq_ignore_ascii_case(name)) {
            out.push(name.to_string());
        }
    }
    out
}

/// Where imported meetings come from, as Meetings shows it.
pub const IMPORTED_SERVICE: &str = "Imported";

/// The meetings in a meeting notes CSV, and how many rows could not be read.
pub fn csv_meetings(csv_text: &str) -> Result<(Vec<ImportedMeeting>, usize), String> {
    const NOT_MEETINGS: &str = "This does not look like a meeting notes export. Choose a CSV file with a date and a summary or transcript for each meeting.";
    let mut rdr = csv::ReaderBuilder::new().flexible(true).from_reader(csv_text.as_bytes());
    let headers: Vec<String> = rdr.headers().map_err(|_| NOT_MEETINGS.to_string())?.iter().map(|h| h.trim().to_lowercase()).collect();
    let title = column(&headers, &["title", "name", "subject"]);
    let start = column(&headers, &["start", "created", "date", "time"]);
    let end = column(&headers, &["end"]);
    let summary = column(&headers, &["summary", "enhanced", "notes", "note"]);
    let transcript = column(&headers, &["transcript"]);
    let people = column(&headers, &["attendee", "participant", "people", "guest"]);
    let (Some(start), true) = (start, summary.is_some() || transcript.is_some()) else {
        return Err(NOT_MEETINGS.into());
    };
    let cell = |r: &csv::StringRecord, i: Option<usize>| i.and_then(|i| r.get(i)).unwrap_or("").trim().to_string();
    let mut out = Vec::new();
    let mut unread = 0;
    for r in rdr.records() {
        let Ok(r) = r else {
            unread += 1;
            continue;
        };
        let (summary, transcript) = (cell(&r, summary), cell(&r, transcript));
        let Some(started_at) = when_ms(&cell(&r, Some(start))) else {
            unread += 1;
            continue;
        };
        if summary.is_empty() && transcript.is_empty() {
            unread += 1;
            continue;
        }
        let title = Some(cell(&r, title)).filter(|t| !t.is_empty()).unwrap_or_else(|| "Meeting".into());
        if never_read(&title, &format!("{summary}\n{transcript}")) {
            continue;
        }
        // No end in the file: the meeting is kept at its start, not given
        // a length nobody recorded.
        let ended_at = when_ms(&cell(&r, end)).filter(|e| *e >= started_at).unwrap_or(started_at);
        out.push(ImportedMeeting { service: IMPORTED_SERVICE.into(), title, started_at, ended_at, summary: clean(&summary), transcript: clean(&transcript), people: people_of(&cell(&r, people)) });
    }
    Ok((out, unread))
}

fn day(ms: i64) -> String {
    chrono::DateTime::from_timestamp_millis(ms).map(|t| t.with_timezone(&chrono::Local).format("%-d %B %Y").to_string()).unwrap_or_default()
}

fn add_meetings_csv(storage: &Storage, path: &str) -> Result<ImportDone, String> {
    meetings_csv_into(storage, path, 0, 0).map(|(done, _)| done)
}

/// The meeting notes file brought from "Find your first to-dos": added the same
/// way, and the newest `hold` meetings that started after `since` are
/// held for the one who brought them (`brought.rs` reads them now). Their
/// ids come back, newest first.
pub(crate) fn bring_meetings_csv(storage: &Storage, path: &str, since: i64, hold: usize) -> Result<(ImportDone, Vec<String>), String> {
    meetings_csv_into(storage, path, since, hold)
}

fn meetings_csv_into(storage: &Storage, path: &str, since: i64, hold: usize) -> Result<(ImportDone, Vec<String>), String> {
    let text = std::fs::read_to_string(path).map_err(|_| "Jelly could not open that file. Choose the CSV file of your meeting notes.".to_string())?;
    let (mut meetings, unread) = csv_meetings(&text)?;
    if hold > 0 {
        meetings.sort_by_key(|m| std::cmp::Reverse(m.started_at));
    }
    let mut held: Vec<String> = Vec::new();
    let (mut added, mut here) = (0i64, 0i64);
    let mut people: Vec<String> = Vec::new();
    let (mut first, mut last) = (i64::MAX, 0i64);
    for m in &meetings {
        // Jelly's own notes for the same call win: theirs are left alone.
        if storage.imported_meeting_exists(&m.service, &m.title, m.started_at) || storage.meeting_overlapping(m.started_at, m.ended_at).is_some() {
            here += 1;
            continue;
        }
        let hold_it = held.len() < hold && m.started_at >= since;
        if let Some(id) = storage.add_imported_meeting_as(m, now_ms(), hold_it) {
            if hold_it {
                held.push(id);
            }
            added += 1;
            first = first.min(m.started_at);
            last = last.max(m.started_at);
            for p in &m.people {
                if !people.iter().any(|x| x.eq_ignore_ascii_case(p)) {
                    people.push(p.clone());
                }
            }
        }
    }
    if added == 0 && here == 0 {
        return Err("Jelly found no meetings it can read in this file.".into());
    }
    let mut rows = vec![ImportRow { label: "Meetings".into(), desc: "With their summaries and transcripts.".into(), count: added }];
    if !people.is_empty() {
        rows.push(ImportRow { label: "People".into(), desc: "The people named in those meetings.".into(), count: people.len() as i64 });
    }
    if here > 0 {
        rows.push(ImportRow { label: "Already here".into(), desc: "Meetings Jelly had notes for. Left as they were.".into(), count: here });
    }
    if unread > 0 {
        rows.push(ImportRow { label: "Not read".into(), desc: "Rows with no date, or with no summary and no transcript.".into(), count: unread as i64 });
    }
    let lead = match added {
        0 => "Nothing new. Jelly already has these meetings.".to_string(),
        1 => format!("1 meeting from your file, from {}.", day(first)),
        n => format!("{n} meetings from your file, from {} to {}.", day(first), day(last)),
    };
    Ok((ImportDone { lead, rows, note: if added > 0 { "Jelly is still reading them. They show in Meetings now, and in answers within a few minutes.".into() } else { String::new() } }, held))
}

/// An import's finish text once its to-dos were looked for: how many
/// were found, as a row and in the closing line.
pub(crate) fn with_todos(mut done: ImportDone, found: usize, desc: &str) -> ImportDone {
    done.rows.push(ImportRow { label: "To-dos".into(), desc: desc.into(), count: found as i64 });
    done.note = match found {
        0 => "Jelly found no to-dos in it. It is kept as memory.".into(),
        1 => "Jelly found 1 to-do. It is in Tasks now.".into(),
        n => format!("Jelly found {n} to-dos. They are in Tasks now."),
    };
    done
}

/// Text a person brought to find to-dos in, kept as memory too.
pub(crate) fn keep_brought(storage: &Storage, source: &str, title: &str, text: &str) -> usize {
    keep_parts(storage, source, title, text)
}

/// Text as it is kept: trimmed, with what is never kept taken out.
pub(crate) fn clean_brought(text: &str) -> String {
    clean(text)
}

pub(crate) fn never_read_brought(title: &str, text: &str) -> bool {
    never_read(title, text)
}

// ---- Dictation history (ZIP) -------------------------------------------------

/// Every piece of writing in a JSON file: its longer text values, in order.
fn json_text(v: &serde_json::Value, out: &mut Vec<String>) {
    match v {
        serde_json::Value::String(s) if s.trim().chars().count() >= 20 && !s.starts_with("http") => out.push(s.trim().to_string()),
        serde_json::Value::Array(a) => a.iter().for_each(|x| json_text(x, out)),
        serde_json::Value::Object(o) => o.values().for_each(|x| json_text(x, out)),
        _ => {}
    }
}

/// The readable files in a download: (name, text).
pub fn zip_texts(bytes: &[u8]) -> Result<Vec<(String, String)>, String> {
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(bytes)).map_err(|_| "This does not look like a data download. Choose the ZIP file.".to_string())?;
    let mut out = Vec::new();
    for i in 0..zip.len() {
        let Ok(mut f) = zip.by_index(i) else { continue };
        let name = f.name().to_string();
        let ext = name.rsplit('.').next().unwrap_or("").to_lowercase();
        if f.is_dir() || name.starts_with("__MACOSX") || f.size() > ENTRY_MAX_BYTES || !matches!(ext.as_str(), "json" | "csv" | "txt" | "md") {
            continue;
        }
        let mut raw = String::new();
        if f.read_to_string(&mut raw).is_err() {
            continue;
        }
        let text = if ext == "json" {
            let mut parts = Vec::new();
            if let Ok(v) = serde_json::from_str::<serde_json::Value>(&raw) {
                json_text(&v, &mut parts);
            }
            parts.join("\n")
        } else {
            raw
        };
        if !text.trim().is_empty() {
            out.push((name.rsplit('/').next().unwrap_or(&name).to_string(), text));
        }
    }
    Ok(out)
}

fn add_dictation_zip(storage: &Storage, path: &str) -> Result<ImportDone, String> {
    let (done, _, parts) = dictation_zip_into(storage, path)?;
    if parts == 0 {
        return Err("This is already in your memory.".into());
    }
    Ok(done)
}

/// The dictation history download brought from "Find your first to-dos": added
/// to memory the same way, and its readable files come back as (name,
/// text) to be read for to-dos. A download already in memory is still read.
pub(crate) fn bring_dictation_zip(storage: &Storage, path: &str) -> Result<(ImportDone, Vec<(String, String)>), String> {
    dictation_zip_into(storage, path).map(|(done, files, _)| (done, files))
}

/// (the finish text, the files read, how many parts were new)
fn dictation_zip_into(storage: &Storage, path: &str) -> Result<(ImportDone, Vec<(String, String)>, usize), String> {
    let bytes = std::fs::read(path).map_err(|_| "Jelly could not open that file. Choose the ZIP file of your dictation history.".to_string())?;
    let files = zip_texts(&bytes)?;
    if files.is_empty() {
        return Err("Jelly found nothing it can read in this file.".into());
    }
    let mut left = TEXT_MAX_CHARS;
    let (mut read, mut parts) = (0i64, 0usize);
    let mut taken: Vec<(String, String)> = Vec::new();
    for (name, text) in &files {
        if left == 0 {
            break;
        }
        let text: String = text.chars().take(left).collect();
        left -= text.chars().count();
        let n = keep_parts(storage, DICTATION_SOURCE, name, &text);
        if n > 0 {
            read += 1;
            parts += n;
        }
        taken.push((name.clone(), text));
    }
    let done = ImportDone {
        lead: if read == 1 { "Added 1 file from your dictation history.".into() } else { format!("Added {read} files from your dictation history.") },
        rows: Vec::new(),
        note: "Jelly is reading them now. They show in answers as it goes; a large download takes a while.".into(),
    };
    Ok((done, taken, parts))
}

// ---- Another agent's memory file, or any file -------------------------------

/// The writing in one file the person picked: Markdown and plain text as
/// written, JSON as its longer text values.
fn file_text(path: &str) -> Result<String, String> {
    let raw = std::fs::read_to_string(path).map_err(|_| "Jelly could not open that file. Choose a text, Markdown or JSON file.".to_string())?;
    if path.to_lowercase().ends_with(".json") {
        let mut parts = Vec::new();
        if let Ok(v) = serde_json::from_str::<serde_json::Value>(&raw) {
            json_text(&v, &mut parts);
        }
        return Ok(parts.join("\n"));
    }
    Ok(raw)
}

/// Another agent's memory file (often MEMORY.md or USER.md) or any file
/// of notes. An agent's file is what it knows about them, so it joins
/// their profile the way a paste from an AI app does.
fn add_file(storage: &Storage, path: &str, source: &str, about_them: bool) -> Result<ImportDone, String> {
    let text = file_text(path)?;
    if text.trim().chars().count() < 40 {
        return Err("Jelly found too little in this file to add.".into());
    }
    let title = path.rsplit('/').next().unwrap_or(path).to_string();
    let added = keep_parts(storage, source, &title, &text);
    if added == 0 {
        return Err("This is already in your memory.".into());
    }
    if about_them {
        let earlier = storage.get_string_setting(crate::profile::IMPORTED_PROFILE, "");
        let kept: String = format!("{}\n\n{}", clean(&text), earlier).trim().chars().take(PROFILE_CHARS).collect();
        storage.set_string_setting(crate::profile::IMPORTED_PROFILE, &kept);
        crate::profile::mark_stale(storage);
    }
    Ok(ImportDone {
        lead: if about_them { "Added what your other agent knows about you.".to_string() } else { format!("Added {title}.") },
        rows: Vec::new(),
        note: "Jelly is reading it now. It shows in answers within a few minutes.".into(),
    })
}

// ---- Learning ----------------------------------------------------------------

static LEARNING: AtomicBool = AtomicBool::new(false);

/// Learns from the parts that wait, one at a time, off every other thread.
/// Stops when the model does not answer; the rest wait for the next start.
pub fn learn(app: AppHandle) {
    if LEARNING.swap(true, Ordering::SeqCst) {
        return;
    }
    std::thread::spawn(move || {
        let storage = app.state::<Storage>();
        let mut learned = 0;
        while let Some(p) = storage.next_import_part() {
            let digest = format!("Brought in by them from {} ({}):\n\n{}", p.source, p.title, p.text);
            let latest = chrono::DateTime::from_timestamp_millis(p.added_ms).map(|t| t.with_timezone(&chrono::Local).date_naive());
            let source = crate::storage::FactSource { conversation_id: &p.id, app_name: &p.source, excerpt: &digest, origin: "document" };
            match crate::jobs::digest_into_world(&storage, &digest, latest, &source) {
                Ok(_) => {
                    storage.mark_import_part_learned(&p.id, now_ms());
                    learned += 1;
                }
                Err(e) => {
                    println!("[import] learning stopped: {e}");
                    break;
                }
            }
        }
        if learned > 0 {
            println!("[import] learned from {learned} part(s)");
        }
        LEARNING.store(false, Ordering::SeqCst);
    });
}

// ---- Commands ----------------------------------------------------------------

/// "Add to memory" for pasted text.
#[tauri::command(async)]
pub fn import_memory_text(app: AppHandle, text: String) -> Result<ImportDone, String> {
    let done = add_text(&app.state::<Storage>(), &text)?;
    println!("[import] another AI app: {} character(s) added", text.chars().count());
    learn(app);
    Ok(done)
}

/// "Add to memory" for a file. `kind` is "meetings_csv",
/// "dictation_zip", "agent_memory" or "file".
#[tauri::command(async)]
pub fn import_memory_file(app: AppHandle, kind: String, path: String) -> Result<ImportDone, String> {
    let storage = app.state::<Storage>();
    let done = match kind.as_str() {
        "meetings_csv" => add_meetings_csv(&storage, &path)?,
        "dictation_zip" => add_dictation_zip(&storage, &path)?,
        "agent_memory" => add_file(&storage, &path, "Another agent", true)?,
        "file" => add_file(&storage, &path, "A file you added", false)?,
        _ => return Err("Jelly cannot read that kind of file yet.".into()),
    };
    println!("[import] {kind}: {}", done.lead);
    let _ = app.emit("meeting-notes-changed", ());
    learn(app);
    Ok(done)
}

/// "Choose file": the Mac's own file window, for one file of this kind. It
/// opens in this app, so what the person picks is theirs to give.
#[tauri::command(async)]
pub fn import_choose_file(app: AppHandle, ext: String) -> Option<String> {
    let (tx, rx) = std::sync::mpsc::channel();
    if app.run_on_main_thread(move || drop(tx.send(choose_panel(&ext)))).is_err() {
        return None;
    }
    // The window is open for as long as the person takes.
    crate::rt::block_on(async move { rx.recv().ok().flatten() })
}

#[cfg(target_os = "macos")]
fn choose_panel(ext: &str) -> Option<String> {
    use objc2_app_kit::{NSModalResponseOK, NSOpenPanel};
    use objc2_foundation::{MainThreadMarker, NSArray, NSString};
    let mtm = MainThreadMarker::new()?;
    // AppKit throws Objective-C exceptions, and one uncaught ends the app.
    objc2::exception::catch(std::panic::AssertUnwindSafe(|| {
        let panel = NSOpenPanel::openPanel(mtm);
        panel.setCanChooseFiles(true);
        panel.setCanChooseDirectories(false);
        panel.setAllowsMultipleSelection(false);
        // A failure here just leaves every file pickable.
        // "md,txt,json": any of these.
        let _ = objc2::exception::catch(std::panic::AssertUnwindSafe(|| {
            let kinds: Vec<_> = ext.split(',').map(|e| NSString::from_str(e.trim())).collect();
            #[allow(deprecated)]
            panel.setAllowedFileTypes(Some(&NSArray::from_retained_slice(&kinds)));
        }));
        if panel.runModal() != NSModalResponseOK {
            return None;
        }
        panel.URLs().iter().find_map(|u| u.path()).map(|p| p.to_string())
    }))
    .unwrap_or_else(|e| {
        println!("[import] the file window threw: {}", e.map(|e| format!("{e:?}")).unwrap_or_else(|| "unknown exception".into()));
        None
    })
}

#[cfg(not(target_os = "macos"))]
fn choose_panel(_ext: &str) -> Option<String> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    const CSV: &str = "Title,Created At,Attendees,Summary,Transcript\n\
        Launch plan,2026-03-12T10:00:00Z,\"Sinead <s@example.com>, Rowan\",We agreed the date.,Me: hello\n\
        No date,,,A summary,\n\
        Empty,2026-03-13T10:00:00Z,,,\n";

    #[test]
    fn a_meetings_file_gives_its_meetings_and_counts_what_it_cannot_read() {
        let (m, unread) = csv_meetings(CSV).unwrap();
        assert_eq!(m.len(), 1);
        assert_eq!(unread, 2);
        assert_eq!(m[0].title, "Launch plan");
        assert_eq!(m[0].people, vec!["Sinead", "Rowan"]);
        assert_eq!(m[0].summary, "We agreed the date.");
        assert_eq!(m[0].ended_at, m[0].started_at);
    }

    #[test]
    fn a_file_that_is_not_a_meetings_export_is_refused_in_plain_words() {
        let e = csv_meetings("a,b\n1,2\n").unwrap_err();
        assert!(e.contains("meeting notes export") && !e.contains("csv::"), "{e}");
    }

    #[test]
    fn the_same_meetings_file_twice_adds_nothing_the_second_time() {
        let s = Storage::in_memory_for_tests();
        let dir = std::env::temp_dir().join(format!("jelly-import-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("meetings.csv");
        std::fs::write(&path, CSV).unwrap();
        let first = add_meetings_csv(&s, path.to_str().unwrap()).unwrap();
        assert_eq!(first.rows[0].count, 1);
        let again = add_meetings_csv(&s, path.to_str().unwrap()).unwrap();
        assert_eq!(again.rows[0].count, 0);
        assert!(again.rows.iter().any(|r| r.label == "Already here" && r.count == 1));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn an_agents_memory_file_joins_the_profile_and_a_plain_file_does_not() {
        let s = Storage::in_memory_for_tests();
        let dir = std::env::temp_dir().join(format!("jelly-import-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let memory = dir.join("MEMORY.md");
        std::fs::write(&memory, "# Memory\n\n- Prefers short replies in English.\n- Ships the Mac and Windows apps together.\n").unwrap();
        let done = add_file(&s, memory.to_str().unwrap(), "Another agent", true).unwrap();
        assert!(done.lead.contains("your other agent"));
        assert!(s.get_string_setting(crate::profile::IMPORTED_PROFILE, "").contains("short replies"));
        assert!(add_file(&s, memory.to_str().unwrap(), "Another agent", true).is_err(), "only once");
        let notes = dir.join("notes.txt");
        std::fs::write(&notes, "Meeting with the design team about the onboarding flow on Friday.").unwrap();
        add_file(&s, notes.to_str().unwrap(), "A file you added", false).unwrap();
        assert!(!s.get_string_setting(crate::profile::IMPORTED_PROFILE, "").contains("onboarding"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn dates_are_read_the_ways_export_files_write_them() {
        assert!(when_ms("2026-03-12T10:00:00Z").is_some());
        assert!(when_ms("2026-03-12 10:00:00").is_some());
        assert!(when_ms("03/12/2026 10:00").is_some());
        assert!(when_ms("2026-03-12").is_some());
        assert_eq!(when_ms("1773309600"), Some(1_773_309_600_000));
        assert!(when_ms("soon").is_none());
    }

    #[test]
    fn pasted_text_is_kept_for_the_profile_and_only_once() {
        let s = Storage::in_memory_for_tests();
        let text = "I am a founder building a memory app. I prefer short, plain answers with bullet points.";
        assert!(add_text(&s, text).is_ok());
        assert!(s.get_string_setting(crate::profile::IMPORTED_PROFILE, "").contains("founder"));
        assert!(add_text(&s, text).is_err());
        assert!(add_text(&s, "too short").is_err());
    }

    /// Brought from "Find your first to-dos": the download goes into
    /// memory once, and its files come back to be read each time.
    #[test]
    fn a_brought_download_is_kept_once_and_handed_back_to_read() {
        use std::io::Write;
        let s = Storage::in_memory_for_tests();
        let dir = std::env::temp_dir().join(format!("jelly-import-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("dictation.zip");
        {
            let mut z = zip::ZipWriter::new(std::fs::File::create(&path).unwrap());
            z.start_file("history.json", zip::write::SimpleFileOptions::default()).unwrap();
            z.write_all(br#"[{"text":"Please send the launch plan to Sinead today."}]"#).unwrap();
            z.finish().unwrap();
        }
        let (done, files) = bring_dictation_zip(&s, path.to_str().unwrap()).unwrap();
        assert_eq!(done.lead, "Added 1 file from your dictation history.");
        assert!(files[0].1.contains("launch plan"));
        assert!(s.next_import_part().is_some());
        // Already in memory: a plain import says so, a brought one is still read.
        assert!(add_dictation_zip(&s, path.to_str().unwrap()).is_err());
        assert_eq!(bring_dictation_zip(&s, path.to_str().unwrap()).unwrap().1.len(), 1);
        let none = with_todos(done, 0, "Found in what you dictated.");
        assert_eq!(none.note, "Jelly found no to-dos in it. It is kept as memory.");
        assert_eq!(with_todos(none, 1, "x").note, "Jelly found 1 to-do. It is in Tasks now.");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_download_gives_the_writing_in_its_readable_files() {
        use std::io::Write;
        let mut buf = std::io::Cursor::new(Vec::new());
        {
            let mut z = zip::ZipWriter::new(&mut buf);
            let o = zip::write::SimpleFileOptions::default();
            z.start_file("history.json", o).unwrap();
            z.write_all(br#"[{"id":"1","text":"Please send the launch plan to Sinead today."}]"#).unwrap();
            z.start_file("history.sqlite", o).unwrap();
            z.write_all(b"binary").unwrap();
            z.finish().unwrap();
        }
        let files = zip_texts(buf.get_ref()).unwrap();
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].0, "history.json");
        assert!(files[0].1.contains("launch plan"));
        assert!(zip_texts(b"not a zip").is_err());
    }
}
