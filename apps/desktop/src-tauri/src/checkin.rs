//! Asking how it went, for open loops that happened away from the Mac
//! or offline.
//!
//! A loop whose time has passed is judged once by the model: is it
//! something that happens away from the screen -- a coffee, a visit, a
//! call -- whose outcome only the reader knows? If so:
//!
//! 1. Proof first. The situation pass reads everything with that person;
//!    a "great meeting you" closes the loop and nothing is asked.
//! 2. Asked at the right moment: when the reader comes back to the Mac
//!    after being away around that time, or, if they never left, half an
//!    hour after it, in a pause in their typing. Never during a call
//!    or Talk.
//! 3. The notch says it in three words ("Back from coffee?"); a tap opens
//!    the menu-bar inbox on the question, where there is room to answer.
//!
//! Meaning is the model's throughout: whether something is an event, the
//! words to ask with, and what the reader's answer means. The code only
//! keeps time and applies what was confirmed.

use crate::storage::Storage;
use tauri::{AppHandle, Emitter, Manager};

/// How often the moment to ask is looked for.
const TICK: std::time::Duration = std::time::Duration::from_secs(15);
/// Away this long, then back: the reader has just returned.
const AWAY_SECS: f64 = 15.0 * 60.0;
/// If they never left, how long after the event's time to ask.
const ASK_AFTER_MS: i64 = 30 * 60_000;
/// How long the proof pass gets before asking anyway.
const EVIDENCE_WAIT_MS: i64 = 5 * 60_000;
/// One more ask after a dismissal, this much later; then never again.
const ASK_AGAIN_MS: i64 = 2 * 3_600_000;
/// Never two nudges closer than this.
const BETWEEN_ASKS_MS: i64 = 10 * 60_000;
/// Judged per tick at most: each is a model call.
const JUDGE_PER_TICK: usize = 3;

/// Whether a loop whose time has passed is an event to ask about.
const JUDGE_SYSTEM: &str = crate::named_prompt!("checkin.judge_system", "You look at one open loop from the user's to-do list whose time has just passed. You get LOOP, WITH (the person, or unknown), FROM (the app), SAID (its source words) and WHEN. Decide whether it is something that HAPPENS at a time, away from the screen or with other people (a meeting, coffee, lunch, a call, a visit, an appointment, an interview, a class, a trip, an event) whose outcome the user only knows once it has happened. Not an errand the user has to do (send, reply, pay, fix, share, review, enable, buy): those are done or not done, and there is nothing to ask about how they went.\n\
\n\
When it is such an event, write the words to ask with, short and natural, in the language the loop is written in:\n\
- nudge: 2 to 4 words, a question, naming the thing and the person when there is one (\"Coffee with Maya?\", \"Call with Leo?\", \"Dentist?\").\n\
- back: 2 to 4 words for the moment the user has just come back to their computer (\"Back from coffee?\", \"How was the call?\").\n\
- question: one short question asking how it went (\"How did coffee with Maya go?\").\n\
WITH is the person the loop is with. When WITH is a name, use that name in all three texts; never \"their\", \"them\" or \"they\" for a person who is named. When WITH is unknown, say where it came from instead (\"on your Google Meet\"), never \"their\".\n\
\n\
Respond with one JSON object and nothing else:\n\
{\"event\": true|false, \"nudge\": \"...\", \"back\": \"...\", \"question\": \"...\"}\n\
When event is false, leave the three texts empty.");

/// What the reader's answer means for the event and their other loops.
const ANSWER_SYSTEM: &str = crate::named_prompt!("checkin.answer_system", "The user is telling you, in their own words, about something that happened away from their computer. You get NOW, EVENT (an open loop whose time has passed), OPEN LOOPS (their other open loops with the same person, with ids like L1) and LINE. Read their LINE, in whatever language it is written, and say what it means for their open loops. Never add anything the line does not say. The LINE may be a short exchange: their first words, a question you asked them, and their reply; read it as one answer.\n\
\n\
- outcome: \"happened\" if the event took place, \"moved\" if it is now at another time, \"off\" if it is not happening, \"unclear\" if the line does not say.\n\
- moved_to: only when moved: the new time, worked out as of NOW, written exactly as: today, tomorrow, in N days, a weekday (friday) or a date (23 oct), then the time as HH:MM in 24 hours when one was said (\"thursday 09:00\"). Otherwise null.\n\
- done: other OPEN LOOPS (by id) the line says are now finished, each with the exact words from the LINE that say so.\n\
- new: things the line says someone will now do: the user (\"I'll send her the deck\") or the other person (\"she will share the brief\"), or a new plan (\"demo on Friday\"). text is a short to-do; whose is \"mine\" or \"theirs\"; due is when, in the same exact form as moved_to, or null; quote is the exact words from the LINE. Not something already in OPEN LOOPS.\n\
- ask: when the outcome is unclear, one short question that would settle it; otherwise null.\n\
\n\
Quotes are copied from the LINE character for character. Respond with one JSON object and nothing else:\n\
{\"outcome\": \"...\", \"moved_to\": \"...\" or null, \"done\": [{\"id\": \"L1\", \"quote\": \"...\"}], \"new\": [{\"text\": \"...\", \"whose\": \"mine|theirs\", \"due\": \"...\" or null, \"quote\": \"...\"}], \"ask\": \"...\" or null}");

/// Whether an undated loop was tied to one moment that has now passed.
const MOMENT_SYSTEM: &str = crate::named_prompt!("checkin.moment_system", "You look at one open loop from the user's to-do list that has no date. You get LOOP, WITH (the person, or unknown), FROM (the app), SAID (the exact words that were said), WHEN SAID and NOW. Decide whether it was tied to ONE moment or day: something meant to happen at a particular time or occasion (\"when you are downstairs\", \"when he shares the location\", \"the meetup\", \"tonight\", \"see you Saturday\", \"after work today\"), so that by NOW that moment has come and gone and only the user knows whether it happened.\n\
\n\
Not a moment: an errand or piece of work with no particular occasion (\"send the deck\", \"fix the bug\", \"review the doc\", \"pay the invoice\"), which stays open until it is done, whenever that is. Not a moment either when the day it names is still ahead of NOW.\n\
\n\
When it is a moment, write:\n\
- at: when that moment was, your best reading of the words as of WHEN SAID, written exactly as: today, tomorrow, in N days, a weekday (saturday) or a date (1 nov), then the time as HH:MM in 24 hours when one was said or is clear (\"today 19:00\"). \"today\" is the day it was said.\n\
- nudge: 2 to 4 words, a question, naming the thing and the person when there is one (\"Met Omar?\", \"Called Omar?\", \"The meetup?\").\n\
- back: 2 to 4 words for the moment the user has just come back to their computer (\"Back from the meetup?\", \"Did you meet Omar?\").\n\
- question: one short question asking whether it happened (\"Did you meet Omar when he shared the location?\").\n\
WITH is the person the loop is with. When WITH is a name, use that name in all three texts (\"Did you message Leo once he sent his number?\"); never \"their\", \"them\" or \"they\" for a person who is named. When WITH is unknown, say where it came from instead (\"on your Google Meet\"), never \"their\".\n\
Write the texts in the language the loop is written in.\n\
\n\
Respond with one JSON object and nothing else:\n\
{\"moment\": true|false, \"at\": \"...\" or null, \"nudge\": \"...\", \"back\": \"...\", \"question\": \"...\"}\n\
When moment is false, leave the three texts empty and at null.");

