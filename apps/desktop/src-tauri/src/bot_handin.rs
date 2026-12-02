//! Work other AI apps hand back: they use Smart Jelly for context, and
//! their results come back here. A connected app may say it is working on one of the person's open
//! loops, and hand in what it made. That shows in the inbox as working, then
//! as waiting for their OK, and the result lands in the loop's chat. Nothing
//! is sent, posted or closed: the person reviews it in Smart Jelly.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use crate::storage::{Storage, Task};

/// task_id -> the app that said it started.
const STARTS: &str = "bot_starts";
/// task_id -> the app that handed in, with its one line summary.
const HANDINS: &str = "bot_handins";

/// A start with no hand in stops counting after six hours,
/// so an app that went away does not hold a loop as "working" for ever.
pub const START_LASTS_MS: i64 = 6 * 60 * 60 * 1000;
pub const SUMMARY_MAX: usize = 200;
pub const RESULT_MAX: usize = 20_000;

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct Mark {
    /// The app's name as people know it ("Cursor").
    pub from: String,
    pub at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
}

fn read(storage: &Storage, key: &str) -> HashMap<String, Mark> {
    serde_json::from_str(&storage.get_string_setting(key, "{}")).unwrap_or_default()
}

fn is_open(t: &Task) -> bool {
    t.status == "open" || t.status == "snoozed"
}

/// Kept only for loops still open, and starts only while fresh.
fn save(storage: &Storage, key: &str, mut all: HashMap<String, Mark>, now: i64) {
    all.retain(|id, m| storage.get_task(id).is_some_and(|t| is_open(&t)) && (key != STARTS || now - m.at <= START_LASTS_MS));
    storage.set_string_setting(key, &serde_json::to_string(&all).unwrap_or_default());
}

/// The person discarded what the app handed in (`dream::dismiss`): its
/// marks on this loop go, so the loop no longer waits for their approval.
/// A later hand-in is a new one.
pub fn forget(storage: &Storage, task_id: &str, now: i64) {
    for key in [STARTS, HANDINS] {
        let mut all = read(storage, key);
        if all.remove(task_id).is_some() {
            save(storage, key, all, now);
        }
    }
}

/// The app stopped with nothing handed in (`local_runner.rs`): its start
/// goes, so the loop no longer shows it at work. Another app's start and
/// any hand-in stay.
pub fn end_start(storage: &Storage, task_id: &str, from: &str, now: i64) {
    let mut all = read(storage, STARTS);
    if all.get(task_id).is_some_and(|m| m.from == from) {
        all.remove(task_id);
        save(storage, STARTS, all, now);
    }
}

/// Whether this app handed in on the loop at or after `since`.
pub fn handed_in_since(storage: &Storage, task_id: &str, from: &str, since: i64) -> bool {
    read(storage, HANDINS).get(task_id).is_some_and(|m| m.from == from && m.at >= since)
}

fn open_task(storage: &Storage, task_id: &str) -> Result<Task, String> {
    let task = storage
        .get_task(task_id.trim())
        .ok_or("There is no task with that id in Smart Jelly. Use list_tasks to find the id.")?;
    if !is_open(&task) {
        return Err("That task is already closed in Smart Jelly, so there is nothing to work on.".into());
    }
    Ok(task)
}

