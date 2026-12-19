//! A quick note into Open Loops.
//!
//! From the menu bar's note box, a note goes in one of two ways:
//! - **as written**: the note becomes one to-do, titled by its first line;
//! - **read by the model**: the mid tier (`note_todos` in `openai.rs`)
//!   lists the to-dos in the note, each with the reason it is one, and
//!   each joins Open Loops with that reason kept as the task's reasoning.
//!
//! The model is held to the note: a deadline must be words that are in
//! the note (or it is dropped, never guessed), titles are capped, and a
//! to-do already open is not added twice.

use crate::storage::{Storage, Task};
use serde::Serialize;
use tauri::{AppHandle, Emitter};

/// Where these to-dos say they came from, in the list and the task pane.
pub const SOURCE: &str = "Quick note";
const MAX_TODOS: usize = 8;
const MAX_TITLE: usize = 120;

#[derive(Serialize)]
pub struct NoteLoops {
    /// The to-dos added, newest last.
    pub added: Vec<Task>,
    /// Titles skipped because the same thing is already open.
    pub already_open: Vec<String>,
}

/// One to-do the model found, before it is checked against the note.
#[derive(Debug, PartialEq)]
pub struct NoteTodo {
    pub title: String,
    pub deadline: Option<String>,
    pub why: String,
}

const SYSTEM: &str = crate::named_prompt!("quick_note.system", "You read a short note a person wrote to themselves and list the to-dos in it: things they mean to do. A plan, a reminder or a promise to someone is a to-do. A fact, an idea to think about, or something another person will do is not, unless the note says the writer must act on it. For each to-do give:\n- \"title\": a short instruction starting with a verb, at most 8 words, in the note's own language and words (keep Hinglish as Hinglish).\n- \"deadline\": the exact words in the note that say when, copied as written, or null when the note does not say. Never work out or invent a date.\n- \"why\": one short sentence saying which words in the note make it a to-do.\nReturn JSON: {\"todos\": [{\"title\": \"...\", \"deadline\": null, \"why\": \"...\"}]}. Return {\"todos\": []} when the note holds no to-do. One to-do per thing to do; do not split one task into steps.");

/// The model's answer, held to the note.
pub fn parse_todos(raw: &str, note: &str) -> Vec<NoteTodo> {
    let Ok(v) = serde_json::from_str::<serde_json::Value>(raw) else { return Vec::new() };
    let note_lower = note.to_lowercase();
    let mut out: Vec<NoteTodo> = Vec::new();
    for item in v.get("todos").and_then(|t| t.as_array()).into_iter().flatten() {
        let title = item.get("title").and_then(|t| t.as_str()).unwrap_or("").trim();
        if title.is_empty() {
            continue;
        }
        let title: String = title.chars().take(MAX_TITLE).collect();
        // A deadline only stands when its words are in the note.
        let deadline = item
            .get("deadline")
            .and_then(|d| d.as_str())
            .map(str::trim)
            .filter(|d| !d.is_empty() && note_lower.contains(&d.to_lowercase()))
            .map(str::to_string);
        let why = item.get("why").and_then(|w| w.as_str()).unwrap_or("").trim().to_string();
        if out.iter().any(|t| Storage::descriptions_are_similar(&t.title, &title)) {
            continue;
        }
        out.push(NoteTodo { title, deadline, why });
        if out.len() == MAX_TODOS {
            break;
        }
    }
    out
}

/// The note's first line, as the title of a to-do added as written.
fn first_line(note: &str) -> String {
    let line = note.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("");
    line.chars().take(MAX_TITLE).collect()
}

fn add(
    storage: &Storage,
    title: &str,
    deadline: Option<&str>,
    note: &str,
    confidence: &str,
    reasoning: &str,
    out: &mut NoteLoops,
) {
    if storage.list_tasks().iter().any(|t| t.status == "open" && Storage::descriptions_are_similar(&t.description, title)) {
        out.already_open.push(title.to_string());
        return;
    }
    let deadline_ts = deadline.and_then(|d| crate::tasks::parse_deadline_label(d, chrono::Utc::now().timestamp_millis()));
    let snippet: String = note.trim().chars().take(400).collect();
    let task = storage.insert_task(
        title,
        None,
        storage.get_open_session_id().as_deref(),
        SOURCE,
        None,
        &snippet,
        deadline_ts,
        deadline,
        confidence,
        Some(reasoning),
    );
    out.added.push(task);
}