/// How long an answer can be undone (it saves at once).
const UNDO_MS: i64 = 24 * 3_600_000;

/// Starts the loop that judges loops and picks the moment to ask.
pub fn start(app: &AppHandle) {
    let app = app.clone();
    std::thread::spawn(move || {
        let mut was_idle = 0.0_f64;
        let mut last_ask: i64 = 0;
        loop {
            std::thread::sleep(TICK);
            let idle = crate::capture::seconds_since_input();
            tick(&app, was_idle, idle, &mut last_ask);
            was_idle = idle;
        }
    });
}

fn tick(app: &AppHandle, was_idle: f64, idle: f64, last_ask: &mut i64) {
    let storage = app.state::<Storage>();
    let now = crate::jobs::now_ms();

    // Judge what has not been judged (model calls, no lock held).
    for (id, description, contact, app_name, quote, label, deadline) in storage.checkin_candidates(now).into_iter().take(JUDGE_PER_TICK) {
        // A moment loop the reader moved to a real time: asked about again
        // at that time in the same words, no model call.
        if let Some((nudge, back, question)) = storage.checkin_moment_words(&id) {
            storage.save_moment_judgement(&id, true, &nudge, &back, &question, Some(deadline), now);
            continue;
        }
        let prompt = format!(
            "LOOP: {description}\nWITH: {}\nFROM: {app_name}\nSAID: {quote}\nWHEN: {} ({})",
            contact.as_deref().unwrap_or("unknown"),
            crate::episodes::clock_date(deadline),
            label.as_deref().unwrap_or(""),
        );
        match crate::openai::generate_json(&format!("{JUDGE_SYSTEM}\n\n{}", crate::deliberation::NO_DASHES), &prompt, "checkin_judge") {
            Ok(raw) => {
                let v: serde_json::Value = serde_json::from_str(raw.trim()).unwrap_or_default();
                let event = v["event"].as_bool().unwrap_or(false);
                let s = |k: &str| crate::openai::plain_dashes(v[k].as_str().unwrap_or("").trim());
                let (nudge, back, question) = (s("nudge"), s("back"), s("question"));
                let event = event && !nudge.is_empty() && !question.is_empty();
                storage.save_checkin_judgement(&id, event, &nudge, if back.is_empty() { &nudge } else { &back }, &question, deadline, now);
                log(&format!("judged {id}: {} {nudge:?}", if event { "event" } else { "not an event" }));
            }
            Err(e) => {
                log(&format!("judge {id} failed: {}", e.0));
                break;
            }
        }
    }

    // Undated loops: was each tied to a moment that has now passed?
    for (id, description, contact, app_name, quote, said_at) in storage.checkin_moment_candidates(now).into_iter().take(JUDGE_PER_TICK) {
        let prompt = format!(
            "LOOP: {description}\nWITH: {}\nFROM: {app_name}\nSAID: {quote}\nWHEN SAID: {}\nNOW: {}",
            contact.as_deref().unwrap_or("unknown"),
            clock_time(said_at),
            clock_time(now),
        );
        match crate::openai::generate_json(&format!("{MOMENT_SYSTEM}\n\n{}", crate::deliberation::NO_DASHES), &prompt, "checkin_moment") {
            Ok(raw) => {
                let v: serde_json::Value = serde_json::from_str(raw.trim()).unwrap_or_default();
                match read_moment(&v, said_at) {
                    Some(m) => {
                        storage.save_moment_judgement(&id, true, &m.nudge, &m.back, &m.question, Some(m.at), now);
                        log(&format!("judged {id}: a moment at {} {:?}", clock_time(m.at), m.nudge));
                    }
                    None => {
                        storage.save_moment_judgement(&id, false, "", "", "", None, now);
                        log(&format!("judged {id}: not a moment"));
                    }
                }
            }
            Err(e) => {
                log(&format!("moment judge {id} failed: {}", e.0));
                break;
            }
        }
    }

    // Walk each event forward.
    let rows = storage.checkins_in_progress();
    let mut changed = false;
    for r in &rows {
        if !r.task_open {
            storage.set_checkin_state(&r.task_id, "settled");
            changed = true;
            continue;
        }
        match r.state.as_str() {
            "waiting" if now >= r.deadline_ts + 10 * 60_000 => {
                // Proof first: the whole story with that person.
                match storage.task_person_id(&r.task_id) {
                    Some(person) => {
                        crate::situation::enqueue(&storage, &person, &format!("checkin:{}", r.task_id));
                        storage.mark_checkin_checking(&r.task_id, now);
                    }
                    None => storage.set_checkin_state(&r.task_id, "ready"),
                }
                changed = true;
            }
            "checking" if r.evidence_at.is_some_and(|at| now - at >= EVIDENCE_WAIT_MS) => {
                storage.set_checkin_state(&r.task_id, "ready");
                changed = true;
            }
            _ => {}
        }
    }
    if changed {
        let _ = app.emit("checkins-changed", ());
    }

    // The moment to ask.
    if now - *last_ask < BETWEEN_ASKS_MS || !quiet_enough(app) {
        return;
    }
    if sweep(app, &storage, idle, now) {
        *last_ask = now;
        return;
    }
    let returned = was_idle >= AWAY_SECS && idle < 5.0;
    let pausing = (3.0..=120.0).contains(&idle);
    let due = rows.iter().filter(|r| r.task_open).find(|r| match r.state.as_str() {
        "ready" => returned || (pausing && now >= r.deadline_ts + ASK_AFTER_MS),
        "asked" => r.ask_count < 2 && r.asked_at.is_some_and(|at| now - at >= ASK_AGAIN_MS) && (returned || pausing),
        _ => false,
    });
    let Some(r) = due else { return };
    let title = if returned { r.back_nudge.clone() } else { r.nudge.clone() };
    let _ = app.emit(
        "notch-notify",
        serde_json::json!({ "kind": "checkin", "title": title, "body": if r.moment { "Tell Jelly if it happened" } else { "Tell Jelly how it went" }, "checkin_id": r.task_id, "stay_ms": 45_000 }),
    );
    storage.mark_checkin_asked(&r.task_id, now);
    *last_ask = now;
    let _ = app.emit("checkins-changed", ());
    log(&format!("asked {} ({}): {title:?}", r.task_id, if returned { "came back" } else { "a pause" }));
}

