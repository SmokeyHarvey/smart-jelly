//! Notes on the phone, which behave like the menu bar inbox. The phone's
//! Notes tab reads the
//! Notepad from this Mac and writes into it, sealed end to end like every
//! other phone op (phone.rs). A note written on the phone goes the menu bar
//! inbox's way (`commands::write_jelly_note`): kept as theirs, then read by
//! the model for to-dos, each one tracked in Tasks and linked to the note.
//!
//! Where a note is kept is behind `keep` alone, so moving notes onto the
//! account's synced timeline later changes one function.

use serde_json::{json, Value};
use tauri::AppHandle;

use crate::storage::{JellyNote, Storage, NOTE_ORIGIN_WRITTEN};

/// The most notes the list carries; search reaches further back.
const LIST_MAX: usize = 300;
const SEARCH_MAX: usize = 2_000;
/// The line under a note's title in the list.
const PREVIEW_CHARS: usize = 160;
/// A note longer than this is cut on the phone (a script, a long piece).
const BODY_MAX: usize = 60_000;
const NOTE_MAX: usize = 20_000;

fn mine(n: &JellyNote) -> bool {
    n.origin == NOTE_ORIGIN_WRITTEN
}

/// Where a Jelly note came from, in the list's words.
fn from_words(n: &JellyNote) -> &'static str {
    match n.origin.as_str() {
        "spoken" | "typed" => "from Ask Jelly",
        "checkin" => "from a check in",
        "backup" => "kept before a change",
        _ => "",
    }
}

fn preview(body: &str) -> String {
    let flat: String = body.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() <= PREVIEW_CHARS {
        flat
    } else {
        format!("{}…", flat.chars().take(PREVIEW_CHARS).collect::<String>().trim_end())
    }
}

fn row(n: &JellyNote) -> Value {
    json!({
        "id": n.id,
        "title": n.title,
        "preview": preview(&n.body),
        "mine": mine(n),
        "kind": n.kind.clone().unwrap_or_else(|| "note".to_string()),
        "from": from_words(n),
        "at": n.created_at,
        "edited_at": n.edited_at,
    })
}

/// The list, newest first: everything in the Notepad, or what matches the
/// words they searched for (title or text), further back.
pub fn list(storage: &Storage, query: &str) -> Value {
    let q = query.trim().to_lowercase();
    let notes = if q.is_empty() {
        storage.list_jelly_notes(LIST_MAX)
    } else {
        let words: Vec<&str> = q.split_whitespace().collect();
        storage
            .list_jelly_notes(SEARCH_MAX)
            .into_iter()
            .filter(|n| {
                let hay = format!("{} {}", n.title, n.body).to_lowercase();
                words.iter().all(|w| hay.contains(w))
            })
            .take(LIST_MAX)
            .collect()
    };
    json!({ "notes": notes.iter().map(row).collect::<Vec<_>>() })
}

/// One note in full, with the to-dos made from it and where each stands.
pub fn one(storage: &Storage, id: &str) -> Result<Value, String> {
    let n = storage.get_jelly_note(id).ok_or("That note isn't in your Notepad any more.")?;
    let mut body: String = n.body.chars().take(BODY_MAX).collect();
    if n.body.chars().count() > BODY_MAX {
        body.push_str("\n\nThe rest is in Notepad on your Mac.");
    }
    let todos: Vec<Value> = crate::quick_note::todos_of_note(storage, id)
        .into_iter()
        .filter_map(|tid| storage.get_task(&tid))
        .map(|t| json!({ "id": t.id, "title": t.description, "status": t.status }))
        .collect();
    let mut v = row(&n);
    v["body"] = json!(body);
    v["todos"] = json!(todos);
    Ok(v)
}

