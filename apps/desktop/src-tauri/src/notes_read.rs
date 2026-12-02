//! The person's recent Apple Notes, read for "Find my to-dos".
//!
//! Notes is asked through the same scripting route the journal is written
//! by (`notes_export.rs`), never through its database file, and only when
//! the person presses the button. People keep passwords and card numbers
//! in Notes: a note that holds one is left out whole, the rest pass
//! through the scrubbing used before text goes to a model, and no note's
//! text is ever printed.

use crate::storage::Storage;

/// How far back a note's last change may be.
pub(crate) const RECENT_DAYS: i64 = 14;
/// Notes read in one run, newest first.
pub(crate) const MAX_NOTES: usize = 20;
/// How much of one note is read.
pub(crate) const NOTE_CHARS: usize = 6_000;
/// How long Notes may take to answer.
#[cfg(target_os = "macos")]
const WAIT: std::time::Duration = std::time::Duration::from_secs(60);

/// Jelly's own journal entries.
const OWN_FOLDER: &str = "Smart Jelly";

pub(crate) const NOT_ALLOWED: &str = "Not allowed. You can allow it in System Settings, under Privacy & Security, Automation.";
pub(crate) const NOT_READ: &str = "Jelly could not read your notes. Try again later.";
pub(crate) const NONE_RECENT: &str = "Jelly found no notes from the last two weeks.";

/// The names Notes gives its trash folder: its own label for it, by the
/// label's key in Notes' own strings, in every language Notes ships. Notes'
/// scripting has no trash flag and its database is closed to other apps, so
/// this is how the trash is known on a Mac in any language, without a list
/// of our own (2026-12-02: the English name alone let deleted notes through
/// elsewhere). The English name stays when the strings can't be read.
macro_rules! trash_names_js {
    () => {
        r#"function trashNames() {
  var names = ["Recently Deleted"];
  try {
    ObjC.import("Foundation");
    var shared = $.NSBundle.bundleWithPath("/System/Library/PrivateFrameworks/NotesShared.framework");
    var langs = ObjC.deepUnwrap(shared.localizations) || [];
    for (var l = 0; l < langs.length; l++) {
      var label = ObjC.unwrap(shared.localizedStringForKeyValueTableLocalizations("Recently Deleted", "", $(), $([langs[l]])));
      if (label && names.indexOf(label) === -1) names.push(label);
    }
  } catch (e) {}
  return names;
}
"#
    };
}

/// Asks Notes for the notes changed in the last `argv[0]` days, newest
/// first, at most `argv[1]`, leaving out locked notes, Notes' trash
/// (`trashNames`) and the folders named after that. A locked or thrown
/// away note's body is never asked for. Answers with JSON:
/// `[{name, modified, folder, locked, body}]`, `modified` in milliseconds.
/// Pictures inside a note are dropped before its body is cut.
pub(crate) const SCRIPT: &str = concat!(
    trash_names_js!(),
    r#"function run(argv) {
  var since = Date.now() - Number(argv[0]) * 86400000;
  var most = Number(argv[1]);
  var skip = argv.slice(2).concat(trashNames());
  var app = Application("Notes");
  var found = [];
  var folders = app.folders();
  for (var i = 0; i < folders.length; i++) {
    var folder = folders[i].name();
    if (skip.indexOf(folder) !== -1) continue;
    var ids = folders[i].notes.id();
    var dates = folders[i].notes.modificationDate();
    var locked = folders[i].notes.passwordProtected();
    for (var j = 0; j < ids.length; j++) {
      if (locked[j]) continue;
      var at = dates[j].getTime();
      if (at >= since) found.push({ id: ids[j], at: at, folder: folder });
    }
  }
  found.sort(function (a, b) { return b.at - a.at; });
  var out = [];
  var seen = {};
  for (var k = 0; k < found.length && out.length < most; k++) {
    var n = found[k];
    if (seen[n.id]) continue;
    seen[n.id] = true;
    var note = app.notes.byId(n.id);
    var html = String(note.body()).replace(/src="data:[^"]*"/g, "").slice(0, 200000);
    out.push({ name: note.name(), modified: n.at, folder: n.folder, locked: false, body: html });
  }
  return JSON.stringify(out);
}"#
);