/// The evening sweep: once a day from `SWEEP_HOUR`, at the
/// first pause, today's events still unanswered are gathered into one
/// nudge, "3 to tick?", and the inbox opens on them as a stack. A single
/// one is just asked about the usual way.
const SWEEP_HOUR: u32 = 18;
const SWEEP_DAY_KEY: &str = "checkin_sweep_day";

/// Where the sweep starts: the last 36 hours, so what was skipped
/// yesterday evening comes round once more.
pub fn sweep_since(now: i64) -> i64 {
    now - 36 * 3_600_000
}

fn sweep(app: &AppHandle, storage: &Storage, idle: f64, now: i64) -> bool {
    use chrono::Timelike;
    let local = chrono::Local::now();
    let today = local.format("%Y-%m-%d").to_string();
    if local.hour() < SWEEP_HOUR || !(3.0..=120.0).contains(&idle) || storage.get_string_setting(SWEEP_DAY_KEY, "") == today {
        return false;
    }
    let items = storage.sweep_checkins(sweep_since(now));
    if items.len() < 2 {
        return false;
    }
    storage.set_string_setting(SWEEP_DAY_KEY, &today);
    let _ = app.emit(
        "notch-notify",
        serde_json::json!({ "kind": "checkin", "title": format!("{} to tick?", items.len()), "body": "Today, away from the Mac", "checkin_id": "sweep", "stay_ms": 60_000 }),
    );
    log(&format!("evening sweep: {} to tick", items.len()));
    true
}

/// Not while the reader is busy with Jelly or a call, and not while the
/// privacy guard has Jelly paused or looking away.
fn quiet_enough(app: &AppHandle) -> bool {
    if app.state::<crate::guard::PrivacyGuard>().state() != crate::guard::GuardState::Active {
        return false;
    }
    !crate::agent::is_active() && !app.state::<crate::meeting_audio::MeetingAudio>().is_running()
}

fn log(line: &str) {
    crate::db_lock::note_timing(&format!("[checkin] {line}"));
}

/// A time as the moment judge reads it: weekday, date and clock.
fn clock_time(ms: i64) -> String {
    use chrono::TimeZone;
    chrono::Local.timestamp_millis_opt(ms).single().map(|t| t.format("%A %-d %b %Y, %H:%M").to_string()).unwrap_or_default()
}

/// The moment judge's reading, when it says the loop had one.
#[derive(Debug, Clone, PartialEq)]
struct MomentReading {
    nudge: String,
    back: String,
    question: String,
    at: i64,
}

/// Keeps a moment only with the words to ask with; its time is read
/// against when the loop was said, and is that time when it cannot be.
fn read_moment(v: &serde_json::Value, said_at: i64) -> Option<MomentReading> {
    if !v["moment"].as_bool().unwrap_or(false) {
        return None;
    }
    let s = |k: &str| crate::openai::plain_dashes(v[k].as_str().unwrap_or("").trim());
    let (nudge, back, question) = (s("nudge"), s("back"), s("question"));
    if nudge.is_empty() || question.is_empty() {
        return None;
    }
    let at = v["at"].as_str().map(str::trim).filter(|a| !a.is_empty() && *a != "null").and_then(|a| crate::tasks::parse_deadline_label(a, said_at)).unwrap_or(said_at);
    Some(MomentReading { back: if back.is_empty() { nudge.clone() } else { back }, nudge, question, at })
}

// ---------------------------------------------------------------------
// The inbox's answers.

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct DoneOther {
    pub task_id: String,
    pub description: String,
    pub quote: String,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct NewLoop {
    pub text: String,
    pub whose: String,
    pub due: Option<String>,
    pub due_ts: Option<i64>,
    pub quote: String,
}

/// What a line means, shown before anything is saved.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct Proposal {
    pub outcome: String,
    pub moved_to: Option<String>,
    pub moved_ts: Option<i64>,
    pub done: Vec<DoneOther>,
    pub new: Vec<NewLoop>,
    /// The next step worth drafting, from `next_step::weigh` (the same
    /// gated chain as every other offer): what Jelly is asked when tapped,
    /// the button's words, and its `offer_log` row for the reader's
    /// feedback (taken when drafted, dismissed when saved without it).
    pub offer: Option<String>,
    #[serde(default)]
    pub offer_label: Option<String>,
    #[serde(default)]
    pub offer_id: Option<String>,
    /// What Jelly still needs to know before it can save this, in the
    /// model's words (`deliberation::ASK_WHAT_IS_MISSING`): nothing is saved
    /// until the reader answers it.
    #[serde(default)]
    pub ask: Option<String>,
}

/// Reads the reader's line against the event and their other loops with
/// that person. The model call runs with no lock held.
pub fn understand(storage: &Storage, task_id: &str, line: &str, now: i64) -> Result<Proposal, String> {
    let task = storage.get_task(task_id).ok_or("That loop is gone.")?;
    let others = storage.open_loops_with_person_of(task_id);
    let open: Vec<String> = others.iter().enumerate().map(|(i, (_, d))| format!("[L{}] {d}", i + 1)).collect();
    let prompt = format!(
        "NOW: {}\nEVENT: {} (was {})\nOPEN LOOPS:\n{}\nLINE: {line}",
        crate::episodes::clock_date(now),
        task.description,
        task.deadline_ts.map(crate::episodes::clock_date).unwrap_or_default(),
        if open.is_empty() { "(none)".to_string() } else { open.join("\n") },
    );
    // The next step is weighed beside the reading, not after it: the
    // reader is waiting on this card.
    let moment = crate::next_step::Moment {
        kind: "checkin",
        key: task_id.to_string(),
        said: format!("{} (was {}). The reader says how it went: \"{line}\"", task.description, task.deadline_ts.map(crate::episodes::clock_date).unwrap_or_default()),
        people: task.contact.iter().cloned().collect(),
        ..Default::default()
    };
    let (raw, next) = std::thread::scope(|sc| {
        let next = sc.spawn(|| crate::next_step::weigh(storage, &moment));
        let raw = crate::openai::generate_json(&format!("{ANSWER_SYSTEM}\n\n{}\n\n{}", crate::deliberation::ASK_WHAT_IS_MISSING, crate::deliberation::NO_DASHES), &prompt, "checkin_answer");
        (raw, next.join().ok().flatten())
    });
    // The raw error to the log, a plain sentence to the card.
    let raw = raw.map_err(|e| {
        log(&format!("answer {task_id} failed: {}", e.0));
        crate::task_help::COULD_NOT_HELP.to_string()
    })?;
    let v: serde_json::Value = serde_json::from_str(raw.trim()).map_err(|_| "Jelly couldn't read that answer.".to_string())?;
    let mut p = check(&v, line, &others, now);
    storage.log_offer("checkin", task_id, next.as_ref(), now);
    if let Some(o) = next {
        if let Some(c) = o.choices.iter().find(|c| c.ask.is_some()) {
            p.offer = c.ask.clone();
            p.offer_label = Some(c.label.clone());
            p.offer_id = Some(o.id.clone());
        }
    }
    Ok(p)
}

