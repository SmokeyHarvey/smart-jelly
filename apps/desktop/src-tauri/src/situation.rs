//! The situation pass: what is going on with one person, understood from
//! the whole story rather than matched rule by rule.
//!
//! A booked demo with someone and a short call with them a minute before
//! it are one event to anyone reading both; no rule saw it, because the
//! booking's email had no link. So after a call,
//! when a booked time passes, and when new messages or mail arrive, the
//! model reads everything with that person (`Storage::situation_story`)
//! and says:
//!
//! - what is done, quoting what shows it -- closed when it is sure, asked
//!   about when it is not;
//! - what is newly owed, either way;
//! - what the reader will likely want next (handed to next_step, which
//!   decides whether and how to offer it);
//! - where things stand, in two lines.
//!
//! Nothing it says is taken on trust: every claim must quote the story
//! word for word and point at an item that exists, or it is dropped.
//!
//! Never in the reader's way: it runs in the background job queue at the
//! lowest priority, reads the database in one short go, holds no lock
//! while the model thinks, and reads a person again only when the story
//! changed.

use std::time::Instant;

use tauri::{AppHandle, Emitter, Manager};

use crate::storage::{SituationNext, Storage, Story};

pub const KIND: &str = "situation";

/// Messages arriving in a burst are read once, after it settles.
const MESSAGE_SETTLE_MS: i64 = 2 * 60_000;
/// A person is not read again for new messages sooner than this; a call
/// or a booking's time passing always reads at once.
const MESSAGE_GAP_MS: i64 = 20 * 60_000;

const SYSTEM: &str = crate::named_prompt!("situation.system", "You are Jelly, a personal assistant who has read everything between the reader and ONE person: bookings, calls, chats, mail, and the loops (things owed) Jelly is tracking. Understand what is actually going on between them, the way a sharp human assistant who saw all of it would, and say what should change.\n\nEvery item is numbered: L = an open loop, D = a recently closed loop, B = a booked call, C = a call that took place, M = a message in their one-to-one chat, G = a line in a group chat they are in or are named in (shown with the lines around it, from anyone, so read each answer with what it answers), E = a mail, R = how the reader answered Jelly about them before (respect it: what they turned down or said is not settled is not proposed again). NOW is the present moment.\n\nDecide:\n1. done: open loops (L, or B for a booked call) that the story shows are settled: the call took place (a C at or near the booked time with them, whatever the booking was called and whether or not it had a link), the thing was sent, the question was answered, the plan was dropped. sure=true only when the story plainly shows it; sure=false when it is likely but not certain. Never mark done because time passed.\n2. new: what either side now owes that is NOT already an open loop: something the reader agreed, offered or promised to do (\"I'll enable it\", \"will send it tonight\"), or something the person said they would do for the reader (whose='theirs'). A promise the reader made belongs here, never in next. Only real commitments in the story, in the reader's words where possible; not chit-chat, not things already done (D), and nothing the reader dismissed before (a D marked dismissed). How text is written: the reader reads it later with no chat in front of them. An agreement (\"sure, will do\", \"done by Friday\") promises whatever it answered: the line it replies to, or the question or ask just before it, often the reader's own. Name that thing (\"Sam to tag you on the post\" after \"can you tag me on the post?\"). For whose='theirs' start with the person's name and say what they will do (\"Lena to send the deck\"); never write it as an instruction, and never name the reader in it. When the message only says \"this\", \"it\" or \"that\", read back in the story for the thing it means and name it; when the story does not say, write \"what they said they would share\" (or send, check, and so on) and never make up a word for it such as \"the item\". why: one short sentence saying what was asked or offered and by whom, for the reader.\n2b. fix: open loops (L) whose words are wrong or unclear where the story shows better: they do not say what is owed (\"do what he said\", \"what they said they would share\"), say \"someone\" where the story shows who, name the reader instead of saying you, or carry a word a transcript misheard (a product or person the notes spell differently). Give the loop's new text, written the same way, and why; quote the line that shows it. Leave out loops that already read right.\n2c. same: an open loop that is the same promise as another open loop (L), with the one to keep in as. Only when it is plainly the same thing.\n3. next: up to 2 things the reader will most likely want to do next with this person, even unasked, that nobody has promised yet and that are not already a loop (L) or a new item: a follow-up after a call, preparing for the next one, checking in on something left hanging, sending what was discussed. kind is one of: email, chat_message, doc, sheet, slides, calendar, reminder, call_prep, research. Only when the story gives a reason; none is a fine answer.\n4. summary: where things stand with this person, two short sentences, concrete (names, dates, what is pending), for the reader.\n\nEvery done, new, fix and next item MUST carry a quote copied word for word from the story (a short phrase is enough) and the id of the item it comes from. Anything you cannot quote, leave out.\n\nRespond with one JSON object and nothing else:\n{\"summary\": \"...\", \"done\": [{\"loop\": \"L1\", \"sure\": true, \"why\": \"...\", \"quote\": \"...\", \"from\": \"C1\"}], \"new\": [{\"text\": \"...\", \"whose\": \"mine|theirs\", \"due\": \"when, as of NOW, written exactly as: today, tomorrow, in N days, a weekday (friday) or a date (23 oct), then HH:MM in 24 hours if a time was said; or null\", \"why\": \"...\", \"quote\": \"...\", \"from\": \"M4\"}], \"fix\": [{\"loop\": \"L2\", \"text\": \"...\", \"why\": \"...\", \"quote\": \"...\", \"from\": \"G3\"}], \"same\": [{\"loop\": \"L3\", \"as\": \"L1\"}], \"next\": [{\"kind\": \"email\", \"text\": \"...\", \"why\": \"...\", \"quote\": \"...\", \"from\": \"C1\"}]}");

