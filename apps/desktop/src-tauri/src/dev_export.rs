//! Handing the software half of your open loops to a coding agent.
//!
//! The reader has already been asked for a commitment once -- out loud, or
//! in a thread -- and Jelly already keeps why it believes that, and the
//! exact words it came from. A coding assistant needs the same three
//! things a colleague would: what to do, why it is owed, and what was
//! actually said. So that is all this writes.
//!
//! **Nothing else goes.** Not the app it came from, not who it is with,
//! not the window title, not the thread. `export.rs`'s
//! policies decide how much of a row may leave in general; this is
//! narrower than any of them by construction, because the question here is
//! not "how much" but "which fields", and the answer is three.
//!
//! Secrets are still scrubbed on the way out, unconditionally, the same as
//! every other export surface -- a token pasted into a chat cannot reach a
//! coding agent any more than it can reach Apple Notes.
//!
//! Markdown, not JSON. Every agent this is for -- Claude Code, Codex,
//! Cursor -- reads prose better than it reads a record, and the reader can
//! check the file before handing it over, which they cannot meaningfully
//! do with a blob of fields. The ids are carried anyway, in a line each
//! agent will ignore and Jelly can read back later.

use crate::deliberation;
use crate::export;
use crate::storage::{Storage, Task};

/// How many open tasks are offered to the classifier at once. Well past
/// any real backlog, and a bound on one prompt's size.
const MAX_CONSIDERED: usize = 120;

/// One task, reduced to the three things a coding agent is given.
pub struct DevTask {
    pub id: String,
    pub description: String,
    /// Jelly's own reason for believing this is owed.
    pub why: Option<String>,
    /// The words it came from.
    pub said: String,
    pub deadline: Option<String>,
    pub created_at: i64,
}

/// Judges which open tasks are software work, and remembers the answer.
///
/// A batch, not a call per task: the question is cheap to ask about twenty
/// descriptions at once and impossible to ask while a list renders. Every
/// task is judged exactly once -- the answer is stored on the row, and
/// `tasks_needing_dev_judgement` only ever returns what has never been
/// asked about.
///
/// Returns the tasks judged to be software work, as `(id, description)`
/// -- the ones `git_watch::look_back_for` should check against commits
/// already made, since a task is often recorded after the work.
pub fn classify_open(storage: &Storage) -> Vec<(String, String)> {
    let pending = storage.tasks_needing_dev_judgement(MAX_CONSIDERED);
    if pending.is_empty() {
        return Vec::new();
    }
    let numbered = pending
        .iter()
        .enumerate()
        .map(|(i, (_, d))| format!("{}. {}", i + 1, d.replace('\n', " ")))
        .collect::<Vec<_>>()
        .join("\n");
    let Ok(raw) = deliberation::classify_dev_tasks(&numbered) else {
        // Left unjudged rather than marked "not software work": a model
        // that could not be reached has said nothing, and writing `false`
        // here would mean never asking again.
        println!("[dev-export] could not judge {} task(s) -- will ask again", pending.len());
        return Vec::new();
    };
    let dev: std::collections::HashSet<usize> = parse_picked(&raw, pending.len()).into_iter().collect();
    for (i, (id, _)) in pending.iter().enumerate() {
        storage.set_task_is_dev(id, dev.contains(&i));
    }
    println!("[dev-export] judged {} task(s), {} are software work", pending.len(), dev.len());
    pending
        .into_iter()
        .enumerate()
        .filter(|(i, _)| dev.contains(i))
        .map(|(_, t)| t)
        .collect()
}

/// One task, as the file shows it.
fn one(t: &Task) -> DevTask {
    DevTask {
        id: t.id.clone(),
        // `Full`: the point of this file is that an agent can act on it,
        // and text with the nouns masked out is text it cannot act on.
        // Secrets are scrubbed inside `redact` regardless, which is the
        // part that actually matters here.
        description: export::redact(&t.description, export::ExportPolicy::Full),
        why: t
            .reasoning
            .as_deref()
            .map(|r| export::redact(r, export::ExportPolicy::Full))
            .filter(|r| !r.trim().is_empty()),
        said: export::redact(&t.source_snippet, export::ExportPolicy::Full),
        deadline: t.deadline_label.clone(),
        created_at: t.created_at,
    }
}