/// Keeps only what the line really says: quotes must be the reader's own
/// words, ids must be loops that exist.
fn check(v: &serde_json::Value, line: &str, others: &[(String, String)], now: i64) -> Proposal {
    let said = |q: &str| !q.trim().is_empty() && line.to_lowercase().contains(&q.trim().to_lowercase());
    let s = |x: &serde_json::Value| x.as_str().map(str::trim).filter(|t| !t.is_empty() && *t != "null").map(str::to_string);
    let outcome = match v["outcome"].as_str().unwrap_or("unclear") {
        o @ ("happened" | "moved" | "off") => o.to_string(),
        _ => "unclear".to_string(),
    };
    let moved_to = if outcome == "moved" { s(&v["moved_to"]) } else { None };
    let moved_ts = moved_to.as_deref().and_then(|m| crate::tasks::parse_deadline_label(m, now));
    let done = v["done"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|d| {
            let id = d["id"].as_str()?.trim().trim_start_matches(['L', 'l']).parse::<usize>().ok()?;
            let (task_id, description) = others.get(id.checked_sub(1)?)?.clone();
            let quote = s(&d["quote"]).filter(|q| said(q))?;
            Some(DoneOther { task_id, description, quote })
        })
        .collect();
    let new = v["new"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|n| {
            let text = crate::openai::plain_dashes(&s(&n["text"])?);
            let quote = s(&n["quote"]).filter(|q| said(q))?;
            let due = s(&n["due"]);
            let due_ts = due.as_deref().and_then(|d| crate::tasks::parse_deadline_label(d, now));
            let whose = if n["whose"].as_str() == Some("theirs") { "theirs" } else { "mine" }.to_string();
            Some(NewLoop { text, whose, due, due_ts, quote })
        })
        .take(4)
        .collect();
    let ask = s(&v["ask"]).map(|q| crate::openai::plain_dashes(&q));
    Proposal { outcome, moved_to, moved_ts: moved_ts.filter(|t| *t > now), done, new, offer: None, offer_label: None, offer_id: None, ask }
}

/// What an answer saved, for the card to list and undo.
#[derive(Debug, Clone, serde::Serialize)]
pub struct Answered {
    #[serde(flatten)]
    pub proposal: Proposal,
    /// False when the line said nothing Jelly could act on ("unclear"):
    /// nothing changed, the card asks again.
    pub saved: bool,
    /// The loops the answer made.
    pub created: Vec<String>,
    /// Until when `checkin_undo` takes it back.
    pub undo_until: Option<i64>,
}

/// What `apply_core` made, beyond what the proposal says.
#[derive(Debug, Clone, Default)]
pub struct Applied {
    pub created: Vec<String>,
    pub note: Option<String>,
}

/// The loop, the check-in and the other loops an answer may close, as
/// they are before it does.
fn snapshot(storage: &Storage, task_id: &str, others: &[&str], now: i64) -> Option<crate::storage::CheckInUndo> {
    Some(crate::storage::CheckInUndo {
        at: now,
        state: storage.checkin_state(task_id).unwrap_or_else(|| "asked".into()),
        task: storage.task_before(task_id)?,
        done: others.iter().filter_map(|id| storage.task_before(id)).collect(),
        created: Vec::new(),
        note: None,
    })
}

fn happened_core(storage: &Storage, task_id: &str, now: i64) {
    let undo = snapshot(storage, task_id, &[], now);
    let _ = storage.complete_task_from_checkin(task_id, "You told Jelly it happened.", Some("It happened, you said so in the inbox."));
    storage.set_checkin_state(task_id, "answered");
    if let Some(u) = undo {
        storage.save_checkin_undo(task_id, &u);
    }
}

/// "It happened", with nothing more said.
pub fn happened(app: &AppHandle, storage: &Storage, task_id: &str) {
    happened_core(storage, task_id, crate::jobs::now_ms());
    let _ = app.emit("tasks-changed", ());
    let _ = app.emit("checkins-changed", ());
}

/// Saves what the reader said, and keeps what it changed so it can be
/// undone. `make` inserts a new loop (the dedup-guarded insert in the app,
/// a plain one in tests). `None` when the loop is gone.
fn apply_core(
    storage: &Storage,
    task_id: &str,
    line: &str,
    p: &Proposal,
    now: i64,
    mut make: impl FnMut(crate::tasks::ExtractedTask, Option<&str>, &str) -> Option<String>,
) -> Option<Applied> {
    let task = storage.get_task(task_id)?;
    let started = crate::jobs::now_ms();
    let others: Vec<&str> = p.done.iter().map(|d| d.task_id.as_str()).collect();
    let undo = snapshot(storage, task_id, &others, now);
    match p.outcome.as_str() {
        "happened" => {
            let evidence = if line.trim().is_empty() { "You told Jelly it happened." } else { line };
            let _ = storage.complete_task_from_checkin(task_id, evidence, Some("It happened, you said so in the inbox."));
        }
        "moved" => {
            if let Some(ts) = p.moved_ts {
                // The new time is asked about again after it passes.
                storage.set_task_deadline(task_id, p.moved_to.as_deref(), Some(ts));
            }
        }
        "off" => {
            storage.update_task_status(task_id, "dismissed");
            // Not undone: a settled status only keeps a re-digest from
            // bringing the same words back, and stays harmless if the loop
            // reopens.
            storage.settle_statuses_matching_task(task_id);
        }
        _ => {}
    }
    storage.set_checkin_state(task_id, "answered");
    for d in &p.done {
        let _ = storage.complete_task_from_checkin(&d.task_id, &d.quote, Some("You said so when telling Jelly how it went."));
    }
    let person = storage.task_person_id(task_id);
    let name = task.contact.clone();
    let mut applied = Applied::default();
    for n in &p.new {
        let extracted = crate::tasks::ExtractedTask {
            description: n.text.clone(),
            deadline_label: n.due.clone(),
            deadline_ts: n.due_ts,
            confidence: "high".into(),
            reasoning: Some(format!("You said so after: {}", task.description)),
            source_line: Some(n.quote.clone()),
        };
        if let Some(id) = make(extracted, name.as_deref(), &n.quote) {
            storage.set_task_origin(&id, "checkin");
            if let (Some(p), Some(nm)) = (&person, &name) {
                storage.set_task_person(&id, p, nm, if n.whose == "theirs" { "followup" } else { "task" });
            }
            applied.created.push(id);
        }
    }
    // What was said joins memory, with the meeting it is about.
    if !line.trim().is_empty() {
        let when = task.deadline_ts.map(crate::episodes::clock_date).unwrap_or_default();
        let id = storage.insert_jelly_note(&format!("{} ({when})", task.description.trim_end_matches('.')), line.trim(), "checkin", None);
        // `insert_jelly_note` hands back an earlier note it judged the same;
        // that one is not this answer's to take away on undo.
        if storage.jelly_note_created_at(&id).is_some_and(|at| at >= started) {
            applied.note = Some(id);
        }
    }
    if let Some(mut u) = undo {
        u.created = applied.created.clone();
        u.note = applied.note.clone();
        storage.save_checkin_undo(task_id, &u);
    }
    Some(applied)
}

