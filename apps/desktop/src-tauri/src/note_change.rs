//! "Change this note": the person asks Jelly
//! to change a note in a chat beside it, the model writes the new text, and
//! it is written to the note. The text before is kept ("The old version is
//! kept"); asking in the same chat gets it back. No version picker:
//! numbered versions are more than this needs.
//!
//! Also the open note's "Type it into an app": the note typed into the app
//! behind Smart Jelly, the same typing Ask Jelly's type_saved_note uses.

// Windows has no objc2; the shim's autoreleasepool just runs the closure.
#[cfg(windows)]
use crate::capture::win_ax::objc2;
use crate::storage::{JellyNote, NoteTurn, Storage};
use serde::Deserialize;
use tauri::State;

/// The most earlier versions the model sees, newest first.
const VERSIONS_SHOWN: usize = 5;
/// The chat lines the model sees, newest last.
const TURNS_SHOWN: usize = 8;

const CHANGE_SYSTEM: &str = crate::named_prompt!("note_change.change_system", "You are Jelly, the person's assistant. They are looking at one note in their Notepad and ask you, in a short chat beside it, to change it. You get THE NOTE'S TITLE, THE NOTE, EARLIER VERSIONS (1 is the most recent), THIS CHAT SO FAR and WHAT THEY ASK NOW.\nAnswer JSON only: {\"do\": \"change | restore | answer\", \"title\": \"…\", \"text\": \"…\", \"restore\": 0, \"said\": \"…\"}.\n- change: they want the note itself different (shorter, longer, warmer, another order, a line added or cut, fixed, translated, rewritten). text is the WHOLE new note, ready to use as it is: keep everything they did not ask to change and the note's own formatting. title is the note's title; change it only when they ask or the change makes it wrong. said is one short sentence saying what you did, past tense, such as \"Trimmed to {words} words.\" or \"Made the opening warmer.\" Write {words} where the new word count goes; never count words yourself.\n- restore: they want an earlier text back (\"put the old one back\", \"undo that\", \"the version before\"). restore is the number of that EARLIER VERSION as listed, 1 being the most recent. said says so, such as \"Put the earlier version back.\"\n- answer: they ask a question about the note, or for something that is not a change to its text (send it, post it, make a video of it). said answers in one or two short sentences and changes nothing; never say you changed, sent or posted anything in an answer.\nUse their writing and instructions below when you write in their voice. Never mention ids, models or version numbers in said. They may write in any language: write said in theirs.");

/// What the model answered.
#[derive(Debug, PartialEq)]
enum Change {
    Edit { title: String, text: String, said: String },
    Restore { n: usize, said: String },
    Answer { said: String },
}

fn parse_change(raw: &str) -> Option<Change> {
    #[derive(Deserialize)]
    struct Out {
        #[serde(default, rename = "do")]
        act: String,
        #[serde(default)]
        title: String,
        #[serde(default)]
        text: String,
        #[serde(default)]
        restore: usize,
        #[serde(default)]
        said: String,
    }
    let t = raw.trim().trim_start_matches("```json").trim_start_matches("```").trim_end_matches("```").trim();
    let o: Out = serde_json::from_str(t).ok()?;
    let said = o.said.trim().to_string();
    match o.act.trim() {
        "change" if !o.text.trim().is_empty() => Some(Change::Edit { title: o.title.trim().to_string(), text: o.text.trim().to_string(), said }),
        "restore" if o.restore >= 1 => Some(Change::Restore { n: o.restore, said }),
        "answer" if !said.is_empty() => Some(Change::Answer { said }),
        _ => None,
    }
}

fn words(text: &str) -> usize {
    text.split_whitespace().count()
}

/// Jelly's line after a change: the model's sentence with the real word
/// count in it, no dashes, and the promise the code keeps, said by the code.
fn reply_line(said: &str, new_text: &str, fallback: &str) -> String {
    let said = said.trim();
    let said = if said.is_empty() { fallback } else { said };
    let mut line = said.replace("{words}", &words(new_text).to_string()).replace(" — ", ", ").replace('—', ", ").replace(" – ", ", ").replace('–', "-");
    if !line.ends_with(['.', '!', '?']) {
        line.push('.');
    }
    format!("{line} The old version is kept.")
}