/// Kept as theirs: the one place a note from the phone is stored. The phone
/// names each note, so one that already came over the account's timeline
/// (written while this computer was off) and is sent
/// again from the phone's queue is kept once. `None` when it was already
/// here.
fn keep(storage: &Storage, id: &str, title: &str, body: &str) -> Option<String> {
    if !valid_id(id) {
        return Some(storage.insert_jelly_note(title, body, NOTE_ORIGIN_WRITTEN, None));
    }
    if storage.get_jelly_note(id).is_some() {
        return None;
    }
    let now = crate::jobs::now_ms() as i64;
    storage
        .with_conn(|c| c.execute(
            "INSERT OR IGNORE INTO jelly_notes (id, title, body, origin, session_id, created_at) VALUES (?1, ?2, ?3, ?4, NULL, ?5)",
            rusqlite::params![id, title.trim(), body.trim(), NOTE_ORIGIN_WRITTEN, now],
        ))
        .ok()
        .filter(|n| *n > 0)
        .map(|_| id.to_string())
}

/// A note id the phone made: letters, digits and dashes.
fn valid_id(id: &str) -> bool {
    (8..=64).contains(&id.len()) && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
}

/// Notes already read for to-dos, so each is read once however it came.
const CHECKED_KEY: &str = "phone_notes_checked";
const CHECKED_KEEP: usize = 2_000;

/// Reads a note for to-dos the first time only (the menu bar inbox's
/// check). True when it was read now.
fn check_once(app: &AppHandle, storage: &Storage, id: &str, body: &str) -> bool {
    if !first_check(storage, id) {
        return false;
    }
    crate::quick_note::check_in_background(app, id, body);
    true
}

/// Marks a note as read for to-dos; false when it already was.
fn first_check(storage: &Storage, id: &str) -> bool {
    let mut seen: Vec<String> = serde_json::from_str(&storage.get_string_setting(CHECKED_KEY, "[]")).unwrap_or_default();
    if seen.iter().any(|s| s == id) {
        return false;
    }
    seen.push(id.to_string());
    let over = seen.len().saturating_sub(CHECKED_KEEP);
    seen.drain(..over);
    storage.set_string_setting(CHECKED_KEY, &serde_json::to_string(&seen).unwrap_or_else(|_| "[]".into()));
    true
}

/// A note that came over the account's timeline from the phone while every
/// computer was off: read for to-dos here, once, as if
/// it had been written in the menu bar inbox.
pub fn arrived(app: &AppHandle, storage: &Storage, id: &str) {
    let Some(n) = storage.get_jelly_note(id) else { return };
    if n.origin != NOTE_ORIGIN_WRITTEN || n.body.trim().is_empty() {
        return;
    }
    if check_once(app, storage, id, &n.body) {
        println!("[notes] a note from the phone came over the timeline: read for to-dos");
    }
}

/// A note they wrote on the phone, the menu bar inbox's way: kept, then read
/// for to-dos in the background, each linked to the note.
pub fn write(app: &AppHandle, storage: &Storage, id: &str, title: &str, body: &str) -> Result<Value, String> {
    let body = body.trim();
    if body.is_empty() {
        return Err("Write something first.".into());
    }
    if body.chars().count() > NOTE_MAX {
        return Err("That note is too long for here. Write it in Notepad on your Mac.".into());
    }
    let title = title.trim();
    let title = if title.is_empty() { crate::commands::first_words(body) } else { title.chars().take(120).collect() };
    let id = match keep(storage, id, &title, body) {
        Some(new_id) => {
            check_once(app, storage, &new_id, body);
            new_id
        }
        // Already here (it came over the timeline): kept once, read once.
        None => {
            arrived(app, storage, id);
            id.to_string()
        }
    };
    let n = storage.get_jelly_note(&id).ok_or("That didn't save. Try again.")?;
    Ok(json!({ "ok": true, "note": row(&n), "said": "Saved to Notepad. Jelly is checking it for to-dos." }))
}