/// Saves what the reader confirmed.
pub fn apply(app: &AppHandle, storage: &Storage, task_id: &str, line: &str, p: &Proposal, now: i64) -> Option<Applied> {
    let applied = apply_core(storage, task_id, line, p, now, |extracted, name, quote| {
        crate::tasks::maybe_insert_id(app, storage, extracted, None, None, "Smart Jelly", name, quote, Some(now), None)
    });
    let _ = app.emit("tasks-changed", ());
    let _ = app.emit("checkins-changed", ());
    applied
}

/// An answer read and saved in one go (with a separate Save, "On Sunday"
/// was understood as moved but the loop still said Saturday). A line that
/// says nothing clear changes nothing.
fn answer_core(
    storage: &Storage,
    task_id: &str,
    line: &str,
    p: Proposal,
    now: i64,
    make: impl FnMut(crate::tasks::ExtractedTask, Option<&str>, &str) -> Option<String>,
) -> Answered {
    // Something is missing: the reader is asked, nothing changes yet.
    if p.outcome == "unclear" || p.ask.is_some() {
        return Answered { proposal: p, saved: false, created: Vec::new(), undo_until: None };
    }
    match apply_core(storage, task_id, line, &p, now, make) {
        Some(a) => Answered { proposal: p, saved: true, created: a.created, undo_until: Some(now + UNDO_MS) },
        None => Answered { proposal: p, saved: false, created: Vec::new(), undo_until: None },
    }
}

/// Takes an answer back: the loop, its time and the loops it closed as
/// they were, the loops it made gone, the note it wrote deleted, and the
/// check-in asked again. Returns the deleted note, for the search index.
fn undo_core(storage: &Storage, task_id: &str, now: i64) -> Result<Option<String>, String> {
    let u = storage.checkin_undo_of(task_id).ok_or("Nothing to undo.")?;
    if now - u.at > UNDO_MS {
        return Err("It's too late to undo that.".into());
    }
    let mut before = vec![u.task.clone()];
    before.extend(u.done.iter().cloned());
    storage.restore_tasks(&before);
    for id in &u.created {
        storage.remove_checkin_loop(id);
    }
    if let Some(n) = &u.note {
        storage.delete_jelly_note(n);
    }
    storage.reopen_checkin(task_id, now);
    Ok(u.note)
}

/// The × on the card: asked once more later, then left alone.
pub fn later(storage: &Storage, task_id: &str, now: i64) {
    storage.checkin_put_off(task_id, now);
}

// ---------------------------------------------------------------------
// Commands. All off the main thread: a click never waits on the database
// or the model.

#[tauri::command(async)]
pub fn list_checkins(storage: tauri::State<Storage>) -> Vec<crate::storage::CheckIn> {
    storage.list_checkins()
}

#[tauri::command(async)]
pub fn checkin_happened(app: AppHandle, task_id: String) {
    happened(&app, &app.state::<Storage>(), &task_id);
}

#[tauri::command(async)]
pub fn checkin_understand(app: AppHandle, task_id: String, line: String) -> Result<Proposal, String> {
    if line.trim().is_empty() {
        return Err("Say a few words first.".into());
    }
    understand(&app.state::<Storage>(), &task_id, line.trim(), crate::jobs::now_ms())
}

#[tauri::command(async)]
pub fn checkin_apply(app: AppHandle, task_id: String, line: String, proposal: Proposal) {
    let _ = apply(&app, &app.state::<Storage>(), &task_id, &line, &proposal, crate::jobs::now_ms());
}

/// Reads the reader's line and saves it at once; `checkin_undo` takes it
/// back for a day.
#[tauri::command(async)]
pub fn checkin_answer(app: AppHandle, task_id: String, line: String) -> Result<Answered, String> {
    let line = line.trim();
    if line.is_empty() {
        return Err("Say a few words first.".into());
    }
    let storage = app.state::<Storage>();
    let now = crate::jobs::now_ms();
    let p = understand(&storage, &task_id, line, now)?;
    let answered = answer_core(&storage, &task_id, line, p, now, |extracted, name, quote| {
        crate::tasks::maybe_insert_id(&app, &storage, extracted, None, None, "Smart Jelly", name, quote, Some(now), None)
    });
    if answered.saved {
        let _ = app.emit("tasks-changed", ());
        let _ = app.emit("checkins-changed", ());
    }
    Ok(answered)
}

#[tauri::command(async)]
pub fn checkin_undo(app: AppHandle, task_id: String) -> Result<(), String> {
    let storage = app.state::<Storage>();
    let note = undo_core(&storage, &task_id, crate::jobs::now_ms())?;
    // A deleted note takes its place in the memory index with it, as the
    // Notepad's delete does.
    if let (Some(n), Some(vectors)) = (note, app.try_state::<crate::vector_store::VectorStore>()) {
        let _ = crate::rt::block_on(vectors.replace_questions("note", &n, &[]));
    }
    let _ = app.emit("tasks-changed", ());
    let _ = app.emit("checkins-changed", ());
    Ok(())
}

/// Open Loops' "Did these happen?": every check-in waiting on an answer.
#[tauri::command(async)]
pub fn list_checkins_open(storage: tauri::State<Storage>) -> Vec<crate::storage::CheckIn> {
    storage.list_checkins_open(crate::jobs::now_ms())
}

#[tauri::command(async)]
pub fn checkin_later(app: AppHandle, task_id: String) {
    later(&app.state::<Storage>(), &task_id, crate::jobs::now_ms());
    let _ = app.emit("checkins-changed", ());
}

#[tauri::command(async)]
pub fn list_sweep(storage: tauri::State<Storage>) -> Vec<crate::storage::CheckIn> {
    storage.sweep_checkins(sweep_since(crate::jobs::now_ms()))
}

/// The notch's nudge was tapped: the menu-bar inbox, open on the question,
/// or on the evening sweep's stack.
#[tauri::command]
pub fn open_inbox(app: AppHandle, sweep: Option<bool>) {
    crate::open_popover(&app);
    if sweep == Some(true) {
        let _ = app.emit("checkin-sweep", ());
    }
}