/// Something newly owed, with the words it stands on and where they were said.
#[derive(Debug, Default, serde::Serialize)]
pub struct NewLoop {
    pub text: String,
    pub whose: String,
    pub due: Option<String>,
    pub why: String,
    pub quote: String,
    pub source: Option<(String, String)>,
}

/// One of Jelly's own loops, said again so it names what is owed.
#[derive(Debug, Default, serde::Serialize)]
pub struct Reword {
    pub task_id: String,
    pub text: String,
    pub why: String,
    pub quote: String,
    pub source: Option<(String, String)>,
}

/// What the model decided, checked against the story.
#[derive(Debug, Default, serde::Serialize)]
pub struct Decision {
    pub summary: String,
    /// (task id, sure, why, evidence line)
    pub done: Vec<(String, bool, String, String)>,
    pub new: Vec<NewLoop>,
    pub fix: Vec<Reword>,
    /// (duplicate task id, task id it is the same as)
    pub same: Vec<(String, String)>,
    pub next: Vec<SituationNext>,
    /// Claims dropped because their quote or item was not in the story.
    pub dropped: usize,
}

/// Lowercase, one space between words, no quote marks: how a quote is
/// compared with the story.
fn plain(s: &str) -> String {
    s.to_lowercase()
        .chars()
        .map(|c| if matches!(c, '\u{201c}' | '\u{201d}' | '"' | '\u{2018}' | '\u{2019}' | '\'') { ' ' } else { c })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// The item a quote is copied from, when it really is.
fn quoted_in<'a>(story: &'a Story, from: &str, quote: &str) -> Option<&'a crate::storage::StoryItem> {
    let q = plain(quote);
    if q.chars().count() < 3 {
        return None;
    }
    let item = story.item(from)?;
    plain(&item.text).contains(&q).then_some(item)
}

/// A quote as a person reads it: where it was said, never the item's id.
fn evidence(item: &crate::storage::StoryItem, quote: &str) -> String {
    match &item.source {
        Some((app, place)) => format!("{app}, {place}: \u{201c}{}\u{201d}", quote.trim()),
        None => format!("\u{201c}{}\u{201d}", quote.trim()),
    }
}

const NEXT_KINDS: &[&str] = &["email", "chat_message", "doc", "sheet", "slides", "calendar", "reminder", "call_prep", "research"];