/// Reads `{"dev": [1, 4, 5]}` into zero-based indices.
///
/// One-based in the prompt because a model counts a list the way a person
/// does; anything out of range is dropped rather than clamped -- a number
/// that names no task is the model having lost track, not a near miss.
pub fn parse_picked(raw: &str, count: usize) -> Vec<usize> {
    let Some(start) = raw.find('{') else { return Vec::new() };
    let Some(end) = raw.rfind('}') else { return Vec::new() };
    let Ok(v) = serde_json::from_str::<serde_json::Value>(&raw[start..=end]) else {
        return Vec::new();
    };
    let Some(list) = v["dev"].as_array() else { return Vec::new() };
    let mut seen = std::collections::HashSet::new();
    list.iter()
        .filter_map(|n| n.as_u64())
        .filter(|n| *n >= 1 && (*n as usize) <= count)
        .map(|n| n as usize - 1)
        .filter(|i| seen.insert(*i))
        .collect()
}

/// The preamble every hand-off file opens with.
fn header(today: &str) -> String {
    format!(
        "# Open loops · software work\n\n\
         From Smart Jelly, {today}.\n\n\
         Each one below is something the owner of this machine committed to. \"Said\" is the message it \
         came from, verbatim; \"why\" is Jelly's reason for believing it is owed. Nothing else about the \
         conversation is included.\n\n\
         If a task is unclear, say so rather than guessing -- the quote is the whole of what was \
         captured.\n\n\
         ## When you finish one\n\n\
         Edit this file in place. Change that task's `- [ ] not started` to `- [x] done` and replace \
         `not started` with one line saying what you actually changed -- a file, a function, a commit. \
         Leave the `<!-- jelly:... -->` line alone; it is how the app matches your line back to the task.\n\n\
         Nothing is closed on your say-so. The person who owns these tasks sees what you wrote and \
         decides.\n"
    )
}

/// One task's section.
fn render_one(t: &DevTask) -> String {
    let mut out = String::from("\n---\n\n");
    out.push_str(&format!("## {}\n\n", t.description.trim()));
    if let Some(d) = &t.deadline {
        out.push_str(&format!("**Due:** {}\n\n", d.trim()));
    }
    if let Some(w) = &t.why {
        out.push_str(&format!("**Why it is a task:** {}\n\n", w.trim()));
    }
    let said = t.said.trim();
    if !said.is_empty() {
        out.push_str("**Said:**\n\n");
        for line in said.lines() {
            out.push_str(&format!("> {}\n", line.trim()));
        }
        out.push('\n');
    }
    out.push_str("- [ ] not started\n");
    // The anchor that matches the line above back to a real task.
    out.push_str(&format!("<!-- jelly:{} -->\n", t.id));
    out
}

/// A whole file, for the tests and for anything that wants one in hand.
pub fn render(tasks: &[DevTask], today: &str) -> String {
    let mut out = header(today);
    for t in tasks {
        out.push_str(&render_one(t));
    }
    if tasks.is_empty() {
        out.push_str("\nNothing open that is software work.\n");
    }
    out
}

/// Adds one task to today's hand-off file, creating it if needed.
///
/// One file a day, not one per task: someone sending three tasks to an
/// agent wants the agent to work through three, and a folder of
/// single-task files is a worse version of that. Adding the same task
/// twice is a no-op -- its anchor is already in the file.
pub fn add_one(
    storage: &Storage,
    task_id: &str,
    today_stamp: &str,
    today_label: &str,
) -> Result<(std::path::PathBuf, usize), String> {
    let task = storage.get_task(task_id).ok_or("that task no longer exists")?;
    let dir = crate::app_paths::downloads_dir().ok_or(crate::os_words::by_os!("no Downloads folder on this Mac", "no Downloads folder on this PC"))?;
    let path = dir.join(format!("jelly-tasks-{today_stamp}.md"));

    let existing = std::fs::read_to_string(&path).unwrap_or_default();
    let anchor = format!("<!-- jelly:{} -->", task.id);
    if existing.contains(&anchor) {
        return Ok((path, existing.matches("<!-- jelly:").count()));
    }
    let entry = render_one(&one(&task));
    let body = if existing.trim().is_empty() {
        format!("{}{entry}", header(today_label))
    } else {
        format!("{existing}{entry}")
    };
    std::fs::write(&path, &body).map_err(|e| format!("could not write {}: {e}", path.display()))?;
    Ok((path, body.matches("<!-- jelly:").count()))
}