/// The to-dos the model found in a note, each added with its reason.
fn add_found(storage: &Storage, raw: &str, note: &str, out: &mut NoteLoops) {
    for t in parse_todos(raw, note) {
        let reasoning = if t.why.is_empty() {
            "Found in your quick note.".to_string()
        } else {
            format!("Found in your quick note: {}", t.why)
        };
        add(storage, &t.title, t.deadline.as_deref(), note, "medium", &reasoning, out);
    }
}

/// `mode`: "as_written" adds the note as one to-do; "find" has the model
/// list the to-dos in it.
pub fn note_to_loops(app: &AppHandle, storage: &Storage, note: &str, mode: &str) -> Result<NoteLoops, String> {
    let note = note.trim();
    if note.is_empty() {
        return Err("The note is empty.".to_string());
    }
    let mut out = NoteLoops { added: Vec::new(), already_open: Vec::new() };
    match mode {
        "as_written" => {
            let title = first_line(note);
            add(storage, &title, None, note, "high", "You added it from a quick note.", &mut out);
        }
        "find" => {
            // The raw error to the log, a plain sentence to the person.
            let raw = crate::deliberation::note_todos(SYSTEM, note).map_err(|e| {
                println!("[quick_note] find failed: {}", e.0);
                "Jelly couldn't read this note just now. Try again in a moment.".to_string()
            })?;
            add_found(storage, &raw, note, &mut out);
        }
        other => return Err(format!("unknown mode {other:?}")),
    }
    println!("[quick_note] {mode}: {} added, {} already open", out.added.len(), out.already_open.len());
    if !out.added.is_empty() {
        let _ = app.emit("tasks-changed", ());
    }
    Ok(out)
}

/// Which to-dos each note made, kept beside the notes: note id to task ids.
const NOTE_TODOS_KEY: &str = "note_todos";
/// The most notes whose links are kept; the oldest go first.
const NOTE_TODOS_KEEP: usize = 1_000;

fn note_links(storage: &Storage) -> Vec<(String, Vec<String>)> {
    serde_json::from_str(&storage.get_string_setting(NOTE_TODOS_KEY, "[]")).unwrap_or_default()
}

/// The to-dos made from a note are kept with it (a changed note adds to them).
pub fn link_todos(storage: &Storage, note_id: &str, task_ids: &[String]) {
    if task_ids.is_empty() {
        return;
    }
    let mut links = note_links(storage);
    match links.iter_mut().find(|(n, _)| n == note_id) {
        Some((_, ids)) => {
            for t in task_ids {
                if !ids.contains(t) {
                    ids.push(t.clone());
                }
            }
        }
        None => links.push((note_id.to_string(), task_ids.to_vec())),
    }
    let over = links.len().saturating_sub(NOTE_TODOS_KEEP);
    links.drain(..over);
    storage.set_string_setting(NOTE_TODOS_KEY, &serde_json::to_string(&links).unwrap_or_else(|_| "[]".into()));
}

/// The to-dos a note made, oldest first.
pub fn todos_of_note(storage: &Storage, note_id: &str) -> Vec<String> {
    note_links(storage).into_iter().find(|(n, _)| n == note_id).map(|(_, ids)| ids).unwrap_or_default()
}

/// What a saved note's check found, for the screen that saved it.
#[derive(Clone, Serialize)]
pub struct NoteTodos {
    pub note_id: String,
    pub added: Vec<String>,
    pub already_open: Vec<String>,
    /// The check could not run (not signed in, offline).
    pub failed: bool,
}

/// Reads a just-saved note for to-dos off the calling thread, then emits
/// `note-todos` with what was added. Never blocks the save.
pub fn check_in_background(app: &AppHandle, note_id: &str, note: &str) {
    let app = app.clone();
    let note_id = note_id.to_string();
    let note = note.to_string();
    std::thread::spawn(move || {
        use tauri::Manager;
        let storage = app.state::<Storage>();
        let report = match note_to_loops(&app, &storage, &note, "find") {
            Ok(r) => {
                // The note keeps the to-dos made from it, for the phone's note and the Notepad.
                link_todos(&storage, &note_id, &r.added.iter().map(|t| t.id.clone()).collect::<Vec<_>>());
                NoteTodos {
                note_id,
                added: r.added.iter().map(|t| t.description.clone()).collect(),
                already_open: r.already_open,
                failed: false,
            }
            }
            Err(e) => {
                println!("[quick_note] check failed: {e}");
                NoteTodos { note_id, added: Vec::new(), already_open: Vec::new(), failed: true }
            }
        };
        let _ = app.emit("note-todos", report);
    });
}