/// Reads the model's answer, keeping only what the story supports.
pub fn check(story: &Story, raw: &str, now: i64) -> Decision {
    let mut d = Decision::default();
    let Ok(v) = serde_json::from_str::<serde_json::Value>(raw.trim()) else { return d };
    let s = |v: &serde_json::Value, k: &str| v.get(k).and_then(|x| x.as_str()).map(str::trim).unwrap_or("").to_string();
    d.summary = s(&v, "summary");
    for item in v.get("done").and_then(|x| x.as_array()).into_iter().flatten() {
        let loop_id = s(item, "loop");
        let looped = story.item(&loop_id).filter(|i| i.id.starts_with('L') || i.id.starts_with('B'));
        let task = looped.and_then(|i| i.task_id.clone());
        // Nothing settles a loop before the loop existed (ten minutes'
        // grace for capture lag). The model judges meaning; this only
        // keeps cause before effect.
        let from_item = story.item(&s(item, "from"));
        let in_order = match (looped.and_then(|i| i.at), from_item.and_then(|i| i.at)) {
            (Some(opened), Some(seen)) if looped.is_some_and(|i| i.id.starts_with('L')) => seen >= opened - 10 * 60_000,
            _ => true,
        };
        let task = task.filter(|_| in_order);
        match (task, quoted_in(story, &s(item, "from"), &s(item, "quote"))) {
            (Some(task), Some(from)) => d.done.push((task, item.get("sure").and_then(|x| x.as_bool()).unwrap_or(false), s(item, "why"), evidence(from, &s(item, "quote")))),
            _ => d.dropped += 1,
        }
    }
    for item in v.get("new").and_then(|x| x.as_array()).into_iter().flatten() {
        let text = s(item, "text");
        match quoted_in(story, &s(item, "from"), &s(item, "quote")) {
            Some(from) if !text.is_empty() => d.new.push(NewLoop {
                text: crate::openai::plain_dashes(&text),
                whose: if s(item, "whose") == "theirs" { "theirs" } else { "mine" }.to_string(),
                due: Some(s(item, "due")).filter(|x| !x.is_empty() && x != "null"),
                why: crate::openai::plain_dashes(&s(item, "why")),
                quote: s(item, "quote"),
                source: from.source.clone(),
            }),
            _ => d.dropped += 1,
        }
    }
    for item in v.get("fix").and_then(|x| x.as_array()).into_iter().flatten() {
        let text = s(item, "text");
        let task = story.item(&s(item, "loop")).filter(|i| i.id.starts_with('L')).and_then(|i| i.task_id.clone());
        match (task, quoted_in(story, &s(item, "from"), &s(item, "quote"))) {
            (Some(task_id), Some(from)) if !text.is_empty() => d.fix.push(Reword {
                task_id,
                text: crate::openai::plain_dashes(&text),
                why: crate::openai::plain_dashes(&s(item, "why")),
                quote: s(item, "quote"),
                source: from.source.clone(),
            }),
            _ => d.dropped += 1,
        }
    }
    for item in v.get("same").and_then(|x| x.as_array()).into_iter().flatten() {
        let open_loop = |k: &str| story.item(&s(item, k)).filter(|i| i.id.starts_with('L')).and_then(|i| i.task_id.clone());
        match (open_loop("loop"), open_loop("as")) {
            (Some(dup), Some(keep)) if dup != keep => d.same.push((dup, keep)),
            _ => d.dropped += 1,
        }
    }
    for (n, item) in v.get("next").and_then(|x| x.as_array()).into_iter().flatten().take(2).enumerate() {
        let kind = s(item, "kind");
        let from = s(item, "from");
        let quote = s(item, "quote");
        if !NEXT_KINDS.contains(&kind.as_str()) || s(item, "text").is_empty() || quoted_in(story, &from, &quote).is_none() {
            d.dropped += 1;
            continue;
        }
        d.next.push(SituationNext {
            id: format!("sit-{}-{now}-{n}", story.person_id),
            person: story.name.clone(),
            kind,
            text: s(item, "text"),
            why: s(item, "why"),
            quote,
            quote_source: story.item(&from).map(|i| i.text.chars().take(160).collect()).unwrap_or_default(),
            created_at: now,
        });
    }
    d
}

fn story_hash(story: &Story) -> String {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    story.render().hash(&mut h);
    format!("{:016x}", h.finish())
}

/// The prompt: the moment, who the reader is, the person, and the story.
fn prompt(storage: &Storage, story: &Story) -> String {
    let reader = crate::notch::user_first_name(storage);
    // What bears on this person and story, picked from the whole library
    // not the same few ways for everyone.
    let how = crate::picker::pick(storage, &format!("Telling them where things stand with {} and what to do next:\n{}", story.name, story.render()), 3_000, KIND).block;
    format!(
        "{}THE READER: {}\nTHE PERSON: {}\n{}\nTHE STORY:\n{}",
        crate::commands::now_line(),
        if reader.trim().is_empty() { "the reader".to_string() } else { reader },
        story.name,
        if how.trim().is_empty() { String::new() } else { format!("\n{how}\n") },
        story.render()
    )
}

/// Reads one person's story and decides, without changing anything.
pub fn decide(storage: &Storage, person_id: &str, now: i64) -> Result<Option<(Story, Decision, String)>, String> {
    let Some(story) = storage.situation_story(person_id, now) else { return Ok(None) };
    if !story.has_anything_new_to_read() {
        return Ok(None);
    }
    let raw = crate::openai::generate_json(&format!("{SYSTEM}\n\n{}", crate::deliberation::NO_DASHES), &prompt(storage, &story), "situation").map_err(|e| e.0)?;
    let decision = check(&story, &raw, now);
    Ok(Some((story, decision, raw)))
}