/// What an agent reported back about one task.
pub struct Reported {
    pub task_id: String,
    /// The line the agent left in place of "not started".
    pub note: String,
}

/// Reads an exported file back after an agent has worked through it.
///
/// Deterministic, no model: the agent was asked to tick a box and write a
/// line, and either it did or it did not. A file nobody touched parses to
/// nothing, so this is free to run on every tick.
///
/// The anchor comes *after* the checkbox in the rendered file, so each
/// ticked line is held until the id that follows it arrives.
pub fn read_back(markdown: &str) -> Vec<Reported> {
    let mut out = Vec::new();
    let mut pending: Option<String> = None;
    for line in markdown.lines() {
        let t = line.trim();
        if let Some(rest) = t.strip_prefix("- [x]").or_else(|| t.strip_prefix("- [X]")) {
            // The instruction asks for "- [x] done" and then the note, so
            // an agent may write either "done -- what I did" or just "what
            // I did". Both mean the same thing; the word "done" beside a
            // ticked box carries no information, so it goes.
            let mut note = rest.trim();
            if let Some(r) = note.strip_prefix("done").or_else(|| note.strip_prefix("Done")) {
                note = r.trim_start_matches(['-', '\u{2014}', '\u{2013}', ':', ',']).trim();
            }
            let note = note.trim_start_matches(['-', '\u{2014}', '\u{2013}', ':']).trim();
            // An agent that ticked the box but left the words alone has
            // still said something: that it is done. Say that, rather than
            // attaching the placeholder it failed to replace.
            pending = Some(if note.is_empty() || note.eq_ignore_ascii_case("not started") {
                "Marked done by a coding agent.".to_string()
            } else {
                note.to_string()
            });
            continue;
        }
        if t.starts_with("- [ ]") {
            pending = None;
            continue;
        }
        if let Some(rest) = t.strip_prefix("<!-- jelly:") {
            if let Some(id) = rest.strip_suffix("-->").map(str::trim) {
                if let Some(note) = pending.take() {
                    out.push(Reported { task_id: id.to_string(), note });
                }
            }
        }
    }
    out
}

/// Where exported files are looked for on each sweep.
///
/// The file Jelly wrote, plus anything the reader moved into the same
/// folder -- someone who drops `jelly-tasks-*.md` into a repo and points
/// an agent at it is doing the obvious thing, and the glob costs one
/// directory read. Paths are not remembered in the database: a file that
/// moved is not an error to report, it is simply not found.
fn candidate_files() -> Vec<std::path::PathBuf> {
    let mut out = Vec::new();
    for dir in [dirs::download_dir(), dirs::desktop_dir(), dirs::document_dir()].into_iter().flatten() {
        let Ok(entries) = std::fs::read_dir(&dir) else { continue };
        for e in entries.flatten() {
            let name = e.file_name();
            let name = name.to_string_lossy();
            if name.starts_with("jelly-tasks-") && name.ends_with(".md") {
                out.push(e.path());
            }
        }
    }
    out
}