fn prompt(storage: &Storage, note: &JellyNote, ask: &str) -> String {
    let mut p = format!("THE NOTE'S TITLE: {}\n\nTHE NOTE ({} words):\n{}\n", note.title, words(&note.body), note.body.chars().take(12_000).collect::<String>());
    let versions = storage.jelly_note_versions(&note.id, VERSIONS_SHOWN);
    if !versions.is_empty() {
        p.push_str("\nEARLIER VERSIONS, kept when Jelly changed it (1 is the most recent):\n");
        for (i, v) in versions.iter().enumerate() {
            p.push_str(&format!("--- EARLIER VERSION {} (kept {}), titled \"{}\":\n{}\n", i + 1, crate::episodes::clock_date(v.kept_at), v.title, v.body.chars().take(4_000).collect::<String>()));
        }
    }
    let turns = storage.jelly_note_turns(&note.id);
    if !turns.is_empty() {
        p.push_str("\nTHIS CHAT SO FAR:\n");
        for t in turns.iter().rev().take(TURNS_SHOWN).rev() {
            p.push_str(&format!("{}: {}\n", if t.speaker == "user" { "Them" } else { "Jelly" }, t.text));
        }
    }
    for block in [crate::profile::about_block(storage), crate::profile::standing_instructions_block(storage), crate::your_voice::block(storage, &crate::your_voice::Target::piece("Notepad", ""))] {
        if !block.trim().is_empty() {
            p.push('\n');
            p.push_str(&block);
            p.push('\n');
        }
    }
    p.push_str(&format!("\nWHAT THEY ASK NOW: {ask}\n"));
    p
}

/// Writes `title`/`text` to the note, the text before kept first, and reads
/// both back. On any failed step the note is left as it was.
fn write_change(storage: &Storage, note: &JellyNote, title: &str, text: &str) -> Result<JellyNote, String> {
    const NOT_SAVED: &str = "I couldn't save the change, so the note is as it was. Try again.";
    let kept = storage.keep_jelly_note_version(&note.id, &note.title, &note.body).ok_or(NOT_SAVED)?;
    if !storage.jelly_note_versions(&note.id, 1).first().is_some_and(|v| v.id == kept && v.body == note.body) {
        return Err(NOT_SAVED.into());
    }
    let title = if title.trim().is_empty() { note.title.as_str() } else { title.trim() };
    if !storage.update_jelly_note(&note.id, title, text) {
        return Err(NOT_SAVED.into());
    }
    match storage.get_jelly_note(&note.id) {
        Some(n) if n.body.trim() == text.trim() && n.title == title => Ok(n),
        _ => {
            storage.update_jelly_note(&note.id, &note.title, &note.body);
            Err(NOT_SAVED.into())
        }
    }
}

/// The result of one ask: the note as it is now and the whole chat.
#[derive(serde::Serialize)]
pub struct NoteChanged {
    pub note: JellyNote,
    pub turns: Vec<NoteTurn>,
    pub changed: bool,
}

fn change(storage: &Storage, note_id: &str, ask: &str) -> Result<NoteChanged, String> {
    let ask = ask.trim();
    if ask.is_empty() {
        return Err("Say what to change.".into());
    }
    let note = storage.get_jelly_note(note_id).ok_or("That note isn't here any more.")?;
    // Read under the lock, asked unlocked: every storage call above and
    // below takes and drops the lock itself.
    let p = prompt(storage, &note, ask);
    let system = format!("{CHANGE_SYSTEM}\n\n{}", crate::deliberation::NO_DASHES);
    let raw = crate::openai::generate_json(&system, &p, "voice_write").map_err(|e| {
        println!("[notes] change not made: {}", e.0.chars().take(160).collect::<String>());
        "I couldn't change it just now. The note is as it was. Try again.".to_string()
    })?;
    let parsed = parse_change(&raw).ok_or("I couldn't change it just now. The note is as it was. Try again.")?;
    let (now, said, changed) = match parsed {
        Change::Edit { title, text, said } => {
            if text.trim() == note.body.trim() && (title.is_empty() || title == note.title) {
                (note.clone(), "It already reads that way, so I left it as it is.".to_string(), false)
            } else {
                let n = write_change(storage, &note, &title, &text)?;
                let line = reply_line(&said, &n.body, "Changed it");
                (n, line, true)
            }
        }
        Change::Restore { n, said } => {
            let Some(v) = storage.jelly_note_versions(&note.id, VERSIONS_SHOWN).into_iter().nth(n - 1) else {
                return Err("There is no earlier version to put back.".into());
            };
            let back = write_change(storage, &note, &v.title, &v.body)?;
            let line = reply_line(&said, &back.body, "Put the earlier version back");
            (back, line, true)
        }
        Change::Answer { said } => (note.clone(), said.replace(" — ", ", ").replace('—', ", "), false),
    };
    println!("[notes] note change asked: {}", if changed { "changed, old text kept" } else { "nothing changed" });
    storage.add_jelly_note_turn(&note.id, "user", ask);
    storage.add_jelly_note_turn(&note.id, "jelly", &said);
    Ok(NoteChanged { note: now, turns: storage.jelly_note_turns(&note.id), changed })
}