/// The job: read, decide, act. Never called on the main thread.
pub fn run(app: &AppHandle, payload: &serde_json::Value) -> Result<(), String> {
    let person_id = payload.get("person_id").and_then(|v| v.as_str()).ok_or("no person")?.to_string();
    let trigger = payload.get("trigger").and_then(|v| v.as_str()).unwrap_or("unknown").to_string();
    let storage = app.state::<Storage>();
    let now = crate::jobs::now_ms();
    let started = Instant::now();
    let Some(story) = storage.situation_story(&person_id, now) else { return Ok(()) };
    // Nothing new since the last read: nothing to think about. A call
    // ending or a booked time passing is news in itself, so those read
    // even when the items are the same.
    let hash = story_hash(&story);
    let unchanged = storage.situation_last(&person_id).is_some_and(|(h, _)| h == hash);
    if (unchanged && trigger == "messages") || !story.has_anything_new_to_read() {
        storage.log_situation_run(&person_id, now, &trigger, story.render().len(), "", "unchanged");
        return Ok(());
    }
    let raw = crate::openai::generate_json(&format!("{SYSTEM}\n\n{}", crate::deliberation::NO_DASHES), &prompt(&storage, &story), KIND).map_err(|e| e.0)?;
    let d = check(&story, &raw, now);
    let applied = apply(app, &storage, &story, &d, now);
    storage.save_situation(&person_id, &d.summary, &hash, now);
    storage.log_situation_run(&person_id, now, &trigger, story.render().len(), &raw, &applied);
    crate::db_lock::note_timing(&format!("[situation] {} ({trigger}): {} ms, {} item(s) read; {applied}", story.name, started.elapsed().as_millis(), story.items.len()));
    Ok(())
}

/// Acts on a checked decision: closes what is surely done, asks about
/// what probably is, opens what is newly owed, hands next steps on.
fn apply(app: &AppHandle, storage: &Storage, story: &Story, d: &Decision, now: i64) -> String {
    let mut closed = 0;
    let mut asked = 0;
    for (task_id, sure, why, evidence) in &d.done {
        let Some(task) = storage.get_task(task_id).filter(|t| t.status == "open" || t.status == "snoozed") else { continue };
        if *sure {
            if storage.mark_task_auto_completed(task_id, evidence, Some(why.as_str()).filter(|w| !w.is_empty())) {
                closed += 1;
            }
        } else {
            storage.log_review_signal(SITUATION_DONE_PROPOSED, task_id, &task.description, Some(evidence), &task.source_app_name, task.source_window_title.as_deref(), Some(why.as_str()), None);
            asked += 1;
        }
    }
    let mut opened = 0;
    for n in &d.new {
        let deadline_ts = n.due.as_deref().and_then(|l| crate::tasks::parse_deadline_label(l, now));
        let extracted = crate::tasks::ExtractedTask {
            description: n.text.clone(),
            deadline_label: n.due.clone(),
            deadline_ts,
            confidence: "high".into(),
            reasoning: Some(if n.why.is_empty() { format!("Read from everything with {}", story.name) } else { n.why.clone() }),
            source_line: Some(n.quote.trim().to_string()),
        };
        // Filed under the chat it was said in, not under Smart Jelly.
        let (app_name, place) = n.source.clone().unwrap_or_else(|| ("Smart Jelly".into(), story.name.clone()));
        if let Some(id) = crate::tasks::maybe_insert_id(app, storage, extracted, None, None, &app_name, Some(&place), &n.quote, Some(now), None) {
            storage.set_task_origin(&id, "situation");
            storage.set_task_person(&id, &story.person_id, &story.name, if n.whose == "theirs" { "followup" } else { "task" });
            opened += 1;
        }
    }
    let mut reworded = 0;
    for f in &d.fix {
        if storage.reword_situation_loop(&f.task_id, &f.text, f.source.as_ref(), f.quote.trim(), &f.why) {
            println!("[situation] {}: a loop now reads {:?}", story.name, f.text);
            reworded += 1;
        }
    }
    storage.replace_situation_next(&story.name, &d.next, now);
    let mut folded = 0;
    for (dup, keep) in &d.same {
        if storage.fold_situation_loop(dup, keep) {
            folded += 1;
        }
    }
    if closed + opened + reworded + folded > 0 {
        let _ = app.emit("tasks-changed", ());
    }
    if asked > 0 {
        let _ = app.emit("review-changed", ());
    }
    format!("closed {closed}, asked {asked}, opened {opened}, reworded {reworded}, folded {folded}, next {}, dropped {}", d.next.len(), d.dropped)
}

/// The review kind for "probably done": the reader confirms with one tap.
pub const SITUATION_DONE_PROPOSED: &str = "situation_done_proposed";