/// One note read.
#[derive(Debug, PartialEq)]
pub(crate) struct Note {
    pub title: String,
    pub text: String,
    pub when: i64,
}

/// Why Notes gave nothing.
#[derive(Debug, PartialEq)]
pub(crate) enum Failed {
    /// macOS has not allowed Smart Jelly to ask Notes.
    Denied,
    Other,
}

/// Runs the script with what it is given, and returns what it printed. A
/// test gives its own.
pub(crate) type Run<'a> = &'a dyn Fn(&str, &[String]) -> Result<String, Failed>;

#[derive(serde::Deserialize)]
struct Raw {
    #[serde(default)]
    name: String,
    modified: Option<f64>,
    #[serde(default)]
    folder: String,
    #[serde(default)]
    locked: bool,
    #[serde(default)]
    body: String,
}

/// What Notes answered, by the rules: changed in the last two weeks, not
/// locked, not Jelly's own, holding no secret, not empty. Newest first, at
/// most `MAX_NOTES`, each cut to `NOTE_CHARS`. The rules are applied here
/// as well as in the script; thrown away notes are left out by the script,
/// which reads Notes' own name for its trash. None: not an answer.
fn notes_in(printed: &str, now: i64) -> Option<Vec<Note>> {
    let raw: Vec<Raw> = serde_json::from_str(printed.trim()).ok()?;
    let since = now - RECENT_DAYS * 24 * 60 * 60_000;
    let mut kept: Vec<Note> = raw
        .into_iter()
        .filter(|n| !n.locked && n.folder != OWN_FOLDER)
        .filter_map(|n| {
            let when = n.modified.map(|m| m as i64).filter(|m| *m >= since)?;
            let plain = crate::google_sync::strip_html(&n.body);
            // A note with a key, a card number or the like in it is not read at all.
            if crate::scrub::secret_on_screen(&plain).is_some() || crate::scrub::secret_on_screen(&n.name).is_some() {
                return None;
            }
            let text: String = crate::scrub::for_model(plain.trim()).chars().take(NOTE_CHARS).collect();
            if text.trim().is_empty() {
                return None;
            }
            let title = crate::scrub::for_model(n.name.trim());
            Some(Note { title: if title.is_empty() { "Untitled note".into() } else { title }, text, when })
        })
        .collect();
    kept.sort_by_key(|n| std::cmp::Reverse(n.when));
    kept.truncate(MAX_NOTES);
    Some(kept)
}

/// The recent notes. Err is the sentence the person reads.
pub(crate) fn recent(run: Run, now: i64) -> Result<Vec<Note>, &'static str> {
    let args = [RECENT_DAYS.to_string(), MAX_NOTES.to_string(), OWN_FOLDER.to_string()];
    let printed = run(SCRIPT, &args).map_err(|why| if why == Failed::Denied { NOT_ALLOWED } else { NOT_READ })?;
    let notes = notes_in(&printed, now).ok_or(NOT_READ)?;
    println!("[notes] {} recent note(s) read", notes.len());
    Ok(notes)
}

/// Hands the script to macOS's own script runner, with a time limit.
/// What it prints is note text: it is returned, never logged.
#[cfg(target_os = "macos")]
fn run_script(script: &str, args: &[String]) -> Result<String, Failed> {
    use std::io::Read;
    use std::process::{Command, Stdio};
    let mut child = Command::new("/usr/bin/osascript")
        .args(["-l", "JavaScript", "-e", script])
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|_| Failed::Other)?;
    // Read as it is written, so a long answer never fills the pipe.
    let (mut out, mut err) = (child.stdout.take().ok_or(Failed::Other)?, child.stderr.take().ok_or(Failed::Other)?);
    let printed = std::thread::spawn(move || {
        let mut s = String::new();
        let _ = out.read_to_string(&mut s);
        s
    });
    let said = std::thread::spawn(move || {
        let mut s = String::new();
        let _ = err.read_to_string(&mut s);
        s
    });
    let start = std::time::Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if start.elapsed() < WAIT => std::thread::sleep(std::time::Duration::from_millis(150)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                println!("[notes] Notes did not answer in time");
                return Err(Failed::Other);
            }
        }
    };
    let (printed, said) = (printed.join().unwrap_or_default(), said.join().unwrap_or_default());
    if status.success() {
        return Ok(printed);
    }
    // -1743 is macOS saying Automation is not allowed, as when writing.
    let denied = said.contains("-1743") || said.to_lowercase().contains("not authorized");
    println!("[notes] Notes did not answer (allowed: {})", !denied);
    Err(if denied { Failed::Denied } else { Failed::Other })
}