/// One line, spaces tidied.
fn one_line(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The app says it is working on this loop.
pub fn start(storage: &Storage, client: &str, task_id: &str, now: i64) -> Result<(Task, String), String> {
    let task = open_task(storage, task_id)?;
    let from = crate::mcp_clients::display_name(client);
    let mut all = read(storage, STARTS);
    all.insert(task.id.clone(), Mark { from: from.clone(), at: now, summary: None });
    save(storage, STARTS, all, now);
    // On the Dream page as the app's pick-up.
    crate::dream_work::app_started(storage, &task, &from, now);
    Ok((task, from))
}

/// What a hand in left: the loop, the app's name, its summary and the chat
/// the result was written to.
pub struct HandedIn {
    pub task: Task,
    pub from: String,
    pub summary: String,
    pub chat_id: String,
}

/// The app hands in what it made. A second hand in replaces the summary and
/// adds a new turn to the chat.
pub fn hand_in(storage: &Storage, client: &str, task_id: &str, summary: &str, result: &str, now: i64) -> Result<HandedIn, String> {
    let summary = one_line(summary);
    let result = result.trim();
    if summary.is_empty() {
        return Err("Add a one line summary of what you did.".into());
    }
    if summary.chars().count() > SUMMARY_MAX {
        return Err(format!("The summary is longer than {SUMMARY_MAX} characters. Shorten it to one line."));
    }
    if result.is_empty() {
        return Err("Add the result itself, in markdown.".into());
    }
    if result.chars().count() > RESULT_MAX {
        return Err(format!("The result is longer than {RESULT_MAX} characters. Shorten it and hand it in again."));
    }
    let task = open_task(storage, task_id)?;
    let from = crate::mcp_clients::display_name(client);
    let chat_id = crate::loop_owner::chat_for(storage, &task.id, true)?.ok_or("Smart Jelly could not keep the result. Try again.")?;
    storage.insert_session_turn(&chat_id, "jelly", &format!("{from} finished this. Nothing has been sent.\n\n{result}"));
    storage.close_session(&chat_id, now);
    let mut all = read(storage, HANDINS);
    all.insert(task.id.clone(), Mark { from: from.clone(), at: now, summary: Some(summary.clone()) });
    save(storage, HANDINS, all, now);
    // The hand in ends the start.
    let mut starts = read(storage, STARTS);
    if starts.remove(&task.id).is_some() {
        save(storage, STARTS, starts, now);
    }
    crate::dream_work::app_handed_in(storage, &task, &from, &summary, &chat_id, now);
    Ok(HandedIn { task, from, summary, chat_id })
}

/// Every start and hand in on record, for the loop list.
pub struct Marks {
    starts: HashMap<String, Mark>,
    handins: HashMap<String, Mark>,
}

/// Every start and hand in on record, by task id, for the Dream page's
/// one-time fill (`dream_work::backfill_once`).
pub fn records(storage: &Storage) -> (HashMap<String, Mark>, HashMap<String, Mark>) {
    (read(storage, STARTS), read(storage, HANDINS))
}

pub fn marks(storage: &Storage) -> Marks {
    Marks { starts: read(storage, STARTS), handins: read(storage, HANDINS) }
}

impl Marks {
    /// What an app's record says of this loop: ("handed_in" | "working", its
    /// name, its one line summary). The newer of the two counts; neither
    /// counts from before the loop was last closed, and a start only while
    /// fresh.
    pub fn fact(&self, task: &Task, now: i64) -> Option<(&'static str, String, Option<String>)> {
        let after_close = |m: &&Mark| task.completed_at.map_or(true, |c| m.at > c);
        let handed = self.handins.get(&task.id).filter(after_close);
        let started = self.starts.get(&task.id).filter(after_close).filter(|m| now - m.at <= START_LASTS_MS);
        match (handed, started) {
            (Some(h), Some(s)) if s.at > h.at => Some(("working", s.from.clone(), None)),
            (Some(h), _) => Some(("handed_in", h.from.clone(), h.summary.clone())),
            (None, Some(s)) => Some(("working", s.from.clone(), None)),
            (None, None) => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn task(storage: &Storage) -> Task {
        storage.insert_task("Write the launch post", None, None, "Slack", None, "", None, None, "high", None)
    }

    /// Live 2026-11-28: a connected app's hand-in was discarded on the
    /// phone, which said "Discarded." and left it waiting for approval.
    #[test]
    fn a_discarded_hand_in_no_longer_waits_and_a_new_one_does() {
        let s = Storage::in_memory_for_tests();
        let t = task(&s);
        let now = crate::jobs::now_ms();
        hand_in(&s, "notes-helper", &t.id, "Wrote the instructions", "Step 1.", now).unwrap();
        assert_eq!(crate::loop_owner::state_now(&s, &t.id), Some("needs_ok"));
        crate::dream::dismiss(&s, &t.id, now + 10);
        assert_eq!(crate::loop_owner::state_now(&s, &t.id), Some("open"), "discarded: an open to-do again");
        hand_in(&s, "notes-helper", &t.id, "Wrote them again", "Step 1.", now + 20).unwrap();
        assert_eq!(crate::loop_owner::state_now(&s, &t.id), Some("needs_ok"), "new work waits again");
    }

    #[test]
    fn a_start_then_a_hand_in_is_recorded_and_written_to_the_loops_chat() {
        let s = Storage::in_memory_for_tests();
        let t = task(&s);
        let now = crate::jobs::now_ms();
        let (_, from) = start(&s, "notes-helper", &t.id, now).unwrap();
        assert_eq!(from, "Notes Helper");
        let t = s.get_task(&t.id).unwrap();
        assert_eq!(marks(&s).fact(&t, now + 1), Some(("working", "Notes Helper".into(), None)));
        let h = hand_in(&s, "notes-helper", &t.id, "Drafted  the\npost", "# Post\n\nHello.", now + 10).unwrap();
        assert_eq!(h.summary, "Drafted the post");
        assert_eq!(marks(&s).fact(&t, now + 11), Some(("handed_in", "Notes Helper".into(), Some("Drafted the post".into()))));
        let turns = s.get_session_turns(&h.chat_id);
        assert_eq!(turns.len(), 1);
        assert_eq!(turns[0].speaker, "jelly");
        assert_eq!(turns[0].text, "Notes Helper finished this. Nothing has been sent.\n\n# Post\n\nHello.");
        // A second hand in adds a turn to the same chat.
        let again = hand_in(&s, "notes-helper", &t.id, "Shorter", "Short.", now + 20).unwrap();
        assert_eq!(again.chat_id, h.chat_id);
        assert_eq!(s.get_session_turns(&h.chat_id).len(), 2);
        assert_eq!(read(&s, HANDINS)[&t.id].summary.as_deref(), Some("Shorter"));
    }

    #[test]
    fn a_start_with_no_hand_in_expires_after_six_hours() {
        let s = Storage::in_memory_for_tests();
        let t = task(&s);
        let now = crate::jobs::now_ms();
        start(&s, "claude-ai", &t.id, now).unwrap();
        assert_eq!(marks(&s).fact(&t, now + START_LASTS_MS), Some(("working", "Claude".into(), None)));
        assert_eq!(marks(&s).fact(&t, now + START_LASTS_MS + 1), None);
    }

    #[test]
    fn closed_unknown_and_oversize_are_refused() {
        let s = Storage::in_memory_for_tests();
        let t = task(&s);
        let now = crate::jobs::now_ms();
        assert!(start(&s, "x", "nope", now).err().unwrap().contains("no task"));
        assert!(hand_in(&s, "x", &t.id, &"a".repeat(SUMMARY_MAX + 1), "r", now).err().unwrap().contains("summary"));
        assert!(hand_in(&s, "x", &t.id, "ok", &"a".repeat(RESULT_MAX + 1), now).err().unwrap().contains("result"));
        assert!(hand_in(&s, "x", &t.id, "ok", "  ", now).is_err());
        s.update_task_status(&t.id, "done");
        assert!(start(&s, "x", &t.id, now).err().unwrap().contains("closed"));
        assert!(hand_in(&s, "x", &t.id, "ok", "r", now).err().unwrap().contains("closed"));
    }

    #[test]
    fn records_are_dropped_once_the_loop_closes() {
        let s = Storage::in_memory_for_tests();
        let a = task(&s);
        let b = task(&s);
        let now = crate::jobs::now_ms();
        hand_in(&s, "chatgpt", &a.id, "Done", "Result", now).unwrap();
        s.update_task_status(&a.id, "done");
        // The next write prunes it; the read already ignores it.
        let a = s.get_task(&a.id).unwrap();
        assert_eq!(marks(&s).fact(&a, now + 1), None);
        hand_in(&s, "chatgpt", &b.id, "Done", "Result", now + 2).unwrap();
        assert!(!read(&s, HANDINS).contains_key(&a.id));
        assert!(read(&s, HANDINS).contains_key(&b.id));
    }
}