/// Queues a read of one person. `trigger` says why ("call:<id>",
/// "booked:<task>", "messages"). Messages wait for the burst to settle and
/// are not read again within `MESSAGE_GAP_MS`.
pub fn enqueue(storage: &Storage, person_id: &str, trigger: &str) {
    if !storage.get_bool_setting("situation_pass", true) || storage.person_is_not_a_person(person_id) {
        return;
    }
    let payload = serde_json::json!({ "person_id": person_id, "trigger": trigger });
    let now = crate::jobs::now_ms();
    if trigger == "messages" {
        if storage.situation_last(person_id).is_some_and(|(_, at)| now - at < MESSAGE_GAP_MS) {
            return;
        }
        storage.enqueue_job_debounced(KIND, &payload, Some(now + MESSAGE_SETTLE_MS));
        return;
    }
    if storage.has_queued_job(KIND, &payload.to_string()) {
        return;
    }
    storage.enqueue_job_with_priority(KIND, &payload, None, crate::jobs::PRIORITY_BULK);
}

/// From the five-minute tick: booked calls whose time passed in the last
/// twelve hours (half an hour ago or more), each looked at once.
pub fn tick(storage: &Storage) {
    catch_up_once(storage);
    reread_once(storage);
    let now = crate::jobs::now_ms();
    for (task_id, person_id, contact) in storage.booked_calls_just_past(now - 12 * 3_600_000, now - 30 * 60_000) {
        let trigger = format!("booked:{task_id}");
        if storage.situation_ran_for(&trigger) {
            continue;
        }
        let person = person_id.or_else(|| contact.as_deref().and_then(|c| storage.remember_person("Calendar", c)));
        if let Some(p) = person {
            enqueue(storage, &p, &trigger);
            // Marked now, so the next tick does not queue it again.
            storage.log_situation_run(&p, now, &trigger, 0, "", "queued");
        }
    }
}

/// After a call's commitments were read: everyone on it, from every
/// source that says who was there, remembered if new (an hour-long
/// call once left no trace of the other person, because only chat senders
/// ever became people).
pub fn after_call(storage: &Storage, meeting_id: &str, roster: &[String]) {
    let service = storage.meeting_service(meeting_id).unwrap_or_else(|| "Call".into());
    let mut people = storage.meeting_people(meeting_id);
    people.extend(roster.iter().cloned());
    let mut seen = std::collections::HashSet::new();
    for name in people.into_iter().filter(|n| seen.insert(n.trim().to_lowercase())) {
        if let Some(p) = storage.remember_person(&service, &name) {
            enqueue(storage, &p, &format!("call:{meeting_id}"));
        }
    }
}

/// Someone wrote to the reader: remembered if new, and their story read
/// once the burst settles.
/// In a group or a mailbox, the sender is remembered but read only once
/// they are known to be a real person (`people.kind = 'person'`): a busy
/// group or a newsletter inbox would otherwise start a read per sender.
pub fn after_message(storage: &Storage, app_name: &str, sender: &str, crowded: bool) {
    if let Some(p) = storage.remember_person(app_name, sender) {
        if !crowded || storage.person_is_known_person(&p) {
            enqueue(storage, &p, "messages");
        }
    }
}

/// Once: the last three weeks' calls and the people the reader has been
/// talking to this week, so the people and stories Jelly missed before
/// this existed are caught up.
/// Once, after replies and group lines began to be read with what they
/// answered: everyone with an open loop from this pass
/// is read again, so a loop that says "what he said" is said properly.
fn reread_once(storage: &Storage) {
    // v2: calls now show who was on them, and more kinds of wrong words are fixed.
    const KEY: &str = "situation_reread_with_replies_v2";
    if storage.get_int_setting(KEY, 0) != 0 {
        return;
    }
    storage.set_int_setting(KEY, 1);
    let unlabelled = storage.unlabel_situation_quotes();
    let people = storage.people_with_situation_loops();
    for p in &people {
        enqueue(storage, p, "reread");
    }
    println!("[situation] reading {} person(s) again with replies in view; {unlabelled} quote(s) unlabelled", people.len());
}

pub fn catch_up_once(storage: &Storage) {
    const KEY: &str = "situation_caught_up_v1";
    if storage.get_int_setting(KEY, 0) != 0 {
        return;
    }
    storage.set_int_setting(KEY, 1);
    let now = crate::jobs::now_ms();
    let calls = storage.recent_meeting_ids(now - 21 * 86_400_000);
    for (id, _) in &calls {
        after_call(storage, id, &[]);
    }
    let senders = storage.recent_senders(now - 7 * 86_400_000, 40);
    for (sender, app, crowded) in &senders {
        after_message(storage, app, sender, *crowded);
    }
    println!("[situation] caught up: {} call(s), {} sender(s)", calls.len(), senders.len());
}