/// Every named prompt in this file, for the registry test.
#[cfg(test)]
pub(crate) fn named_prompts() -> Vec<String> {
    vec![SYSTEM.to_string()]
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A note from the phone or the menu bar: a commitment in it becomes a
    /// tracked to-do linked to the note; a note with none makes nothing.
    #[test]
    fn a_note_with_a_commitment_makes_a_linked_todo_and_one_without_makes_none() {
        let s = Storage::in_memory_for_tests();
        let note = "Ask Yannick for the test results before Friday";
        let id = s.insert_jelly_note("Yannick", note, crate::storage::NOTE_ORIGIN_WRITTEN, None);
        let mut out = NoteLoops { added: Vec::new(), already_open: Vec::new() };
        add_found(&s, r#"{"todos":[{"title":"Ask Yannick for the test results","deadline":"before Friday","why":"They mean to ask him."}]}"#, note, &mut out);
        assert_eq!(out.added.len(), 1);
        link_todos(&s, &id, &out.added.iter().map(|t| t.id.clone()).collect::<Vec<_>>());
        assert_eq!(todos_of_note(&s, &id), vec![out.added[0].id.clone()]);
        assert!(s.list_tasks().iter().any(|t| t.id == out.added[0].id && t.status == "open"));

        let idea = "An app that draws maths in 3D would be lovely";
        let id2 = s.insert_jelly_note("Idea", idea, crate::storage::NOTE_ORIGIN_WRITTEN, None);
        let mut none = NoteLoops { added: Vec::new(), already_open: Vec::new() };
        add_found(&s, r#"{"todos":[]}"#, idea, &mut none);
        assert!(none.added.is_empty());
        link_todos(&s, &id2, &[]);
        assert!(todos_of_note(&s, &id2).is_empty());
    }

    #[test]
    fn keeps_titles_and_reasons() {
        let raw = r#"{"todos":[{"title":"Send Maya the homepage text","deadline":"by friday","why":"You wrote that you need to send it."}]}"#;
        let got = parse_todos(raw, "need to send maya the homepage text by Friday");
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].title, "Send Maya the homepage text");
        assert_eq!(got[0].deadline.as_deref(), Some("by friday"));
        assert!(got[0].why.contains("send"));
    }

    #[test]
    fn drops_a_deadline_the_note_never_said() {
        let raw = r#"{"todos":[{"title":"Book the hotel","deadline":"tomorrow","why":"x"}]}"#;
        let got = parse_todos(raw, "book the hotel in goa");
        assert_eq!(got[0].deadline, None);
    }

    #[test]
    fn empty_and_broken_answers_add_nothing() {
        assert!(parse_todos(r#"{"todos":[]}"#, "just a thought").is_empty());
        assert!(parse_todos("not json", "x").is_empty());
        assert!(parse_todos(r#"{"todos":[{"title":"  ","why":"x"}]}"#, "x").is_empty());
    }

    #[test]
    fn caps_titles_and_count_and_skips_repeats() {
        let long = "a".repeat(300);
        let raw = format!(r#"{{"todos":[{{"title":"{long}","why":"x"}}]}}"#);
        assert_eq!(parse_todos(&raw, "x")[0].title.chars().count(), MAX_TITLE);
        let things = ["Call mom", "Book flights", "Pay rent", "Email Arnav", "Buy a cake", "Renew passport", "Fix the bike", "Water plants", "Send invoice", "Read contract", "Pick up laundry", "Plan the trip"];
        let many: Vec<String> = things.iter().map(|t| format!(r#"{{"title":"{t}","why":"x"}}"#)).collect();
        let raw = format!(r#"{{"todos":[{}]}}"#, many.join(","));
        assert_eq!(parse_todos(&raw, "x").len(), MAX_TODOS);
        let raw = r#"{"todos":[{"title":"Book the hotel in Goa","why":"x"},{"title":"Book the hotel in Goa","why":"y"}]}"#;
        assert_eq!(parse_todos(raw, "x").len(), 1);
    }

    #[test]
    fn first_line_titles_a_note_added_as_written() {
        assert_eq!(first_line("\n  Call mom about Sunday\nand the cake"), "Call mom about Sunday");
    }
}