/// One message in a note's "Change this note" chat.
#[tauri::command(async)]
pub fn change_note(storage: State<Storage>, note_id: String, ask: String) -> Result<NoteChanged, String> {
    change(&storage, &note_id, &ask)
}

/// The note's chat so far, oldest first.
#[tauri::command(async)]
pub fn note_turns(storage: State<Storage>, note_id: String) -> Vec<NoteTurn> {
    storage.jelly_note_turns(&note_id)
}

/// "Type it into an app": the note's text typed into the app behind Smart
/// Jelly, where its cursor is. The press is the ask; never sent, never over
/// text already in the box.
#[tauri::command(async)]
pub fn type_note_into_app(storage: State<Storage>, note_id: String) -> Result<String, String> {
    use crate::screen_look::NotTyped;
    let note = storage.get_jelly_note(&note_id).ok_or("That note isn't here any more.")?;
    let app = crate::screen_look::window_behind().map(|w| w.app).unwrap_or_else(|| "the app".into());
    let typed = objc2::rc::autoreleasepool(|_| crate::screen_look::type_piece_into(None, None, &note.body, crate::screen_look::Place::default()));
    match typed {
        Ok(t) => {
            println!("[notes] typed a note ({} words) into {}", words(&note.body), t.app);
            Ok(format!("Typed into {}. Nothing is sent.", t.app))
        }
        Err(NotTyped::HasText | NotTyped::EarlierText) => Err(format!("{app}'s box already has text, so I didn't type over it. Click into an empty box there and press Type it into an app again.")),
        Err(e) => Err(e.for_person(&app)),
    }
}

/// Every named prompt in this file, for the registry test.
#[cfg(test)]
pub(crate) fn named_prompts() -> Vec<String> {
    vec![CHANGE_SYSTEM.to_string()]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_each_kind_of_answer() {
        assert_eq!(
            parse_change(r#"{"do":"change","title":"Riemann","text":"Short now.","said":"Trimmed to {words} words."}"#),
            Some(Change::Edit { title: "Riemann".into(), text: "Short now.".into(), said: "Trimmed to {words} words.".into() })
        );
        assert_eq!(parse_change(r#"{"do":"restore","restore":1,"said":"Put it back."}"#), Some(Change::Restore { n: 1, said: "Put it back.".into() }));
        assert_eq!(parse_change(r#"{"do":"answer","said":"It reads in about a minute."}"#), Some(Change::Answer { said: "It reads in about a minute.".into() }));
        // A change with no text, or a restore of nothing, changes nothing.
        assert_eq!(parse_change(r#"{"do":"change","text":"  ","said":"Done."}"#), None);
        assert_eq!(parse_change(r#"{"do":"restore","restore":0}"#), None);
        assert_eq!(parse_change("not json"), None);
    }

    #[test]
    fn the_reply_counts_the_words_and_says_the_old_text_is_kept() {
        assert_eq!(reply_line("Trimmed to {words} words.", "one two three", "Changed it"), "Trimmed to 3 words. The old version is kept.");
        assert_eq!(reply_line("", "a b", "Changed it"), "Changed it. The old version is kept.");
        assert_eq!(reply_line("Cut the intro — tighter now", "a", "x"), "Cut the intro, tighter now. The old version is kept.");
    }

    #[test]
    fn a_change_keeps_the_text_before_and_reads_back() {
        let s = Storage::in_memory_for_tests();
        let id = s.insert_jelly_note("Riemann", "A long script about primes.", "spoken", None);
        let note = s.get_jelly_note(&id).unwrap();
        let after = write_change(&s, &note, "", "Short script.").unwrap();
        assert_eq!(after.body, "Short script.");
        assert_eq!(after.title, "Riemann", "an empty title keeps the note's own");
        let kept = s.jelly_note_versions(&id, 5);
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].body, "A long script about primes.");
        // Putting it back keeps the newer text too.
        let back = write_change(&s, &after, &kept[0].title, &kept[0].body).unwrap();
        assert_eq!(back.body, "A long script about primes.");
        assert_eq!(s.jelly_note_versions(&id, 5)[0].body, "Short script.");
        s.add_jelly_note_turn(&id, "user", "shorter");
        assert_eq!(s.jelly_note_turns(&id).len(), 1);
        // Deleting the note takes its versions and chat with it.
        s.delete_jelly_note(&id);
        assert!(s.jelly_note_versions(&id, 5).is_empty() && s.jelly_note_turns(&id).is_empty());
    }
}