/// Every named prompt in this file, for the registry test.
#[cfg(test)]
pub(crate) fn named_prompts() -> Vec<String> {
    vec![SYSTEM.to_string()]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::{Story, StoryItem};

    fn story() -> Story {
        let item = |id: &str, task: Option<&str>, text: &str| StoryItem { id: id.into(), task_id: task.map(str::to_string), text: text.into(), ..Default::default() };
        Story {
            person_id: "p1".into(),
            name: "Maxim Yates".into(),
            items: vec![
                item("B1", Some("t-booked"), "Booked call: Call with Maxim Yates at Tue 20 Oct 12:00 AM (still listed as owed)"),
                item("C1", None, "Call: Google Meet, Mon 19 Oct 11:59 PM, 14 min, with Maxim Yates. Transcript, last part: I will send you the Northfield integration ideas tomorrow"),
                item("L1", Some("t-discount"), "Open loop (the reader owes): Try the discount code for an iMessage number"),
            ],
        }
    }

    /// A claim stands only on a word-for-word quote from an item that
    /// exists; anything else is dropped, whatever the model says.
    #[test]
    fn only_claims_the_story_supports_are_kept() {
        let raw = r#"{"summary": "You and Maxim had the demo call on Monday night.",
            "done": [
              {"loop": "B1", "sure": true, "why": "The call took place", "quote": "Google Meet, Mon 19 Oct 11:59 PM, 14 min", "from": "C1"},
              {"loop": "L1", "sure": true, "why": "made up", "quote": "used the discount code", "from": "C1"},
              {"loop": "L9", "sure": true, "why": "no such loop", "quote": "14 min", "from": "C1"}
            ],
            "new": [{"text": "Send Maxim the Northfield integration ideas", "whose": "mine", "due": "tomorrow", "quote": "I will send you the Northfield integration ideas", "from": "C1"}],
            "next": [{"kind": "email", "text": "Follow up with Maxim on the Northfield ideas", "why": "promised on the call", "quote": "Northfield integration ideas", "from": "C1"},
                     {"kind": "teleport", "text": "nope", "why": "", "quote": "14 min", "from": "C1"}]}"#;
        let d = check(&story(), raw, 1_000);
        assert_eq!(d.done.len(), 1);
        assert_eq!(d.done[0].0, "t-booked");
        assert!(d.done[0].1);
        assert!(!d.done[0].3.contains("C1"), "the item's id is never shown");
        assert_eq!(d.new.len(), 1);
        assert_eq!(d.new[0].whose, "mine");
        assert_eq!(d.next.len(), 1);
        assert_eq!(d.next[0].kind, "email");
        assert_eq!(d.dropped, 3, "an invented quote, a loop that does not exist, an unknown kind");
        assert!(d.summary.contains("Maxim"));
    }

    /// A vague loop is said again from the line it answered, filed under
    /// the chat it came from; the item's id never reaches the reader.
    #[test]
    fn a_vague_loop_is_said_again_with_where_it_came_from() {
        let mut st = story();
        st.items.push(StoryItem {
            id: "G2".into(),
            text: "In the group \u{201c}Asha and team\u{201d}, Wed: Asha Rao (replying to \u{201c}can you tag me on the post?\u{201d}): \u{201c}Sure, we will do that!\u{201d}".into(),
            source: Some(("WhatsApp".into(), "Asha and team".into())),
            ..Default::default()
        });
        let raw = r#"{"summary": "", "done": [], "next": [],
            "new": [{"text": "Asha to tag you on the post", "whose": "theirs", "due": null, "why": "You asked to be tagged and Asha agreed.", "quote": "Sure, we will do that", "from": "G2"}],
            "fix": [{"loop": "L1", "text": "Try the discount code for an iMessage number on the post", "why": "x", "quote": "can you tag me on the post", "from": "G2"},
                    {"loop": "G2", "text": "not a loop", "why": "", "quote": "Sure", "from": "G2"}]}"#;
        let d = check(&st, raw, 1_000);
        assert_eq!(d.new.len(), 1);
        assert_eq!(d.new[0].source, Some(("WhatsApp".into(), "Asha and team".into())));
        assert_eq!(d.new[0].quote, "Sure, we will do that");
        assert_eq!(d.fix.len(), 1);
        assert_eq!(d.fix[0].task_id, "t-discount");
        assert_eq!(d.dropped, 1, "only an open loop can be reworded");
        let d = check(&st, r#"{"same": [{"loop": "L1", "as": "B1"}, {"loop": "L1", "as": "L1"}]}"#, 1_000);
        assert!(d.same.is_empty(), "only two different open loops are the same");
        let ev = evidence(st.item("G2").unwrap(), "Sure");
        assert!(ev.starts_with("WhatsApp, Asha and team: ") && !ev.contains("G2"));
    }

    #[test]
    fn a_broken_answer_changes_nothing() {
        let d = check(&story(), "not json", 1_000);
        assert!(d.done.is_empty() && d.new.is_empty() && d.next.is_empty());
    }

    /// Live cases, read from a copy of the database and decided without
    /// changing anything:
    /// `JELLY_ENV=staging JELLYSYNC_LIVE_TESTS=1 JELLY_SITUATION_PEOPLE="Sinead,Sidney" cargo test --lib live_situation_cases -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn live_situation_cases() {
        if !crate::openai::prime_key_from_settings_for_tests() {
            return;
        }
        let Some(storage) = crate::storage::Storage::open_copy_for_tests() else {
            eprintln!("no database copy");
            return;
        };
        let names = std::env::var("JELLY_SITUATION_PEOPLE").unwrap_or_else(|_| "Maxim".into());
        let now = crate::jobs::now_ms();
        // As the app's catch-up does: everyone on recent calls and every
        // recent sender becomes a person (on this copy only).
        let mut found = 0;
        for (id, service) in storage.recent_meeting_ids(now - 21 * 86_400_000) {
            for name in storage.meeting_people(&id) {
                if storage.remember_person(&service, &name).is_some() {
                    found += 1;
                }
            }
        }
        for (sender, app, _) in storage.recent_senders(now - 7 * 86_400_000, 40) {
            if storage.remember_person(&app, &sender).is_some() {
                found += 1;
            }
        }
        println!("catch-up remembered {found} name(s)");
        for name in names.split(',').map(str::trim).filter(|n| !n.is_empty()) {
            let Some(pid) = storage.find_person_by_name(name) else {
                println!("\n== {name}: no such person");
                continue;
            };
            let t = std::time::Instant::now();
            match decide(&storage, &pid, now) {
                Ok(Some((story, d, raw))) => {
                    if std::env::var("JELLY_SITUATION_RAW").is_ok() { println!("RAW: {raw}"); for i in &story.items { println!("  [{}] {}", i.id, i.text.chars().take(160).collect::<String>()); } }
                    println!("\n== {} ({} items, {} chars) in {} ms", story.name, story.items.len(), story.render().len(), t.elapsed().as_millis());
                    println!("summary: {}", d.summary);
                    for (task, sure, why, ev) in &d.done {
                        let what = story.items.iter().find(|i| i.task_id.as_deref() == Some(task.as_str())).map(|i| i.text.chars().take(90).collect::<String>()).unwrap_or_default();
                        println!("done{}: {what} | {why} | {ev}", if *sure { "" } else { " (ask)" });
                    }
                    for n in &d.new {
                        println!("new ({}{}): {} | {} | {:?}: {}", n.whose, n.due.as_deref().map(|d| format!(", due {d}")).unwrap_or_default(), n.text, n.why, n.source, n.quote);
                    }
                    for (dup, keep) in &d.same {
                        println!("same: {dup} is {keep}");
                    }
                    for f in &d.fix {
                        println!("fix {}: {} | {} | {:?}: {}", f.task_id, f.text, f.why, f.source, f.quote);
                    }
                    for n in &d.next {
                        println!("next ({}): {} | {}", n.kind, n.text, n.why);
                    }
                    println!("dropped: {}", d.dropped);
                }
                Ok(None) => println!("\n== {name}: nothing to read"),
                Err(e) => println!("\n== {name}: failed: {e}"),
            }
        }
    }
}