/// Notes is a Mac app.
#[cfg(not(target_os = "macos"))]
fn run_script(_script: &str, _args: &[String]) -> Result<String, Failed> {
    Err(Failed::Other)
}

/// The recent notes from Notes itself. Blocks while Notes answers: called
/// from a thread of its own, with no lock held.
pub(crate) fn read(storage: &Storage, now: i64) -> Result<Vec<Note>, &'static str> {
    if !crate::features::enabled(storage, "apple_notes") {
        return Err(NOT_READ);
    }
    recent(&run_script, now)
}

/// "Allow" on the Apple Notes row: asks macOS for the Automation
/// permission Save to Notes uses. A no is only reported, with the
/// sentence for the row; nothing is opened.
#[tauri::command(async)]
pub fn allow_reading_notes(storage: tauri::State<'_, Storage>) -> Result<(), String> {
    let asked = crate::permissions::request_apple_notes();
    let now = crate::permissions::check_apple_notes();
    let allowed = asked || now == "authorized";
    // Kept as the Permissions page keeps it, for when Notes is closed.
    if allowed || now == "denied" {
        storage.set_string_setting("apple_notes_access", if allowed { "authorized" } else { "denied" });
    }
    if allowed { Ok(()) } else { Err(NOT_ALLOWED.into()) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::cell::RefCell;

    const DAY: i64 = 24 * 60 * 60_000;

    fn note(name: &str, body: &str, modified: i64) -> serde_json::Value {
        json!({ "name": name, "modified": modified, "folder": "Notes", "locked": false, "body": body })
    }

    #[test]
    fn notes_are_kept_by_the_rules_newest_first() {
        let now = crate::jobs::now_ms();
        let mut canned = vec![
            note("Trip", "<div><h1>Trip</h1></div><div>Book the <b>Lisbon</b> flights &amp; hotel<br></div><ul><li>Renew my passport</li></ul>", now - 2 * DAY),
            note("Old", "<div>Call the landlord about the lease.</div>", now - 15 * DAY),
            note("Blank", "<div><br></div><div> </div>", now - DAY),
            json!({ "name": "Locked", "modified": now - DAY, "folder": "Notes", "locked": true, "body": "<div>should never be here</div>" }),
            json!({ "name": "Journal", "modified": now - DAY, "folder": OWN_FOLDER, "locked": false, "body": "<div>Today you closed three tasks.</div>" }),
            json!({ "name": "Undated", "folder": "Notes", "locked": false, "body": "<div>No day on this one.</div>" }),
            note("Long", &format!("<div>{}</div>", "Send the March invoice. ".repeat(600)), now - 3 * DAY),
        ];
        for i in 0..25 {
            canned.push(note(&format!("Note {i}"), "<div>Water the balcony plants.</div>", now - 4 * DAY - i * 60_000));
        }
        let got = notes_in(&serde_json::Value::Array(canned).to_string(), now).unwrap();
        assert_eq!(got.len(), MAX_NOTES);
        assert_eq!(got[0], Note { title: "Trip".into(), text: "Trip\n\nBook the Lisbon flights & hotel\n\nRenew my passport".into(), when: now - 2 * DAY });
        assert_eq!((got[1].title.as_str(), got[1].text.chars().count()), ("Long", NOTE_CHARS));
        assert!(got.windows(2).all(|w| w[0].when >= w[1].when), "newest first");
        assert!(got.iter().all(|n| !["Old", "Blank", "Locked", "Journal", "Undated"].contains(&n.title.as_str())));
        assert_eq!(got.last().unwrap().title, "Note 17", "the oldest are the ones left out");
        assert!(notes_in("execution error: Notes got an error", now).is_none());
    }

    #[test]
    fn secrets_never_leave_a_note() {
        let now = crate::jobs::now_ms();
        let canned = json!([
            note("Cards", "<div>Visa 4111 1111 1111 1111 exp 09/29</div><div>Remember to cancel the old card.</div>", now - DAY),
            note("Keys", "<div>AKIAIOSFODNN7EXAMPLE</div><div>Rotate the deploy key on Friday.</div>", now - DAY),
            note("Home", "<div>wifi password: hunter2-plus-more</div><div>Ask the landlord for a second key.</div>", now - DAY),
            note("People", "<div>Email asha@example.com about the keys, or call +1 415 555 0134.</div>", now - DAY),
        ]);
        let got = notes_in(&canned.to_string(), now).unwrap();
        assert_eq!(got.len(), 1, "a note holding a card number, a key or a password is not read at all");
        let people = &got[0];
        assert_eq!(people.title, "People");
        assert!(!people.text.contains("asha@example.com") && !people.text.contains("555 0134"), "{}", people.text);
        assert!(people.text.contains("about the keys"), "the rest of the note is still read");
        assert_eq!(people.text, crate::scrub::for_model(&people.text), "nothing more for the scrubber to take");
    }

    #[test]
    fn the_script_is_asked_once_with_the_window_the_cap_and_the_folders_to_skip() {
        let now = crate::jobs::now_ms();
        let asked = RefCell::new(Vec::new());
        let got = recent(
            &|script, args| {
                asked.borrow_mut().push((script.to_string(), args.to_vec()));
                Ok(json!([note("Plan", "<div>Send Kenji the checklist tomorrow.</div>", now - DAY)]).to_string())
            },
            now,
        )
        .unwrap();
        assert_eq!(got.len(), 1);
        let asked = asked.borrow();
        assert_eq!(asked.len(), 1);
        assert_eq!(asked[0].0, SCRIPT);
        assert_eq!(asked[0].1, vec!["14", "20", "Smart Jelly"]);
        // Notes' trash is known by Notes' own label for it, never by a name we pass.
        assert!(SCRIPT.find("concat(trashNames())").unwrap() < SCRIPT.find("note.body()").unwrap(), "a thrown away note's body is never asked for");
        // The script reads; it has no word that makes, changes or removes.
        for word in ["make", "delete", "move", "duplicate", "body =", "name ="] {
            assert!(!SCRIPT.contains(word), "{word}");
        }
        assert!(SCRIPT.find("if (locked[j]) continue").unwrap() < SCRIPT.find("note.body()").unwrap(), "a locked note's body is never asked for");
        // A refusal and any other failure read differently; an empty answer is not a failure.
        assert_eq!(recent(&|_, _| Err(Failed::Denied), now), Err(NOT_ALLOWED));
        assert_eq!(recent(&|_, _| Err(Failed::Other), now), Err(NOT_READ));
        assert_eq!(recent(&|_, _| Ok("not json".into()), now), Err(NOT_READ));
        assert_eq!(recent(&|_, _| Ok("[]".into()), now), Ok(Vec::new()));
    }

    /// The trash's names come from Notes' own strings, one per language it
    /// ships, so a Mac in another language skips its trash too. Reads only
    /// a system file; Notes itself is not asked.
    #[cfg(target_os = "macos")]
    #[test]
    fn the_trash_is_known_in_every_language_notes_ships() {
        let script = concat!(trash_names_js!(), "function run() { return JSON.stringify(trashNames()); }");
        let out = std::process::Command::new("/usr/bin/osascript").args(["-l", "JavaScript", "-e", script]).output().unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        let names: Vec<String> = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(names[0], "Recently Deleted");
        assert!(names.len() > 10, "{names:?}");
    }
}