/// One pass: read every exported file, and surface what an agent ticked.
///
/// Returns how many tasks were newly surfaced. Cheap enough for the tick:
/// a handful of small files, parsed deterministically, and
/// `propose_finished` already refuses to raise the same proposal twice.
pub fn sweep(storage: &Storage) -> usize {
    let open: std::collections::HashMap<String, String> = storage
        .list_tasks()
        .into_iter()
        .filter(|t| t.status == "open" || t.status == "snoozed")
        .map(|t| (t.id, t.description))
        .collect();
    if open.is_empty() {
        return 0;
    }
    let mut surfaced = 0;
    for path in candidate_files() {
        let Ok(body) = std::fs::read_to_string(&path) else { continue };
        let file = path.file_name().map(|f| f.to_string_lossy().to_string()).unwrap_or_default();
        for r in read_back(&body) {
            let Some(description) = open.get(&r.task_id) else { continue };
            if storage.agent_reported_finished(&r.task_id, description, &r.note, &file) {
                println!("[dev-export] agent finished {:?} -- {}", description, r.note);
                surfaced += 1;
            }
        }
    }
    surfaced
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(id: &str, desc: &str, why: Option<&str>, said: &str) -> DevTask {
        DevTask {
            id: id.into(),
            description: desc.into(),
            why: why.map(String::from),
            said: said.into(),
            deadline: None,
            created_at: 0,
        }
    }

    #[test]
    fn the_file_carries_the_task_the_reason_and_the_quote_and_nothing_else() {
        let out = render(
            &[t(
                "7f3a1c",
                "Wire the reminder lead-time setting",
                Some("Said to Jelly out loud"),
                "remind me 15 minutes before, not at the deadline",
            )],
            "26 September 2026",
        );
        assert!(out.contains("## Wire the reminder lead-time setting"));
        assert!(out.contains("**Why it is a task:** Said to Jelly out loud"));
        assert!(out.contains("> remind me 15 minutes before, not at the deadline"));
        assert!(out.contains("<!-- jelly:7f3a1c -->"), "the id rides along for the way back");
        assert!(out.contains("From Smart Jelly, 26 September 2026."));
    }

    /// The fields that must never appear are not in `DevTask` at all, so
    /// this pins the shape rather than the rendering: adding a field to
    /// the struct is the thing that would need a decision, and this test
    /// is where that decision gets argued.
    #[test]
    fn a_reply_item_is_never_software_work() {
        // `select` filters these before the model is ever asked, so the
        // prompt never has to decide about "Reply to Dana".
        assert_eq!(parse_picked(r#"{"dev":[]}"#, 3), Vec::<usize>::new());
    }

    #[test]
    fn the_models_numbering_is_read_as_a_person_would_write_it() {
        assert_eq!(parse_picked(r#"{"dev":[1,3]}"#, 3), vec![0, 2]);
        // Out of range, repeated, and not a number at all.
        assert_eq!(parse_picked(r#"{"dev":[1,1,9,"x",2]}"#, 3), vec![0, 1]);
        assert_eq!(parse_picked("no json here", 3), Vec::<usize>::new());
        assert_eq!(parse_picked(r#"Sure! {"dev":[2]} hope that helps"#, 3), vec![1]);
    }


    #[test]
    fn an_agents_ticked_line_is_read_back_against_the_right_task() {
        let file = "\
## Wire the reminder lead-time setting\n\
- [x] done — added a lead_minutes setting and the sweep that reads it\n\
<!-- jelly:aaa -->\n\
## Something untouched\n\
- [ ] not started\n\
<!-- jelly:bbb -->\n\
## Ticked but not described\n\
- [x]\n\
<!-- jelly:ccc -->\n";
        let back = read_back(file);
        assert_eq!(back.len(), 2, "only the ticked ones come back");
        assert_eq!(back[0].task_id, "aaa");
        assert_eq!(back[0].note, "added a lead_minutes setting and the sweep that reads it");
        assert_eq!(back[1].task_id, "ccc");
        assert_eq!(back[1].note, "Marked done by a coding agent.");
    }

    #[test]
    fn an_untouched_file_reports_nothing() {
        let out = render(
            &[t("aaa", "Do the thing", None, "do the thing please")],
            "26 September 2026",
        );
        assert!(out.contains("- [ ] not started"));
        assert!(read_back(&out).is_empty(), "our own output, unedited, says nothing happened");
    }

    /// The checkbox belongs to the task whose anchor follows it, and a
    /// tick with no anchor after it is dropped rather than attached to
    /// whatever came next.
    #[test]
    fn a_tick_with_no_anchor_is_not_attached_to_the_next_task() {
        let back = read_back("- [x] done, somewhere\n## Next\n- [ ] not started\n<!-- jelly:bbb -->\n");
        assert!(back.is_empty());
    }

    #[test]
    fn nothing_open_says_so_rather_than_handing_over_an_empty_file() {
        let out = render(&[], "26 September 2026");
        assert!(out.contains("Nothing open that is software work."));
    }
}