#[cfg(test)]
mod people_probe {
    /// Who Jelly has for a name, everywhere it could appear. Read-only.
    /// `JELLY_ENV=staging JELLY_PROBE_NAMES="sinead,sidney" cargo test --lib people_probe -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn people_probe() {
        let Some(storage) = crate::storage::Storage::open_copy_for_tests() else { return };
        let conn = storage.conn_for_tests();
        let names = std::env::var("JELLY_PROBE_NAMES").unwrap_or_else(|_| "sinead".into());
        for n in names.split(',') {
            let like = format!("%{}%", n.trim().to_lowercase());
            let q = |sql: &str| -> Vec<String> {
                conn.prepare(sql).and_then(|mut st| st.query_map([&like], |r| r.get::<_, String>(0)).map(|it| it.filter_map(Result::ok).collect())).unwrap_or_default()
            };
            println!("== {n}");
            println!("people: {:?}", q("SELECT display_name || ' [' || kind || ']' FROM people WHERE lower(display_name) LIKE ?1 LIMIT 10"));
            println!("aliases: {:?}", q("SELECT raw_name || ' @' || app_name FROM person_aliases WHERE lower(raw_name) LIKE ?1 LIMIT 10"));
            println!("conversations: {:?}", q("SELECT title || ' @' || app_name || ' group=' || COALESCE(is_group,-1) FROM conversations WHERE lower(title) LIKE ?1 LIMIT 10"));
            println!("message senders: {:?}", q("SELECT DISTINCT sender FROM messages WHERE lower(sender) LIKE ?1 LIMIT 10"));
            println!("meeting participants: {:?}", q("SELECT participants FROM meeting_notes WHERE lower(COALESCE(participants,'')) LIKE ?1 LIMIT 5"));
            println!("task contacts: {:?}", q("SELECT DISTINCT contact || ' (' || kind || ', ' || status || ')' FROM tasks WHERE lower(COALESCE(contact,'')) LIKE ?1 LIMIT 10"));
            println!("mail senders: {:?}", q("SELECT DISTINCT sender FROM mail_items WHERE lower(sender) LIKE ?1 LIMIT 5"));
            println!("event titles: {:?}", q("SELECT DISTINCT window_title FROM events WHERE lower(COALESCE(window_title,'')) LIKE ?1 LIMIT 5"));
        }
    }
}