/// Their own note changed on the phone. Jelly's notes are changed by asking
/// Jelly, as on the Mac. A changed note is read for to-dos again; one that
/// is already open is not added twice (`quick_note::add`).
pub fn edit(app: &AppHandle, storage: &Storage, id: &str, title: &str, body: &str) -> Result<Value, String> {
    let n = storage.get_jelly_note(id).ok_or("That note isn't in your Notepad any more.")?;
    if !mine(&n) {
        return Err("Jelly wrote this one. Ask Jelly to change it.".into());
    }
    let body = body.trim();
    if body.is_empty() {
        return Err("Write something first.".into());
    }
    let title = title.trim();
    let title = if title.is_empty() { crate::commands::first_words(body) } else { title.chars().take(120).collect() };
    if !storage.update_jelly_note(id, &title, body) {
        return Err("That didn't save. Try again.".into());
    }
    crate::quick_note::check_in_background(app, id, body);
    let n = storage.get_jelly_note(id).ok_or("That didn't save. Try again.")?;
    Ok(json!({ "ok": true, "note": row(&n), "said": "Saved." }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_list_says_whose_each_note_is_and_finds_by_words() {
        let s = Storage::in_memory_for_tests();
        s.insert_jelly_note("Groceries", "milk and eggs", NOTE_ORIGIN_WRITTEN, None);
        s.insert_jelly_note("The Riemann Hypothesis", "Prime numbers look random. So why is there a million dollar problem about them?", "spoken", None);
        let all = list(&s, "");
        let notes = all["notes"].as_array().unwrap();
        assert_eq!(notes.len(), 2);
        let mine_row = notes.iter().find(|n| n["title"] == "Groceries").unwrap();
        assert_eq!(mine_row["mine"], true);
        let jelly = notes.iter().find(|n| n["title"] == "The Riemann Hypothesis").unwrap();
        assert_eq!(jelly["mine"], false);
        assert_eq!(jelly["from"], "from Ask Jelly");
        let found = list(&s, "prime million");
        assert_eq!(found["notes"].as_array().unwrap().len(), 1);
        assert!(list(&s, "nothing like this").get("notes").unwrap().as_array().unwrap().is_empty());
    }

    #[test]
    fn a_note_opens_in_full_with_the_todos_made_from_it() {
        let s = Storage::in_memory_for_tests();
        let id = keep(&s, "", "Yannick", "Ask Yannick for the Northfield test results before Friday").unwrap();
        let t = s.insert_task("Ask Yannick for the Northfield test results", None, None, "Quick note", None, "", None, None, "medium", Some("Found in your quick note."));
        crate::quick_note::link_todos(&s, &id, &[t.id.clone()]);
        let v = one(&s, &id).unwrap();
        assert_eq!(v["body"], "Ask Yannick for the Northfield test results before Friday");
        assert_eq!(v["todos"][0]["id"], t.id);
        assert_eq!(v["todos"][0]["status"], "open");
        assert!(one(&s, "no-such-note").is_err());
    }

    #[test]
    fn a_phone_note_is_kept_as_theirs_in_the_notepad() {
        let s = Storage::in_memory_for_tests();
        let id = keep(&s, "", "Idea", "An app that draws maths in 3D").unwrap();
        let n = s.get_jelly_note(&id).unwrap();
        assert_eq!(n.origin, NOTE_ORIGIN_WRITTEN);
        assert!(s.list_jelly_notes(10).iter().any(|x| x.id == id));
    }

    /// A phone note sent twice, over the timeline and from the phone's queue,
    /// is kept once and read for to-dos once.
    #[test]
    fn a_note_the_phone_named_is_kept_once_and_read_once() {
        let s = Storage::in_memory_for_tests();
        let id = "9c2f6a1e-4b7d-4f1a-9a3e-2b6c8d0e1f23";
        assert_eq!(keep(&s, id, "Yannick", "Ask Yannick for the results").as_deref(), Some(id));
        assert!(keep(&s, id, "Yannick", "Ask Yannick for the results").is_none(), "the second copy is not kept");
        assert_eq!(s.list_jelly_notes(10).iter().filter(|n| n.id == id).count(), 1);
        assert!(first_check(&s, id));
        assert!(!first_check(&s, id), "read for to-dos once");
        assert!(first_check(&s, "another-note-id"));
        assert!(!valid_id("x") && !valid_id("has space in it") && valid_id(id));
    }

    #[test]
    fn previews_are_one_short_line() {
        let long = "word ".repeat(200);
        let p = preview(&long);
        assert!(p.chars().count() <= PREVIEW_CHARS + 1);
        assert!(p.ends_with('…'));
        assert_eq!(preview("a\n\nb"), "a b");
    }
}