/// Every named prompt in this file, for the registry test.
#[cfg(test)]
pub(crate) fn named_prompts() -> Vec<String> {
    vec![JUDGE_SYSTEM.to_string(), ANSWER_SYSTEM.to_string(), MOMENT_SYSTEM.to_string()]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_readers_own_words_and_real_loops_are_kept() {
        let others = vec![("t2".to_string(), "Enable agents for Sinead".to_string())];
        let line = "Went well. Already gave her agents. She wants a demo on Friday.";
        let v = serde_json::json!({
            "outcome": "happened",
            "moved_to": "friday 10:00",
            "done": [{"id": "L1", "quote": "Already gave her agents"}, {"id": "L9", "quote": "Went well"}],
            "new": [
                {"text": "Demo for Sinead's team", "whose": "mine", "due": "friday", "quote": "a demo on Friday"},
                {"text": "Send her the pricing", "whose": "mine", "due": null, "quote": "I will send the pricing"}
            ],
            "offer": "Draft the demo invite"
        });
        // An offer from the reading is not taken: offers come from next_step.
        let p = check(&v, line, &others, 1_792_500_000_000);
        assert_eq!(p.outcome, "happened");
        // A time only counts when it moved.
        assert!(p.moved_to.is_none());
        // L9 is no loop; the quote of L1 is really in the line.
        assert_eq!(p.done.len(), 1);
        assert_eq!(p.done[0].task_id, "t2");
        // The pricing was never said: dropped.
        assert_eq!(p.new.len(), 1);
        assert!(p.new[0].due_ts.is_some());
        assert_eq!(p.offer, None);
        // Anything else is "unclear".
        let p = check(&serde_json::json!({"outcome": "maybe"}), line, &others, 0);
        assert_eq!(p.outcome, "unclear");
    }

    #[test]
    fn an_event_is_asked_about_once_its_time_has_passed_and_is_not_nagged() {
        let storage = Storage::in_memory_for_tests();
        let now = crate::jobs::now_ms();
        let t = storage.insert_task("Meet Sinead for coffee", None, None, "WhatsApp", Some("Sinead Bhatt"), "[You] Done", Some(now - 3_600_000), Some("kal 11 am"), "high", None);
        let soon = storage.insert_task("Send Manav the code", None, None, "WhatsApp", Some("Manav"), "[You] will send", Some(now + 3_600_000), None, "high", None);
        let found: Vec<String> = storage.checkin_candidates(now).into_iter().map(|c| c.0).collect();
        assert_eq!(found, vec![t.id.clone()], "only what has passed: {found:?}");
        let _ = soon;

        storage.save_checkin_judgement(&t.id, true, "Coffee with Sinead?", "Back from coffee?", "How did coffee with Sinead go?", now - 3_600_000, now);
        assert!(storage.checkin_candidates(now).is_empty(), "judged once for this time");
        assert!(storage.is_checkin_event(&t.id));
        // Not on the card until it is ready to ask.
        assert!(storage.list_checkins().is_empty());
        storage.set_checkin_state(&t.id, "ready");
        assert_eq!(storage.list_checkins().len(), 1);

        // Put off from the card: asked once more later, not used up.
        storage.mark_checkin_asked(&t.id, now);
        storage.checkin_put_off(&t.id, now);
        let row = storage.checkins_in_progress().into_iter().find(|r| r.task_id == t.id).unwrap();
        assert_eq!(row.ask_count, 1);

        // The evening sweep gathers what is still unanswered.
        assert_eq!(storage.sweep_checkins(sweep_since(now)).len(), 1);
        storage.set_checkin_state(&t.id, "answered");
        assert!(storage.sweep_checkins(sweep_since(now)).is_empty());

        // Moved to a new time: judged again for that time.
        storage.set_task_deadline_ts(&t.id, now - 20 * 60_000);
        assert_eq!(storage.checkin_candidates(now).len(), 1);
    }

    fn plain_insert(storage: &Storage) -> impl FnMut(crate::tasks::ExtractedTask, Option<&str>, &str) -> Option<String> + '_ {
        move |e, name, quote| Some(storage.insert_task(&e.description, None, None, "Smart Jelly", name, quote, e.deadline_ts, e.deadline_label.as_deref(), "high", None).id)
    }

    fn proposal(outcome: &str) -> Proposal {
        Proposal { outcome: outcome.into(), moved_to: None, moved_ts: None, done: vec![], new: vec![], offer: None, offer_label: None, offer_id: None, ask: None }
    }

    #[test]
    fn undated_loops_are_judged_once_for_a_moment_and_dated_ones_are_left_alone() {
        let storage = Storage::in_memory_for_tests();
        let now = crate::jobs::now_ms();
        let h = 3_600_000;
        let undated = |d: &str, age: i64| storage.insert_task_at(d, None, None, "WhatsApp", Some("Ayush"), "[Ayush] I'm downstairs", None, None, "high", None, Some(now - age), Some("[Ayush] I'm downstairs")).id;
        let moment = undated("Call Ayush when you are downstairs", 20 * h);
        let meetup = undated("Be there for the meetup after wrapping up work", 30 * h);
        let too_old = undated("Go meet Ayush when he shares the location", 5 * 24 * h);
        let too_new = undated("Send Ayush the photos", 2 * h);
        let reply = undated("Reply to Ayush", 20 * h);
        storage.conn_for_tests().execute("UPDATE tasks SET kind = 'reply' WHERE id = ?1", [&reply]).unwrap();
        let dated = storage.insert_task("Meet Rowan and Ayush on Saturday", None, None, "WhatsApp", Some("Ayush"), "[You] see you Saturday", Some(now - h), Some("saturday"), "high", None);

        let found: Vec<String> = storage.checkin_moment_candidates(now).into_iter().map(|c| c.0).collect();
        assert_eq!(found, vec![moment.clone(), meetup.clone()], "only undated loops between 6 hours and 4 days old");
        let _ = (too_old, too_new);
        assert_eq!(storage.checkin_moment_candidates(now)[0].5, now - 20 * h, "with the time it was said");
        let dated_found: Vec<String> = storage.checkin_candidates(now).into_iter().map(|c| c.0).collect();
        assert_eq!(dated_found, vec![dated.id.clone()], "undated loops never reach the dated judge");

        // Judged once: a moment and an errand both recorded.
        storage.save_moment_judgement(&moment, true, "Called Ayush?", "Called Ayush?", "Did you call Ayush when you were downstairs?", Some(now - 19 * h), now);
        storage.save_moment_judgement(&meetup, false, "", "", "", None, now);
        assert!(storage.checkin_moment_candidates(now).is_empty(), "not judged again");
        assert_eq!(storage.checkin_candidates(now).len(), 1, "and the dated judge still only sees the dated loop");
        assert!(storage.is_checkin_event(&moment) && !storage.is_checkin_event(&meetup));

        // The moment is walked forward like an event, at the moment's time.
        let row = storage.checkins_in_progress().into_iter().find(|r| r.task_id == moment).unwrap();
        assert!(row.moment);
        assert_eq!(row.deadline_ts, now - 19 * h);
        storage.set_checkin_state(&moment, "ready");
        let c = storage.list_checkins().into_iter().find(|c| c.task_id == moment).unwrap();
        assert!(c.moment);
        assert_eq!(c.when, Some(now - 19 * h));
        assert_eq!(c.quote.as_deref(), Some("[Ayush] I'm downstairs"));
        assert_eq!(storage.sweep_checkins(now - 36 * h).len(), 1, "the evening sweep sees it too");

        // Moved to a real time: asked again then, in the same words.
        storage.set_task_deadline(&moment, Some("today 18:00"), Some(now - 20 * 60_000));
        assert!(storage.checkin_candidates(now).iter().any(|c| c.0 == moment));
        assert_eq!(storage.checkin_moment_words(&moment).map(|w| w.0), Some("Called Ayush?".to_string()));
        assert_eq!(storage.checkin_moment_words(&meetup), None);
    }

    #[test]
    fn the_moment_reading_needs_its_words_and_falls_back_to_when_it_was_said() {
        let day = chrono::NaiveDate::from_ymd_opt(2026, 11, 1).unwrap();
        let said = crate::tasks::at_time_ms(day, 10, 0).unwrap();
        let v = serde_json::json!({"moment": true, "at": "today 19:00", "nudge": "Called Ayush?", "back": "", "question": "Did you call Ayush when you were downstairs?"});
        let m = read_moment(&v, said).unwrap();
        assert_eq!(Some(m.at), crate::tasks::at_time_ms(day, 19, 0));
        assert_eq!(m.back, "Called Ayush?", "no back words: the nudge");
        let v = serde_json::json!({"moment": true, "at": "whenever", "nudge": "The meetup?", "back": "Back from the meetup?", "question": "Did the meetup happen?"});
        assert_eq!(read_moment(&v, said).unwrap().at, said);
        assert_eq!(read_moment(&serde_json::json!({"moment": true, "at": "today", "nudge": "", "question": ""}), said), None);
        assert_eq!(read_moment(&serde_json::json!({"moment": false}), said), None);
        assert_eq!(read_moment(&serde_json::Value::Null, said), None);
    }

    #[test]
    fn an_answer_saves_at_once_and_undo_puts_everything_back() {
        let storage = Storage::in_memory_for_tests();
        let now = crate::jobs::now_ms();
        let t = storage.insert_task("Meet Rowan and Ayush on Saturday", None, None, "WhatsApp", Some("Ayush"), "[You] see you Saturday", Some(now - 26 * 3_600_000), Some("saturday"), "high", None);
        let o = storage.insert_task("Send Ayush the photos", None, None, "WhatsApp", Some("Ayush"), "[You] will send", None, None, "high", None);
        storage.save_checkin_judgement(&t.id, true, "Met Rowan and Ayush?", "Back?", "How did it go?", now - 26 * 3_600_000, now);
        storage.mark_checkin_asked(&t.id, now);
        let line = "On Sunday at 6. Sent the photos already. I'll book the table.";
        let mut p = proposal("moved");
        p.moved_to = Some("sunday 18:00".into());
        p.moved_ts = Some(now + 86_400_000);
        p.done = vec![DoneOther { task_id: o.id.clone(), description: o.description.clone(), quote: "Sent the photos already".into() }];
        p.new = vec![NewLoop { text: "Book the table".into(), whose: "mine".into(), due: None, due_ts: None, quote: "I'll book the table".into() }];

        let a = answer_core(&storage, &t.id, line, p, now, plain_insert(&storage));
        assert!(a.saved);
        assert_eq!(a.undo_until, Some(now + UNDO_MS));
        assert_eq!(a.created.len(), 1);
        let moved = storage.get_task(&t.id).unwrap();
        assert_eq!((moved.deadline_label.as_deref(), moved.deadline_ts), (Some("sunday 18:00"), Some(now + 86_400_000)));
        assert_eq!(storage.get_task(&o.id).unwrap().status, "done");
        assert!(storage.get_task(&a.created[0]).is_some());
        assert_eq!(storage.checkin_state(&t.id).as_deref(), Some("answered"));
        let note = storage.checkin_undo_of(&t.id).unwrap().note.expect("the line became a note");
        assert!(storage.jelly_note_created_at(&note).is_some());
        // The answer is serialised flat, as the card reads it.
        let json = serde_json::to_value(&a).unwrap();
        assert_eq!(json["outcome"], "moved");
        assert_eq!(json["saved"], true);

        assert_eq!(undo_core(&storage, &t.id, now + 60_000).unwrap(), Some(note.clone()));
        let back = storage.get_task(&t.id).unwrap();
        assert_eq!((back.deadline_label.as_deref(), back.deadline_ts), (Some("saturday"), Some(now - 26 * 3_600_000)));
        let o2 = storage.get_task(&o.id).unwrap();
        assert_eq!((o2.status.as_str(), o2.completed_by.as_deref()), ("open", None));
        assert!(storage.get_task(&a.created[0]).is_none(), "the loop the answer made is gone");
        assert!(storage.jelly_note_created_at(&note).is_none(), "and its note");
        assert_eq!(storage.checkin_state(&t.id).as_deref(), Some("asked"));
        assert!(undo_core(&storage, &t.id, now + 60_000).is_err(), "undone once");
        // Back at the old time, it is not judged again.
        assert!(storage.checkin_candidates(now).iter().all(|c| c.0 != t.id));
    }

    #[test]
    fn it_happened_can_be_undone_for_a_day_and_several_in_a_row_all_close() {
        let storage = Storage::in_memory_for_tests();
        let now = crate::jobs::now_ms();
        let a = storage.insert_task("Coffee with Sinead", None, None, "WhatsApp", Some("Sinead"), "[You] see you", Some(now - 3_600_000), None, "high", None);
        let b = storage.insert_task("Call with Manav", None, None, "WhatsApp", Some("Manav"), "[You] call at 5", Some(now - 7_200_000), None, "high", None);
        for t in [&a, &b] {
            storage.save_checkin_judgement(&t.id, true, "Done?", "Back?", "How did it go?", t.deadline_ts.unwrap(), now);
            storage.set_checkin_state(&t.id, "ready");
            happened_core(&storage, &t.id, now);
        }
        // The same words close the second one too (the sweep taps several).
        assert_eq!(storage.get_task(&a.id).unwrap().status, "done");
        assert_eq!(storage.get_task(&b.id).unwrap().status, "done");

        assert!(undo_core(&storage, &a.id, now + UNDO_MS + 1).is_err(), "too late after a day");
        assert_eq!(undo_core(&storage, &b.id, now + 3_600_000), Ok(None));
        let back = storage.get_task(&b.id).unwrap();
        assert_eq!((back.status.as_str(), back.completed_by.as_deref(), back.completed_at), ("open", None, None));
        assert_eq!(storage.list_checkins_open(now).iter().map(|c| c.task_id.clone()).collect::<Vec<_>>(), vec![b.id.clone()]);

        // "It's off" from the card is undone the same way.
        apply_core(&storage, &b.id, "", &proposal("off"), now, plain_insert(&storage)).unwrap();
        assert_eq!(storage.get_task(&b.id).unwrap().status, "dismissed");
        undo_core(&storage, &b.id, now).unwrap();
        assert_eq!(storage.get_task(&b.id).unwrap().status, "open");
    }

    #[test]
    fn a_missing_fact_is_asked_not_guessed() {
        // "It got postponed": moved, but to when? The model asks; the
        // question comes through and nothing is saved until it is answered.
        let v = serde_json::json!({"outcome": "moved", "moved_to": null, "done": [], "new": [], "ask": "When is it now?"});
        let p = check(&v, "it got postponed", &[], 1_792_500_000_000);
        assert_eq!(p.ask.as_deref(), Some("When is it now?"));
        let storage = Storage::in_memory_for_tests();
        let now = crate::jobs::now_ms();
        let t = storage.insert_task("Meet Rowan and Ayush on Saturday", None, None, "WhatsApp", Some("Ayush"), "[You] see you Saturday", Some(now - 3_600_000), Some("saturday"), "high", None);
        storage.save_checkin_judgement(&t.id, true, "Met them?", "Back?", "How did it go?", now - 3_600_000, now);
        storage.mark_checkin_asked(&t.id, now);
        let a = answer_core(&storage, &t.id, "it got postponed", p, now, plain_insert(&storage));
        assert!(!a.saved && a.undo_until.is_none());
        let task = storage.get_task(&t.id).unwrap();
        assert_eq!((task.status.as_str(), task.deadline_label.as_deref()), ("open", Some("saturday")), "nothing changed yet");
        assert_eq!(storage.checkin_state(&t.id).as_deref(), Some("asked"));
        // Nothing missing: no question.
        let v = serde_json::json!({"outcome": "happened", "done": [], "new": [], "ask": null});
        assert!(check(&v, "went well", &[], 0).ask.is_none());
    }

    #[test]
    fn an_unclear_line_changes_nothing() {
        let storage = Storage::in_memory_for_tests();
        let now = crate::jobs::now_ms();
        let t = storage.insert_task("Meet Rowan and Ayush on Saturday", None, None, "WhatsApp", Some("Ayush"), "[You] see you Saturday", Some(now - 3_600_000), Some("saturday"), "high", None);
        storage.save_checkin_judgement(&t.id, true, "Met them?", "Back?", "How did it go?", now - 3_600_000, now);
        storage.mark_checkin_asked(&t.id, now);
        let mut p = proposal("unclear");
        p.new = vec![NewLoop { text: "Something".into(), whose: "mine".into(), due: None, due_ts: None, quote: "hmm".into() }];
        let a = answer_core(&storage, &t.id, "hmm", p, now, plain_insert(&storage));
        assert!(!a.saved && a.created.is_empty() && a.undo_until.is_none());
        assert_eq!(storage.checkin_state(&t.id).as_deref(), Some("asked"));
        assert_eq!(storage.get_task(&t.id).unwrap().status, "open");
        assert!(undo_core(&storage, &t.id, now).is_err(), "nothing to undo");
    }

    #[test]
    fn the_open_list_holds_every_check_in_waiting_on_an_answer_newest_first() {
        let storage = Storage::in_memory_for_tests();
        let now = crate::jobs::now_ms();
        let h = 3_600_000;
        let mk = |d: &str, deadline: Option<i64>| storage.insert_task(d, None, None, "WhatsApp", Some("Ayush"), "[Ayush] ok", deadline, None, "high", None).id;
        let ready = mk("Coffee with Sinead", Some(now - 5 * h));
        let asked_moment = mk("Call Ayush when you are downstairs", None);
        let waiting_old = mk("Dentist", Some(now - 2 * h));
        let waiting_new = mk("Lunch with Manav", Some(now - 30 * 60_000));
        let errand = mk("Send the deck", Some(now - 3 * h));
        let closed = mk("Visit Rowan", Some(now - 4 * h));
        storage.save_checkin_judgement(&ready, true, "Coffee?", "Back?", "How was coffee?", now - 5 * h, now);
        storage.set_checkin_state(&ready, "ready");
        storage.save_moment_judgement(&asked_moment, true, "Called Ayush?", "Called Ayush?", "Did you call Ayush?", Some(now - 10 * h), now);
        storage.mark_checkin_asked(&asked_moment, now);
        storage.save_checkin_judgement(&waiting_old, true, "Dentist?", "Back?", "How was it?", now - 2 * h, now);
        storage.save_checkin_judgement(&waiting_new, true, "Lunch?", "Back?", "How was lunch?", now - 30 * 60_000, now);
        storage.save_checkin_judgement(&errand, false, "", "", "", now - 3 * h, now);
        storage.save_checkin_judgement(&closed, true, "Visit?", "Back?", "How was it?", now - 4 * h, now);
        storage.set_checkin_state(&closed, "ready");
        storage.update_task_status(&closed, "done");

        let open = storage.list_checkins_open(now);
        let ids: Vec<&str> = open.iter().map(|c| c.task_id.as_str()).collect();
        assert_eq!(ids, vec![waiting_old.as_str(), ready.as_str(), asked_moment.as_str()]);
        let m = open.iter().find(|c| c.task_id == asked_moment).unwrap();
        assert!(m.moment);
        assert_eq!(m.when, Some(now - 10 * h));
        assert_eq!(m.question, "Did you call Ayush?");
        assert!(!open[0].moment);
    }

    /// The two prompts on real cases.
    /// `JELLYSYNC_LIVE_TESTS=1 cargo test --lib live_checkin_prompts -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn live_checkin_prompts() {
        if !crate::openai::prime_key_from_settings_for_tests() {
            return;
        }
        let judge = |loop_: &str, with: &str| {
            let raw = crate::openai::generate_json(JUDGE_SYSTEM, &format!("LOOP: {loop_}\nWITH: {with}\nFROM: WhatsApp\nSAID: [You] Done\nWHEN: 20 Oct"), "checkin_judge").expect("judge");
            println!("{loop_} -> {raw}");
            serde_json::from_str::<serde_json::Value>(&raw).unwrap()["event"].as_bool().unwrap_or(false)
        };
        assert!(judge("Meet Sinead for coffee at the shared location.", "Sinead Bhatt"));
        assert!(judge("Call with Manav Modi", "Manav Modi"));
        assert!(!judge("Send Manav the discount code", "Manav Modi"));
        assert!(!judge("Enable agents for Sinead Bhatt and update her", "Sinead Bhatt"));

        let storage = Storage::in_memory_for_tests();
        let now = crate::jobs::now_ms();
        let t = storage.insert_task("Meet Sinead for coffee at the shared location.", None, None, "WhatsApp", Some("Sinead Bhatt"), "[You] Done", Some(now - 26 * 3_600_000), None, "high", None);
        let p = understand(&storage, &t.id, "Went well. She wants agents for her team, and a demo on Friday.", now).expect("understand");
        println!("{p:?}");
        assert_eq!(p.outcome, "happened");
        assert!(p.new.iter().any(|n| n.text.to_lowercase().contains("demo") && n.due_ts.is_some()));
        let p = understand(&storage, &t.id, "Nahi ho paya, kal shaam 5 baje milenge", now).expect("understand");
        println!("{p:?}");
        assert_eq!(p.outcome, "moved");
        let want = crate::tasks::at_time_ms(chrono::Local::now().date_naive() + chrono::Duration::days(1), 17, 0);
        assert_eq!(p.moved_ts, want);
    }
}