#[cfg(test)]
mod known_people_timing {
    /// How long each part of `known_people_conn` takes on a copy of the
    /// real data. Read-only.
    /// `JELLY_ENV=staging cargo test --lib known_people_timing -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn known_people_timing() {
        let Some(storage) = crate::storage::Storage::open_copy_for_tests() else { return };
        let t = std::time::Instant::now();
        let listed = storage.list_people_you_know().len();
        println!("list_people_you_know: {listed} in {} ms", t.elapsed().as_millis());
        let t = std::time::Instant::now();
        let all = storage.list_people_for_review().len();
        println!("list_people_for_review: {all} in {} ms", t.elapsed().as_millis());
        let conn = storage.conn_for_tests();
        let t = std::time::Instant::now();
        let n = crate::storage::Storage::known_people_conn(&conn).len();
        println!("known_people_conn: {n} people in {} ms", t.elapsed().as_millis());
        let parts = [
            ("rows", "SELECT count(*) FROM (SELECT m.person_id, c.id, EXISTS (SELECT 1 FROM messages o WHERE o.conversation_id = c.id AND o.direction = 'outgoing'), EXISTS (SELECT 1 FROM person_aliases a WHERE a.person_id = m.person_id AND a.raw_name = c.title COLLATE NOCASE) FROM messages m JOIN conversations c ON c.id = m.conversation_id WHERE m.person_id IS NOT NULL AND m.direction != 'outgoing' AND c.is_business = 0 GROUP BY m.person_id, c.id)"),
            ("exchanged", "SELECT count(*) FROM (SELECT DISTINCT m.person_id, c.app_name, c.title FROM messages m JOIN conversations c ON c.id = m.conversation_id WHERE m.person_id IS NOT NULL AND m.direction != 'outgoing' AND c.is_business = 0 AND (m.mentions_me = 1 OR (length(COALESCE(m.reply_to_text, '')) >= 4 AND EXISTS (SELECT 1 FROM messages o WHERE o.conversation_id = c.id AND o.direction = 'outgoing' AND instr(o.text, substr(m.reply_to_text, 1, 40)) > 0)) OR EXISTS (SELECT 1 FROM messages o WHERE o.conversation_id = c.id AND o.direction = 'outgoing' AND length(COALESCE(o.reply_to_text, '')) >= 4 AND instr(m.text, substr(o.reply_to_text, 1, 40)) > 0)))"),
            ("tasks", "SELECT count(*) FROM (SELECT DISTINCT person_id, source_app_name FROM tasks WHERE person_id IS NOT NULL AND status != 'dismissed')"),
            ("contacts", "SELECT count(*) FROM (SELECT DISTINCT p.id FROM people p JOIN google_contacts g ON length(trim(g.name)) >= 2 AND (lower(trim(g.name)) = lower(p.display_name) OR EXISTS (SELECT 1 FROM person_aliases a WHERE a.person_id = p.id AND lower(a.raw_name) = lower(trim(g.name)))))"),
            ("sizes", "SELECT (SELECT count(*) FROM messages) || ' messages, ' || (SELECT count(*) FROM people) || ' people, ' || (SELECT count(*) FROM person_aliases) || ' aliases, ' || (SELECT count(*) FROM meeting_notes) || ' notes, ' || (SELECT count(*) FROM google_contacts) || ' contacts'"),
        ];
        for (name, sql) in parts {
            let t = std::time::Instant::now();
            let v: String = conn.query_row(sql, [], |r| r.get::<_, rusqlite::types::Value>(0)).map(|v| format!("{v:?}")).unwrap_or_else(|e| e.to_string());
            println!("{name}: {v} in {} ms", t.elapsed().as_millis());
        }
    }
}
