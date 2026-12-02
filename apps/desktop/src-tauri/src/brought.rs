//! To-dos from what a person brings.
//!
//! "Find your first to-dos", shown once after onboarding: the person
//! brings a meeting or notes they already have, and Jelly reads it now
//! for what they owe people and what people owe them.
//!
//! * A meeting becomes a row in Meetings, so it is memory too, and its
//!   commitments are read the way a finished call's are
//!   (`meeting_loops`), at once and whatever its age.
//! * Anything else is cut into pieces and read by a prompt of its own,
//!   and kept as memory like any import.
//!
//! Every to-do goes in through `tasks::maybe_insert_id`, so the usual
//! guards, the notice and `tasks-changed` apply. The first to-do that is
//! theirs to do then gets its next step drafted (`task_help`), once.
//!
//! Everything is read from a file the person picked, text they pasted,
//! or an app they allowed on its row: their recent Apple Notes
//! (`notes_read`) and Notion pages (`notion_read`), read only once they
//! press "Find my to-dos". Nothing is sent or changed.

use std::sync::atomic::{AtomicBool, Ordering};

use tauri::{AppHandle, Emitter, Manager};

use crate::deliberation::DeliberationError;
use crate::import::ImportDone;
use crate::meeting_loops::{loop_for, others_on_call, settle, Reader};
use crate::storage::{ImportedMeeting, Storage};
use crate::tasks::ExtractedTask;

/// How far back a brought meeting is still read for to-dos. Older ones
/// stay memory only: a promise from a month ago is rarely still open.
pub(crate) const RECENT_MS: i64 = 14 * 24 * 60 * 60_000;
/// Meetings read from one import, newest first. Each is one model call,
/// and with the person's own AI app a call takes tens of seconds.
pub(crate) const MAX_MEETINGS: usize = 10;
/// Pieces of one text that are read (each up to `PART_CHARS` characters
/// and one model call), for the same reason.
const MAX_PIECES: usize = 8;
/// Model calls in one run, over everything brought: a meeting is one, a
/// piece of notes is one. What is over it waits or is kept as memory only.
const MAX_READS: usize = 24;
/// To-dos made in one run. A first list longer than this is not read.
const MAX_TODOS: usize = 12;
/// To-dos taken from one piece of notes, as from one call.
const PER_PIECE: usize = 8;
/// Shorter than this holds nothing to find.
const MIN_CHARS: usize = 40;
/// A transcript this short is not one; the summary is read instead.
const THIN_TRANSCRIPT: usize = 80;
const MAX_TITLE: usize = 120;
/// How much of a pasted text is shown to judge what it is.
const KIND_CHARS: usize = 3_000;

/// The service a pasted meeting is kept under in Meetings.
const PASTED_SERVICE: &str = "Meeting notes";
/// Held meetings not read yet (a model call failed), as a JSON list of ids.
const WAITING_KEY: &str = "brought_meetings_waiting";
/// The first step drafted for the first to-do found, as `TaskHelp` JSON.
const DRAFT_KEY: &str = "first_todo_draft";

const COULD_NOT_READ: &str = "Jelly couldn't read this just now. Try again in a moment.";
const TOO_LITTLE: &str = "There is not enough here to read. Paste the whole notes or transcript.";
const NOT_KEPT: &str = "Jelly does not read this kind of text. Bring something else.";

/// How a call brought from another app reads, added to the call prompt.
const MEETING_BROUGHT: &str = crate::named_prompt!("brought.meeting_text", "This call was brought in from another app. TRANSCRIPT may carry its own speaker labels in place of `You:` and `Others:`, or be written notes or a summary of the call. USER is the user's name: lines marked with that name, `Me` or `You` are the user's, a sentence that names the user is about the user, and everyone else is `them`. The quote is still the exact words of the text.");

/// Finds the to-dos in notes or other writing a person brought.
const NOTES_SYSTEM: &str = crate::named_prompt!("brought.notes_system", r#"You read notes or other writing a person brought in from another app, and list what is still to be done in it for that person, the user. Input: USER (their name, when known), FROM (what the text is), WRITTEN (the day it is from, when known) and TEXT. List three kinds of thing: what the user means to do or has to do, what someone asked of the user, and what someone else said they would do for the user.

Reply with one JSON object and nothing else:
{"todos": [{"owner": "you|them", "promised": true|false, "title": "...", "contact": "..." or null, "deadline": "..." or null, "quote": "...", "why": "..."}]}
- owner: "you" when the user has to do it, "them" when someone else owes it to the user and the user will wait for it.
- promised: true only when the text shows the user saying they will do it.
- title: a short instruction starting with a verb, at most 10 words, in the text's language.
- contact: who it is owed to or by, as the text names them, or null.
- deadline: the text's exact words for when, or null. Never work out a date.
- quote: the exact words of the text it rests on.
- why: one short sentence.
Include only specific things that are still to be done. Leave out ideas, finished work and general facts, and never invent one. An empty list is often right."#);

/// Says whether pasted text is a meeting.
const KIND_SYSTEM: &str = crate::named_prompt!("brought.kind_system", r#"You are given the start of some text a person pasted. Say what it is. Reply with one JSON object and nothing else: {"kind": "meeting"} when it is a transcript of a meeting or call, or notes or a summary of one, and {"kind": "notes"} for anything else."#);

/// One to-do made.
#[derive(serde::Serialize, Clone, Debug, PartialEq)]
pub struct Found {
    pub task_id: String,
    pub text: String,
    /// Where it was found, for "From …".
    pub from: String,
    /// Someone owes it to the person: their turn.
    pub theirs: bool,
    /// The person said they would do it.
    pub promised: bool,
}

/// What a run made.
#[derive(serde::Serialize, Clone, Debug, Default)]
pub struct Finding {
    pub found: Vec<Found>,
    /// Meetings and notes read.
    pub read: usize,
    /// Those not read: too short, over the limits, or the model failed.
    pub skipped: usize,
    /// How each item went, in order.
    #[serde(skip)]
    outcomes: Vec<Outcome>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Outcome {
    /// Read; this many to-dos came of it.
    Read(usize),
    Skipped,
    /// The model did not answer.
    Failed,
    /// A meeting over the run's limits: it waits for the next run.
    Later,
}

/// One thing to read.
pub(crate) enum Item {
    /// A meeting in Meetings. `label` is what the person called it; None
    /// names it by its title and day.
    Meeting { id: String, label: Option<String> },
    /// Anything else. `keep`: it is not in memory yet. `what` is the word
    /// for it while it is read: "text", "notes" (Apple Notes) or "pages".
    Notes { label: String, title: Option<String>, text: String, when: Option<i64>, keep: bool, what: &'static str },
}

/// One to-do the model found in notes, once checked against the text.
#[derive(Debug, PartialEq)]
struct NoteTodo {
    yours: bool,
    promised: bool,
    title: String,
    contact: Option<String>,
    deadline: Option<String>,
    quote: String,
    why: String,
}

type Model<'a> = &'a dyn Fn(&str) -> Result<String, DeliberationError>;

/// What the finder asks of the app: the model, and the insert that
/// tells the person. A test gives its own.
pub(crate) struct Ways<'a> {
    /// A call's commitments (`meeting_loops::read`).
    pub meeting: Reader<'a>,
    /// The to-dos in one piece of notes, given the whole prompt.
    pub notes: Model<'a>,
    /// What pasted text is, given its start.
    pub kind: Model<'a>,
    /// (the task, the app it is from, its title, its evidence, when it is from)
    #[allow(clippy::type_complexity)]
    pub insert: &'a dyn Fn(ExtractedTask, &str, Option<&str>, &str, Option<i64>) -> Option<String>,
    /// (items read so far, of how many, what they all are: "meetings",
    /// "notes", "pages", "text", or "mixed")
    pub progress: &'a dyn Fn(usize, usize, &'static str),
    pub own_name: String,
}

fn squash(t: &str) -> String {
    t.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase()
}

fn day(ms: i64) -> String {
    chrono::DateTime::from_timestamp_millis(ms).map(|t| t.with_timezone(&chrono::Local).format("%-d %B").to_string()).unwrap_or_default()
}

/// The model's answer for one piece of notes, kept only where it holds:
/// a known owner, a real title, and a quote that is in the piece. A
/// deadline stands only when its words are in the piece, and a contact
/// only when the piece names them.
fn parse_notes(raw: &str, piece: &str) -> Vec<NoteTodo> {
    let json = match (raw.find('{'), raw.rfind('}')) {
        (Some(a), Some(b)) if b > a => &raw[a..=b],
        _ => return Vec::new(),
    };
    let Ok(v) = serde_json::from_str::<serde_json::Value>(json) else { return Vec::new() };
    let (text, lower) = (squash(piece), piece.to_lowercase());
    let s = |x: &serde_json::Value, k: &str| {
        x.get(k).and_then(|v| v.as_str()).map(str::trim).filter(|t| !t.is_empty() && !t.eq_ignore_ascii_case("null")).map(str::to_string)
    };
    let mut out: Vec<NoteTodo> = Vec::new();
    for item in v.get("todos").and_then(|t| t.as_array()).into_iter().flatten() {
        let yours = match s(item, "owner").map(|o| o.to_lowercase()).as_deref() {
            Some("you") => true,
            Some("them") => false,
            _ => continue,
        };
        let (Some(title), Some(quote)) = (s(item, "title"), s(item, "quote")) else { continue };
        let title: String = crate::openai::plain_dashes(&title).chars().take(MAX_TITLE).collect();
        if title.chars().count() < 4 || quote.chars().count() < 6 || !text.contains(&squash(&quote)) {
            continue;
        }
        if out.iter().any(|t| Storage::descriptions_are_similar(&t.title, &title)) {
            continue;
        }
        out.push(NoteTodo {
            yours,
            promised: yours && item.get("promised").and_then(|p| p.as_bool()).unwrap_or(false),
            title,
            contact: s(item, "contact").filter(|c| lower.contains(&c.to_lowercase())),
            deadline: s(item, "deadline").filter(|d| lower.contains(&d.to_lowercase())),
            quote,
            why: s(item, "why").map(|w| crate::openai::plain_dashes(&w)).unwrap_or_default(),
        });
        if out.len() == PER_PIECE {
            break;
        }
    }
    out
}

/// What the model said pasted text is. Anything but a clear "meeting" is notes.
fn parse_kind(raw: &str) -> &'static str {
    let said = serde_json::from_str::<serde_json::Value>(raw.trim()).ok().and_then(|v| v.get("kind").and_then(|k| k.as_str()).map(str::to_lowercase));
    if said.as_deref() == Some("meeting") { "meeting" } else { "notes" }
}

fn notes_prompt(own_name: &str, label: &str, when: Option<i64>, piece: &str) -> String {
    let user = if own_name.trim().is_empty() { "(not known)" } else { own_name.trim() };
    let written = when
        .and_then(chrono::DateTime::from_timestamp_millis)
        .map(|t| t.with_timezone(&chrono::Local).format("%A %-d %B %Y").to_string())
        .unwrap_or_else(|| "(not known)".into());
    format!("USER: {user}\nFROM: {label}\nWRITTEN: {written}\n\nTEXT:\n{piece}")
}

/// Text a person brought, as the item to read. A meeting is added to
/// Meetings here (held, so the five-minute pass leaves it to this run).
/// `kind` is "meeting" or "notes"; anything else asks the model which.
pub(crate) fn bring_text(storage: &Storage, ways: &Ways, text: &str, label: &str, when: Option<i64>, kind: Option<&str>, now: i64) -> Result<Item, String> {
    let label = label.trim();
    if text.trim().chars().count() < MIN_CHARS {
        return Err(TOO_LITTLE.into());
    }
    if crate::import::never_read_brought(label, text) {
        return Err(NOT_KEPT.into());
    }
    let text = crate::import::clean_brought(text);
    let kind = match kind {
        Some("meeting") => "meeting",
        Some("notes") => "notes",
        _ => {
            let head: String = text.chars().take(KIND_CHARS).collect();
            let raw = (ways.kind)(&head).map_err(|e| {
                println!("[brought] could not tell what the text is: {}", e.0);
                COULD_NOT_READ.to_string()
            })?;
            parse_kind(&raw)
        }
    };
    if kind == "notes" {
        return Ok(Item::Notes { label: label.to_string(), title: None, text, when, keep: true, what: "text" });
    }
    let at = when.unwrap_or(now);
    let id = storage
        .brought_meeting_with_text(PASTED_SERVICE, &text)
        .or_else(|| storage.add_imported_meeting_as(&ImportedMeeting { service: PASTED_SERVICE.into(), title: label.to_string(), started_at: at, ended_at: at, summary: String::new(), transcript: text, people: Vec::new() }, now, true))
        .ok_or_else(|| COULD_NOT_READ.to_string())?;
    Ok(Item::Meeting { id, label: Some(label.to_string()) })
}

/// Reads each item and makes its to-dos. Fails only when nothing could
/// be read because the model did not answer.
pub(crate) fn find(storage: &Storage, ways: &Ways, items: &[Item], now: i64) -> Result<Finding, String> {
    let mut out = Finding::default();
    let mut reads_left = MAX_READS;
    let what = what_they_are(items);
    for (i, item) in items.iter().enumerate() {
        (ways.progress)(i, items.len(), what);
        let before = out.found.len();
        let outcome = match item {
            // A meeting that is not read now waits for the next run.
            Item::Meeting { .. } if before >= MAX_TODOS || reads_left == 0 => Outcome::Later,
            Item::Meeting { id, label } => {
                reads_left -= 1;
                read_meeting(storage, ways, id, label.as_deref(), now, &mut out)
            }
            Item::Notes { label, title, text, when, keep, .. } => read_notes(storage, ways, label, title.as_deref(), text, *when, *keep, now, &mut reads_left, &mut out),
        };
        let outcome = if outcome == Outcome::Read(0) { Outcome::Read(out.found.len() - before) } else { outcome };
        match outcome {
            Outcome::Read(_) => out.read += 1,
            _ => out.skipped += 1,
        }
        out.outcomes.push(outcome);
    }
    (ways.progress)(items.len(), items.len(), what);
    println!("[brought] {} read, {} skipped, {} to-do(s)", out.read, out.skipped, out.found.len());
    if out.read == 0 && out.outcomes.contains(&Outcome::Failed) {
        return Err(COULD_NOT_READ.into());
    }
    Ok(out)
}

/// The one word for everything in a run, for its heading while it reads.
fn what_they_are(items: &[Item]) -> &'static str {
    let of = |i: &Item| match i {
        Item::Meeting { .. } => "meetings",
        Item::Notes { what, .. } => *what,
    };
    match items.first().map(of) {
        Some(first) if items.iter().all(|i| of(i) == first) => first,
        _ => "mixed",
    }
}

fn read_meeting(storage: &Storage, ways: &Ways, id: &str, label: Option<&str>, now: i64, out: &mut Finding) -> Outcome {
    let Some((mut m, summary)) = storage.brought_meeting(id) else { return Outcome::Skipped };
    // Many exports carry a summary and no transcript: that is read.
    let from_summary = m.transcript.trim().chars().count() <= THIN_TRANSCRIPT && !summary.trim().is_empty();
    if from_summary {
        m.transcript = summary;
    }
    if m.transcript.trim().chars().count() < MIN_CHARS {
        storage.mark_meeting_commitments_scanned(id, now);
        return Outcome::Skipped;
    }
    let label = label.map(str::to_string).unwrap_or_else(|| format!("{}, {}", m.title.clone().filter(|t| !t.trim().is_empty()).unwrap_or_else(|| m.service.clone()), day(m.ended_at)));
    let from = if from_summary { format!("the summary of {label}") } else { label };
    let roster = others_on_call(&m.participants, &ways.own_name, None);
    let found = match crate::meeting_loops::read(&m, &roster, ways.meeting) {
        Ok(found) => found,
        Err(e) => {
            println!("[brought] could not read meeting {id}: {}", e.0);
            return Outcome::Failed;
        }
    };
    for c in &found {
        if out.found.len() >= MAX_TODOS {
            break;
        }
        let (extracted, title, snippet) = loop_for(&m, c, Some(&format!("From {from}.")));
        // The moment the meeting ended, as for a call Jelly heard: only
        // what came after it can close the loop.
        if let Some(task_id) = (ways.insert)(extracted, &m.service, title.as_deref(), &snippet, Some(m.ended_at)) {
            settle(storage, &task_id, c);
            out.found.push(Found { task_id, text: c.description.clone(), from: from.clone(), theirs: !c.yours, promised: c.yours });
        }
    }
    storage.mark_meeting_commitments_scanned(id, now);
    Outcome::Read(0)
}

#[allow(clippy::too_many_arguments)]
fn read_notes(storage: &Storage, ways: &Ways, label: &str, title: Option<&str>, text: &str, when: Option<i64>, keep: bool, now: i64, reads_left: &mut usize, out: &mut Finding) -> Outcome {
    if text.trim().chars().count() < MIN_CHARS || crate::import::never_read_brought(title.unwrap_or(label), text) {
        return Outcome::Skipped;
    }
    if keep {
        crate::import::keep_brought(storage, label, title.unwrap_or(label), text);
    }
    // Kept as memory above either way; past the limits it is not read.
    if *reads_left == 0 || out.found.len() >= MAX_TODOS {
        return Outcome::Skipped;
    }
    let (mut answered, mut failed) = (false, false);
    for piece in crate::storage::split_parts(text).into_iter().take(MAX_PIECES) {
        if *reads_left == 0 || out.found.len() >= MAX_TODOS {
            break;
        }
        *reads_left -= 1;
        let raw = match (ways.notes)(&notes_prompt(&ways.own_name, label, when, &piece)) {
            Ok(raw) => raw,
            Err(e) => {
                println!("[brought] could not read a piece of {label}: {}", e.0);
                failed = true;
                continue;
            }
        };
        answered = true;
        for t in parse_notes(&raw, &piece) {
            if out.found.len() >= MAX_TODOS {
                break;
            }
            let why = t.why.trim().trim_end_matches('.');
            let extracted = ExtractedTask {
                description: t.title.clone(),
                // A day said in the notes counts from the day they were written.
                deadline_ts: t.deadline.as_deref().and_then(|d| crate::tasks::parse_deadline_label(d, when.unwrap_or(now))),
                deadline_label: t.deadline.clone(),
                confidence: "medium".to_string(),
                reasoning: Some(if why.is_empty() { format!("From {label}.") } else { format!("{why}. From {label}.") }),
                source_line: Some(t.quote.clone()),
            };
            let snippet = crate::meeting_loops::context_around(&piece, &t.quote);
            let Some(task_id) = (ways.insert)(extracted, label, title, &snippet, when) else { continue };
            storage.set_task_origin(&task_id, "brought");
            let kind = if t.yours { "task" } else { "followup" };
            match t.contact.as_deref() {
                Some(contact) => storage.set_task_contact_and_kind(&task_id, contact, kind),
                None => storage.set_task_kind(&task_id, kind),
            }
            out.found.push(Found { task_id, text: t.title, from: label.to_string(), theirs: !t.yours, promised: t.promised });
        }
    }
    if !answered && failed { Outcome::Failed } else { Outcome::Read(0) }
}

// ---- Held meetings ---------------------------------------------------------------

fn waiting(storage: &Storage) -> Vec<String> {
    serde_json::from_str(&storage.get_string_setting(WAITING_KEY, "[]")).unwrap_or_default()
}

fn set_waiting(storage: &Storage, ids: &[String]) {
    storage.set_string_setting(WAITING_KEY, &serde_json::to_string(ids).unwrap_or_else(|_| "[]".into()));
}

/// At launch: meetings held by a run that never finished go back to the
/// five-minute pass, which reads the recent ones as it always has.
pub fn release_waiting(storage: &Storage) {
    let ids = waiting(storage);
    if ids.is_empty() {
        return;
    }
    storage.release_meetings(&ids);
    set_waiting(storage, &[]);
    println!("[brought] {} held meeting(s) handed back unread", ids.len());
}

/// `find`, with the held meetings kept track of: one whose read failed
/// waits for the next run, and is read then.
fn find_held(storage: &Storage, ways: &Ways, mut items: Vec<Item>, now: i64) -> Result<Finding, String> {
    let mut held = waiting(storage);
    for id in &held {
        if !items.iter().any(|i| matches!(i, Item::Meeting { id: other, .. } if other == id)) {
            items.push(Item::Meeting { id: id.clone(), label: None });
        }
    }
    for item in &items {
        if let Item::Meeting { id, .. } = item {
            if !held.contains(id) {
                held.push(id.clone());
            }
        }
    }
    set_waiting(storage, &held);
    let result = find(storage, ways, &items, now);
    let still: Vec<String> = match &result {
        Ok(f) => items.iter().zip(&f.outcomes).filter_map(|(i, o)| match (i, o) { (Item::Meeting { id, .. }, Outcome::Failed | Outcome::Later) => Some(id.clone()), _ => None }).collect(),
        Err(_) => held,
    };
    set_waiting(storage, &still);
    result
}

// ---- The first step, drafted ---------------------------------------------------

/// "Not now" was pressed: no draft is started, and one in flight is dropped.
static STOPPED: AtomicBool = AtomicBool::new(false);

/// The first to-do that is theirs to do, with its next step drafted and
/// kept. One to-do only; a failure leaves it as it is. Returns its id
/// and whether a draft was kept.
fn draft_first(finding: &Finding, stopped: &dyn Fn() -> bool, help: &dyn Fn(&str) -> Result<crate::task_help::TaskHelp, String>, keep: &dyn Fn(&crate::task_help::TaskHelp)) -> Option<(String, bool)> {
    let first = finding.found.iter().find(|f| !f.theirs)?;
    if stopped() {
        return Some((first.task_id.clone(), false));
    }
    match help(&first.task_id) {
        Ok(h) if !stopped() => {
            keep(&h);
            Some((first.task_id.clone(), true))
        }
        Ok(_) => Some((first.task_id.clone(), false)),
        Err(e) => {
            println!("[brought] the first step was not drafted: {e}");
            Some((first.task_id.clone(), false))
        }
    }
}

#[derive(serde::Serialize, Clone)]
struct DraftNews {
    task_id: String,
    ready: bool,
}

/// Drafts off the calling thread and says how it went (`first-todo-draft`).
/// `task_help` is work the person waits for, so with their own AI app it
/// goes ahead of background work.
fn draft_in_background(app: &AppHandle, finding: &Finding) {
    if !finding.found.iter().any(|f| !f.theirs) {
        return;
    }
    let (app, finding) = (app.clone(), finding.clone());
    std::thread::spawn(move || {
        let storage = app.state::<Storage>();
        let vectors = app.state::<crate::vector_store::VectorStore>();
        let news = draft_first(
            &finding,
            &|| STOPPED.load(Ordering::SeqCst),
            &|id| crate::task_help::help_with(&storage, &vectors, id),
            &|h| storage.set_string_setting(DRAFT_KEY, &serde_json::to_string(h).unwrap_or_default()),
        );
        if let Some((task_id, ready)) = news {
            let _ = app.emit("first-todo-draft", DraftNews { task_id, ready });
        }
    });
}

// ---- Commands --------------------------------------------------------------------

/// Whether anything can think, or the plain sentence saying what to do.
fn can_think(available: bool) -> Result<(), String> {
    if available { Ok(()) } else { Err(crate::own_ai::or_add_ai("Sign in to Smart Jelly, then try again.").to_string()) }
}

#[derive(serde::Serialize, Clone)]
struct Progress {
    read: usize,
    of: usize,
    /// "meetings", "notes", "pages", "text" or "mixed".
    what: &'static str,
}

/// Runs `work` with the app's own model and the insert that tells the person.
fn with_app<T>(app: &AppHandle, work: impl FnOnce(&Storage, &Ways) -> T) -> T {
    let storage = app.state::<Storage>();
    let own_name = crate::notch::user_first_name(&storage);
    let name = own_name.clone();
    let ways = Ways {
        meeting: &|text, roster, service| crate::deliberation::meeting_commitments_brought(MEETING_BROUGHT, &name, text, roster, service),
        notes: &|prompt| crate::deliberation::note_todos(NOTES_SYSTEM, prompt),
        kind: &|head| crate::deliberation::note_todos(KIND_SYSTEM, head),
        insert: &|extracted, from, title, snippet, when| crate::tasks::maybe_insert_id(app, &storage, extracted, None, None, from, title, snippet, when, None),
        progress: &|read, of, what| {
            let _ = app.emit("brought-progress", Progress { read, of, what });
        },
        own_name,
    };
    work(&storage, &ways)
}

fn find_todos_in_text_now(app: &AppHandle, text: &str, label: &str, when_ms: Option<i64>, kind: Option<&str>) -> Result<Finding, String> {
    can_think(crate::openai::is_available())?;
    STOPPED.store(false, Ordering::SeqCst);
    let now = crate::jobs::now_ms();
    let finding = with_app(app, |storage, ways| {
        let item = bring_text(storage, ways, text, label, when_ms, kind, now)?;
        find_held(storage, ways, vec![item], now)
    })?;
    let _ = app.emit("meeting-notes-changed", ());
    crate::import::learn(app.clone());
    draft_in_background(app, &finding);
    Ok(finding)
}

/// Finds the to-dos in text a person brought. `label` is what they read
/// as its source ("Pricing call, Monday"), `when_ms` the day it is from,
/// `kind` "meeting" or "notes" (left out, the model says which). Reports
/// `brought-progress` as it reads, and `first-todo-draft` once the first
/// to-do's next step is drafted. Off the runtime's threads, as
/// `help_with_task` is: the model calls take a while.
#[tauri::command]
pub async fn find_todos_in_text(app: AppHandle, text: String, label: String, when_ms: Option<i64>, kind: Option<String>) -> Result<Finding, String> {
    tauri::async_runtime::spawn_blocking(move || find_todos_in_text_now(&app, &text, &label, when_ms, kind.as_deref()))
        .await
        .map_err(|e| {
            println!("[brought] the text could not be read: {e}");
            COULD_NOT_READ.to_string()
        })?
}

/// One thing added in "Find your first to-dos": a meeting notes CSV
/// ("meetings_csv") or a dictation history ZIP ("dictation_zip") by `path`, pasted `text`,
/// or an app the person allowed: "notion", "notes" (Apple Notes).
#[derive(serde::Deserialize)]
pub struct Source {
    pub kind: String,
    pub path: Option<String>,
    pub text: Option<String>,
}

/// What "Find my to-dos" made, with each import's finish text.
#[derive(serde::Serialize)]
pub struct FirstTodos {
    #[serde(flatten)]
    pub finding: Finding,
    pub imports: Vec<ImportDone>,
    /// The apps that could not be read, each with the sentence for its row.
    pub troubles: Vec<Trouble>,
}

#[derive(serde::Serialize, Debug, PartialEq)]
pub struct Trouble {
    pub kind: String,
    pub said: String,
}

/// The order things are read in, whatever order they were added in:
/// meetings, then Notion, then Apple Notes, as the rows are. What is over
/// the run's limits is the end of the list.
fn rank(kind: &str) -> usize {
    match kind {
        "notion" => 1,
        "notes" => 2,
        _ => 0,
    }
}

/// "28 Nov", for a note's label.
fn short_day(ms: i64) -> String {
    chrono::DateTime::from_timestamp_millis(ms).map(|t| t.with_timezone(&chrono::Local).format("%-d %b").to_string()).unwrap_or_default()
}

/// Apple Notes as things to read: "Budget, 28 Nov", from the day each
/// was last changed. Not in memory yet, so each is kept.
pub(crate) fn note_items(notes: Vec<crate::notes_read::Note>) -> Vec<Item> {
    notes.into_iter().map(|n| Item::Notes { label: format!("{}, {}", n.title, short_day(n.when)), title: Some(n.title), text: n.text, when: Some(n.when), keep: true, what: "notes" }).collect()
}

/// Notion pages as things to read: "Launch plan, Notion".
pub(crate) fn page_items(pages: Vec<crate::notion_read::Page>) -> Vec<Item> {
    pages.into_iter().map(|p| Item::Notes { label: format!("{}, Notion", p.title), title: Some(p.title), text: crate::import::clean_brought(&p.text), when: Some(p.when), keep: true, what: "pages" }).collect()
}

/// The finish text for an app that was read, before its to-dos are counted.
fn read_done(count: usize, one: &str, many: &str, from: &str) -> ImportDone {
    ImportDone {
        lead: format!("Jelly read {count} {} from {from}.", if count == 1 { one } else { many }),
        rows: vec![crate::import::ImportRow { label: many[..1].to_uppercase() + &many[1..], desc: "From the last two weeks, kept as memory.".into(), count: count as i64 }],
        note: String::new(),
    }
}

fn find_first_todos_now(app: &AppHandle, sources: &[Source]) -> Result<FirstTodos, String> {
    can_think(crate::openai::is_available())?;
    STOPPED.store(false, Ordering::SeqCst);
    let now = crate::jobs::now_ms();
    let (finding, imports, troubles): (Finding, Vec<ImportDone>, Vec<Trouble>) = with_app(app, |storage, ways| {
        let mut items: Vec<Item> = Vec::new();
        // (the import's finish text, its items, what its to-dos row says)
        let mut imports: Vec<(ImportDone, std::ops::Range<usize>, &str)> = Vec::new();
        let mut troubles: Vec<Trouble> = Vec::new();
        let mut sources: Vec<&Source> = sources.iter().collect();
        sources.sort_by_key(|s| rank(&s.kind));
        for s in sources {
            let start = items.len();
            match (s.kind.as_str(), s.path.as_deref(), s.text.as_deref()) {
                ("meetings_csv", Some(path), _) => {
                    let (done, held) = crate::import::bring_meetings_csv(storage, path, now - RECENT_MS, MAX_MEETINGS)?;
                    items.extend(held.into_iter().map(|id| Item::Meeting { id, label: None }));
                    imports.push((done, start..items.len(), "Found in your meetings from the last two weeks."));
                }
                ("dictation_zip", Some(path), _) => {
                    let (done, files) = crate::import::bring_dictation_zip(storage, path)?;
                    items.extend(files.into_iter().map(|(name, text)| Item::Notes { label: crate::import::DICTATION_SOURCE.into(), title: Some(name), text, when: None, keep: false, what: "text" }));
                    imports.push((done, start..items.len(), "Found in what you dictated."));
                }
                ("text", _, Some(text)) => items.push(bring_text(storage, ways, text, "Notes you pasted", None, None, now)?),
                // An app that cannot be read says so on its row; the rest is still read.
                ("notion", _, _) => match crate::notion_read::read(storage, now) {
                    Ok(pages) if pages.is_empty() => troubles.push(Trouble { kind: "notion".into(), said: crate::notion_read::NONE_RECENT.into() }),
                    Ok(pages) => {
                        let done = read_done(pages.len(), "page", "pages", "Notion");
                        items.extend(page_items(pages));
                        imports.push((done, start..items.len(), "Found in your Notion pages from the last two weeks."));
                    }
                    Err(said) => troubles.push(Trouble { kind: "notion".into(), said: said.into() }),
                },
                ("notes", _, _) => match crate::notes_read::read(storage, now) {
                    Ok(notes) if notes.is_empty() => troubles.push(Trouble { kind: "notes".into(), said: crate::notes_read::NONE_RECENT.into() }),
                    Ok(notes) => {
                        let done = read_done(notes.len(), "note", "notes", "Apple Notes");
                        items.extend(note_items(notes));
                        imports.push((done, start..items.len(), "Found in your notes from the last two weeks."));
                    }
                    Err(said) => troubles.push(Trouble { kind: "notes".into(), said: said.into() }),
                },
                _ => return Err("Jelly cannot read that kind of file yet.".to_string()),
            }
        }
        // Nothing to read: the rows say why, and no model is asked.
        if items.is_empty() && !troubles.is_empty() {
            return Ok((Finding::default(), Vec::new(), troubles));
        }
        let finding = find_held(storage, ways, items, now)?;
        let imports: Vec<ImportDone> = imports
            .into_iter()
            .map(|(done, range, desc)| {
                let found: usize = finding.outcomes.get(range).unwrap_or(&[]).iter().map(|o| if let Outcome::Read(n) = o { *n } else { 0 }).sum();
                crate::import::with_todos(done, found, desc)
            })
            .collect();
        Ok::<_, String>((finding, imports, troubles))
    })?;
    for done in &imports {
        println!("[brought] {} {}", done.lead, done.note);
    }
    let _ = app.emit("meeting-notes-changed", ());
    crate::import::learn(app.clone());
    draft_in_background(app, &finding);
    Ok(FirstTodos { finding, imports, troubles })
}

/// "Find my to-dos": everything the person added, read in one run.
#[tauri::command]
pub async fn find_first_todos(app: AppHandle, sources: Vec<Source>) -> Result<FirstTodos, String> {
    tauri::async_runtime::spawn_blocking(move || find_first_todos_now(&app, &sources)).await.map_err(|e| {
        println!("[brought] the run could not finish: {e}");
        COULD_NOT_READ.to_string()
    })?
}

/// The pop-up is on screen (or gone): while it is, it shows what was
/// found itself, so the first to-do does not also open the inbox.
#[tauri::command(async)]
pub fn first_todos_on_screen(on: bool) {
    crate::first_loop::hold(on);
}

/// "Not now": the first step is not drafted.
#[tauri::command(async)]
pub fn first_todos_stop() {
    STOPPED.store(true, Ordering::SeqCst);
}

/// The first step drafted for the first to-do, for its pane in Tasks.
#[tauri::command(async)]
pub fn first_todo_draft(storage: tauri::State<'_, Storage>) -> Option<crate::task_help::TaskHelp> {
    serde_json::from_str(&storage.get_string_setting(DRAFT_KEY, "")).ok()
}

/// Every named prompt in this file, for the registry test.
#[cfg(test)]
pub(crate) fn named_prompts() -> Vec<String> {
    vec![MEETING_BROUGHT.to_string(), NOTES_SYSTEM.to_string(), KIND_SYSTEM.to_string()]
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};

    const DAY: i64 = 24 * 60 * 60_000;

    const CALL: &str = "Me: Okay, the dates look fine to me.\n\
        Kenji: So where are we on the rollback side?\n\
        Me: It's drafted. I'll send you the rollback checklist tomorrow.\n\
        Kenji: Fair. I'll find out who can take the Saturday shift.\n";

    const CALL_REPLY: &str = r#"{"commitments": [
        {"owner": "you", "description": "Send Kenji the rollback checklist", "contact": "Kenji", "deadline": "tomorrow", "due": "tomorrow", "quote": "I'll send you the rollback checklist tomorrow."},
        {"owner": "them", "description": "Kenji to find cover for the Saturday shift", "contact": "Kenji", "deadline": null, "due": null, "quote": "I'll find out who can take the Saturday shift."}
    ]}"#;

    /// The finder with a scripted model and the guarded insert of
    /// `maybe_insert_id` (there is no app in a test to tell).
    struct Fake<'a> {
        storage: &'a Storage,
        meeting: Box<dyn Fn(&str) -> Result<String, DeliberationError> + 'a>,
        notes: Box<dyn Fn(&str) -> Result<String, DeliberationError> + 'a>,
        kind: &'static str,
        progress: RefCell<Vec<(usize, usize, &'static str)>>,
    }

    impl<'a> Fake<'a> {
        fn new(storage: &'a Storage) -> Self {
            Fake { storage, meeting: Box::new(|_| Ok(CALL_REPLY.to_string())), notes: Box::new(|_| Ok(r#"{"todos":[]}"#.to_string())), kind: "notes", progress: RefCell::new(Vec::new()) }
        }

        fn run<T>(&self, work: impl FnOnce(&Ways) -> T) -> T {
            let ways = Ways {
                meeting: &|text, _, _| (self.meeting)(text),
                notes: &|prompt| (self.notes)(prompt),
                kind: &|_| Ok(format!(r#"{{"kind":"{}"}}"#, self.kind)),
                insert: &|extracted, from, title, snippet, when| crate::tasks::insert_guarded(self.storage, extracted, None, None, from, title, snippet, when, None).map(|(id, _)| id),
                progress: &|read, of, what| self.progress.borrow_mut().push((read, of, what)),
                own_name: "Nishant".into(),
            };
            work(&ways)
        }

        fn paste(&self, text: &str, label: &str, when: Option<i64>, kind: Option<&str>, now: i64) -> Result<Finding, String> {
            self.run(|ways| {
                let item = bring_text(self.storage, ways, text, label, when, kind, now)?;
                find_held(self.storage, ways, vec![item], now)
            })
        }
    }

    fn local_day(ms: i64) -> chrono::NaiveDate {
        chrono::DateTime::from_timestamp_millis(ms).unwrap().with_timezone(&chrono::Local).date_naive()
    }

    fn csv_file(rows: &[(&str, i64, &str, &str)]) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("jelly-brought-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut w = csv::Writer::from_path(dir.join("meetings.csv")).unwrap();
        w.write_record(["Title", "Created At", "Attendees", "Summary", "Transcript"]).unwrap();
        for (title, at, summary, transcript) in rows {
            let when = chrono::DateTime::from_timestamp_millis(*at).unwrap().to_rfc3339();
            w.write_record([*title, when.as_str(), "Kenji Watanabe", *summary, *transcript]).unwrap();
        }
        w.flush().unwrap();
        dir.join("meetings.csv")
    }

    #[test]
    fn a_pasted_meeting_is_kept_in_meetings_and_read_both_ways_from_its_own_day() {
        let s = Storage::in_memory_for_tests();
        let fake = Fake::new(&s);
        let now = crate::jobs::now_ms();
        let held_on = now - 10 * DAY;
        let got = fake.paste(CALL, "Pricing call, Monday", Some(held_on), Some("meeting"), now).unwrap();
        assert_eq!((got.read, got.skipped, got.found.len()), (1, 0, 2));

        // It is a meeting now, read already, so the five-minute pass leaves it.
        let id = s.brought_meeting_with_text(PASTED_SERVICE, CALL.trim()).expect("a row in Meetings");
        let (m, _) = s.brought_meeting(&id).unwrap();
        assert_eq!((m.title.as_deref(), m.ended_at), (Some("Pricing call, Monday"), held_on));
        assert!(s.meetings_needing_commitments(0, now, 10).is_empty());

        let (mine, theirs) = (&got.found[0], &got.found[1]);
        assert!(!mine.theirs && mine.promised && theirs.theirs && !theirs.promised);
        assert_eq!(mine.from, "Pricing call, Monday");
        let (a, b) = (s.get_task(&mine.task_id).unwrap(), s.get_task(&theirs.task_id).unwrap());
        assert_eq!((a.kind.as_str(), b.kind.as_str()), ("task", "followup"));
        assert_eq!(a.source_line.as_deref(), Some("I'll send you the rollback checklist tomorrow."));
        assert_eq!(b.source_line.as_deref(), Some("I'll find out who can take the Saturday shift."));
        assert_eq!(a.contact.as_deref(), Some("Kenji"));
        assert_eq!(a.reasoning.as_deref(), Some("You agreed to this. From Pricing call, Monday."));
        assert_eq!(a.source_app_name, PASTED_SERVICE);
        // "tomorrow" is the day after the meeting, not the day after today.
        assert_eq!(local_day(a.deadline_ts.expect("a deadline")), local_day(held_on) + chrono::Days::new(1));
        assert_eq!(*fake.progress.borrow(), vec![(0, 1, "meetings"), (1, 1, "meetings")]);
        assert!(waiting(&s).is_empty());
    }

    #[test]
    fn the_model_says_whether_pasted_text_is_a_meeting() {
        let s = Storage::in_memory_for_tests();
        let mut fake = Fake::new(&s);
        let now = crate::jobs::now_ms();
        fake.kind = "meeting";
        fake.run(|ways| assert!(matches!(bring_text(&s, ways, CALL, "Notes you pasted", None, None, now), Ok(Item::Meeting { .. }))));
        fake.kind = "notes";
        fake.run(|ways| assert!(matches!(bring_text(&s, ways, "Remember to renew the passport before the trip in March.", "Notes you pasted", None, None, now), Ok(Item::Notes { keep: true, .. }))));
        assert_eq!(parse_kind("not json"), "notes");
        fake.run(|ways| assert_eq!(bring_text(&s, ways, "too short", "Notes you pasted", None, None, now).err().as_deref(), Some(TOO_LITTLE)));
    }

    #[test]
    fn an_imported_meeting_from_ten_days_ago_is_read_and_one_from_thirty_is_not() {
        let s = Storage::in_memory_for_tests();
        let fake = Fake::new(&s);
        let now = crate::jobs::now_ms();
        let path = csv_file(&[("Old plan", now - 30 * DAY, "", CALL), ("Launch plan", now - 10 * DAY, "", CALL)]);
        let (done, held) = crate::import::bring_meetings_csv(&s, path.to_str().unwrap(), now - RECENT_MS, MAX_MEETINGS).unwrap();
        assert_eq!((done.rows[0].count, held.len()), (2, 1), "both are memory, one is read");
        let items: Vec<Item> = held.iter().map(|id| Item::Meeting { id: id.clone(), label: None }).collect();
        let got = fake.run(|ways| find_held(&s, ways, items, now)).unwrap();
        assert_eq!((got.read, got.found.len()), (1, 2));
        assert!(got.found[0].from.starts_with("Launch plan, "), "{}", got.found[0].from);
        assert!(s.list_tasks().iter().all(|t| t.source_window_title.as_deref() == Some("Launch plan")));
        // The finish text says how many, and the old meeting is left to
        // the five-minute pass, which marks it read without reading it.
        let done = crate::import::with_todos(done, got.found.len(), "Found in your meetings from the last two weeks.");
        assert_eq!(done.note, "Jelly found 2 to-dos. They are in Tasks now.");
        assert!(done.rows.iter().any(|r| r.label == "To-dos" && r.count == 2));
        assert_eq!(s.skip_old_meetings_for_commitments(now - 3 * DAY, now), 1);
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn only_the_newest_meetings_of_an_import_are_held() {
        let s = Storage::in_memory_for_tests();
        let now = crate::jobs::now_ms();
        let titles: Vec<String> = (0..MAX_MEETINGS + 3).map(|i| format!("Meeting {i}")).collect();
        let rows: Vec<(&str, i64, &str, &str)> = titles.iter().enumerate().map(|(i, t)| (t.as_str(), now - (i as i64 + 1) * 3 * 60 * 60_000, "", CALL)).collect();
        let path = csv_file(&rows);
        let (_, held) = crate::import::bring_meetings_csv(&s, path.to_str().unwrap(), now - RECENT_MS, MAX_MEETINGS).unwrap();
        assert_eq!(held.len(), MAX_MEETINGS);
        assert_eq!(s.brought_meeting(&held[0]).unwrap().0.title.as_deref(), Some("Meeting 0"), "newest first");
        // The rest are the five-minute pass's, as any recent call is.
        assert_eq!(s.meetings_needing_commitments(now - 3 * DAY, now, 50).len(), 3);
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn a_meeting_with_only_a_summary_is_read_from_it() {
        let s = Storage::in_memory_for_tests();
        let seen = RefCell::new(String::new());
        let mut fake = Fake::new(&s);
        let now = crate::jobs::now_ms();
        let summary = "Nishant will send Kenji the signed contract by Friday. Kenji will share the venue shortlist.";
        let path = csv_file(&[("Venue sync", now - 2 * DAY, summary, "")]);
        let (_, held) = crate::import::bring_meetings_csv(&s, path.to_str().unwrap(), now - RECENT_MS, MAX_MEETINGS).unwrap();
        fake.meeting = Box::new(|text| {
            *seen.borrow_mut() = text.to_string();
            Ok(r#"{"commitments":[{"owner":"you","description":"Send Kenji the signed contract","contact":"Kenji","deadline":"by Friday","due":null,"quote":"Nishant will send Kenji the signed contract by Friday"}]}"#.to_string())
        });
        let got = fake.run(|ways| find_held(&s, ways, vec![Item::Meeting { id: held[0].clone(), label: None }], now)).unwrap();
        assert_eq!(*seen.borrow(), summary);
        assert_eq!(got.found.len(), 1);
        assert!(got.found[0].from.starts_with("the summary of Venue sync, "), "{}", got.found[0].from);
        let task = s.get_task(&got.found[0].task_id).unwrap();
        assert!(task.reasoning.unwrap().contains("From the summary of Venue sync"));
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    const THINGS: [&str; 16] = [
        "call the landlord about the lease", "book flights to Lisbon", "pay the electricity bill", "email Arnav the budget sheet",
        "order a birthday cake", "renew my passport", "fix the bicycle brakes", "water the balcony plants",
        "send the March invoice", "read the vendor contract", "collect the dry cleaning", "plan the offsite agenda",
        "update the hiring page", "return the library books", "back up the photo archive", "schedule the dentist visit",
    ];

    #[test]
    fn long_notes_are_read_in_pieces_up_to_the_limits() {
        let s = Storage::in_memory_for_tests();
        let calls = Cell::new(0);
        let mut fake = Fake::new(&s);
        let now = crate::jobs::now_ms();
        // One thing to do every 2,400 characters or so: more pieces than
        // are read, and more to-dos in them than are made.
        let filler = "The weather stayed mild and nothing else of note happened that afternoon. ".repeat(32);
        let text: String = THINGS.iter().map(|t| format!("I need to {t}.\n\n{filler}\n\n")).collect();
        assert!(crate::storage::split_parts(&text).len() > MAX_PIECES);
        fake.notes = Box::new(|prompt| {
            calls.set(calls.get() + 1);
            assert!(prompt.starts_with("USER: Nishant\nFROM: Notes you pasted\n"));
            assert!(prompt.chars().count() < 3_200, "one bounded piece at a time");
            let todos: Vec<String> = THINGS
                .iter()
                .filter(|t| prompt.contains(&format!("I need to {t}.")))
                .map(|t| format!(r#"{{"owner":"you","promised":false,"title":"{}{}","contact":null,"deadline":null,"quote":"I need to {t}.","why":"They wrote that they need to"}}"#, t[..1].to_uppercase(), &t[1..]))
                .collect();
            Ok(format!(r#"{{"todos":[{}]}}"#, todos.join(",")))
        });
        let got = fake.paste(&text, "Notes you pasted", None, Some("notes"), now).unwrap();
        assert_eq!(calls.get(), MAX_PIECES);
        assert!(!got.found.is_empty() && got.found.len() <= MAX_TODOS, "{}", got.found.len());
        assert_eq!(got.found.len(), s.list_tasks().len());
        let task = s.get_task(&got.found[0].task_id).unwrap();
        assert_eq!((task.source_app_name.as_str(), task.kind.as_str()), ("Notes you pasted", "task"));
        assert_eq!(task.reasoning.as_deref(), Some("They wrote that they need to. From Notes you pasted."));
        assert_eq!(task.source_line.as_deref(), Some("I need to call the landlord about the lease."));
        assert!(!got.found[0].promised && !got.found[0].theirs);
        // Kept as memory too, like any import.
        assert!(s.next_import_part().is_some());

        // The to-do limit by itself: every piece answers with more than fit.
        let s = Storage::in_memory_for_tests();
        let mut fake = Fake::new(&s);
        let short: String = THINGS.iter().map(|t| format!("I need to {t}.\n")).collect();
        fake.notes = Box::new(|_| {
            let todos: Vec<String> = THINGS.iter().map(|t| format!(r#"{{"owner":"you","title":"{}{}","quote":"I need to {t}.","why":""}}"#, t[..1].to_uppercase(), &t[1..])).collect();
            Ok(format!(r#"{{"todos":[{}]}}"#, todos.join(",")))
        });
        assert_eq!(fake.paste(&short, "Notes you pasted", None, Some("notes"), now).unwrap().found.len(), PER_PIECE, "one piece gives at most this many");
    }

    #[test]
    fn notes_keep_only_what_the_text_says() {
        let piece = "Asha asked me to review the pricing page by Thursday.\nRowan said he would send the logo files.";
        let raw = r#"{"todos":[
            {"owner":"you","promised":false,"title":"Review the pricing page","contact":"Asha","deadline":"by Thursday","quote":"Asha asked me to review the pricing page by Thursday.","why":"Asha asked."},
            {"owner":"them","promised":true,"title":"Rowan to send the logo files","contact":"Priya","deadline":"next week","quote":"Rowan said he would send the logo files.","why":""},
            {"owner":"you","title":"Buy a domain","quote":"I should buy a domain soon","why":""},
            {"owner":"nobody","title":"Review the page again","quote":"review the pricing page","why":""}
        ]}"#;
        let got = parse_notes(raw, piece);
        assert_eq!(got.len(), 2, "an invented quote and an unknown owner are dropped");
        assert_eq!((got[0].contact.as_deref(), got[0].deadline.as_deref()), (Some("Asha"), Some("by Thursday")));
        assert!(!got[1].yours && !got[1].promised, "only the person can have promised");
        assert_eq!((got[1].contact.as_deref(), got[1].deadline.as_deref()), (None, None), "a name and a day the text never says");
        assert!(parse_notes("no to-dos here", piece).is_empty());
    }

    #[test]
    fn a_to_do_already_there_or_closed_by_the_person_is_not_added_again() {
        let s = Storage::in_memory_for_tests();
        let fake = Fake::new(&s);
        let now = crate::jobs::now_ms();
        let first = fake.paste(CALL, "Pricing call", Some(now - DAY), Some("meeting"), now).unwrap();
        assert_eq!(first.found.len(), 2);
        // The same meeting brought again: one row in Meetings, nothing new.
        let again = fake.paste(CALL, "Pricing call", Some(now - DAY), Some("meeting"), now).unwrap();
        assert_eq!((again.read, again.found.len(), s.list_tasks().len()), (1, 0, 2));
        // They ticked both off themselves: neither comes back.
        for f in &first.found {
            s.update_task_status(&f.task_id, "done");
        }
        let later = fake.paste(CALL, "Pricing call", Some(now - DAY), Some("meeting"), now).unwrap();
        assert!(later.found.is_empty());
        assert!(s.list_tasks().iter().all(|t| t.status == "done") && s.list_tasks().len() == 2);
    }

    #[test]
    fn a_meeting_the_model_could_not_read_waits_and_is_read_next_time() {
        let s = Storage::in_memory_for_tests();
        let mut fake = Fake::new(&s);
        let now = crate::jobs::now_ms();
        fake.meeting = Box::new(|_| Err(DeliberationError("offline".into())));
        assert_eq!(fake.paste(CALL, "Pricing call", None, Some("meeting"), now).err().as_deref(), Some(COULD_NOT_READ));
        assert_eq!(waiting(&s).len(), 1);
        assert!(s.list_tasks().is_empty());
        // Trying again reads it, and it waits no longer.
        fake.meeting = Box::new(|_| Ok(CALL_REPLY.to_string()));
        assert_eq!(fake.paste(CALL, "Pricing call", None, Some("meeting"), now).unwrap().found.len(), 2);
        assert!(waiting(&s).is_empty());
        // One never read goes back to the five-minute pass at the next launch.
        let id = s.add_imported_meeting_as(&ImportedMeeting { service: "Imported".into(), title: "Held".into(), started_at: now - DAY, ended_at: now - DAY, summary: String::new(), transcript: CALL.repeat(2), people: Vec::new() }, now, true).unwrap();
        set_waiting(&s, &[id.clone()]);
        assert!(s.meetings_needing_commitments(now - 3 * DAY, now, 10).is_empty());
        release_waiting(&s);
        assert_eq!(s.meetings_needing_commitments(now - 3 * DAY, now, 10)[0].id, id);
    }

    #[test]
    fn the_first_to_do_that_is_theirs_gets_a_draft_and_a_their_turn_one_does_not() {
        let found = |id: &str, theirs: bool| Found { task_id: id.into(), text: "x".into(), from: "y".into(), theirs, promised: !theirs };
        let help = |id: &str| -> Result<crate::task_help::TaskHelp, String> {
            Ok(serde_json::from_value(serde_json::json!({ "task_id": id, "action": "Help me start", "drafts_label": "Ways to start", "headline": "Start with the checklist", "knows": [], "drafts": [{ "text": "Open the checklist", "why": "It is the first step" }] })).unwrap())
        };
        let asked = RefCell::new(Vec::new());
        let kept = RefCell::new(Vec::new());
        let run = |finding: &Finding, stopped: bool| {
            draft_first(finding, &|| stopped, &|id| { asked.borrow_mut().push(id.to_string()); help(id) }, &|h| kept.borrow_mut().push(h.task_id.clone()))
        };
        // Their turn first, then two of the person's own: one draft, for the first own.
        let finding = Finding { found: vec![found("a", true), found("b", false), found("c", false)], ..Default::default() };
        assert_eq!(run(&finding, false), Some(("b".to_string(), true)));
        assert_eq!((asked.borrow().clone(), kept.borrow().clone()), (vec!["b".to_string()], vec!["b".to_string()]));
        // Only "their turn": nothing is drafted.
        assert_eq!(run(&Finding { found: vec![found("a", true)], ..Default::default() }, false), None);
        // "Not now": not started, nothing kept.
        assert_eq!(run(&finding, true), Some(("b".to_string(), false)));
        assert_eq!(asked.borrow().len(), 1);
        // A failure leaves the to-do as it is.
        assert_eq!(draft_first(&finding, &|| false, &|_| Err("offline".into()), &|_| panic!("nothing to keep")), Some(("b".to_string(), false)));
    }

    #[test]
    fn notes_and_pages_are_read_as_notes_under_their_own_labels() {
        let s = Storage::in_memory_for_tests();
        let mut fake = Fake::new(&s);
        let now = crate::jobs::now_ms();
        let when = now - 2 * DAY;
        fake.notes = Box::new(|prompt| {
            let quote = if prompt.contains("FROM: Trip, ") { "Renew my passport before the trip in March." } else { "Send Asha the venue shortlist by Friday." };
            assert!(prompt.contains(quote), "each is read under its own label");
            Ok(format!(r#"{{"todos":[{{"owner":"you","promised":false,"title":"{}","contact":null,"deadline":null,"quote":"{quote}","why":"They wrote it down"}}]}}"#, quote.trim_end_matches('.')))
        });
        let notes = note_items(vec![crate::notes_read::Note { title: "Trip".into(), text: "Renew my passport before the trip in March.".into(), when }]);
        let got = fake.run(|ways| find_held(&s, ways, notes, now)).unwrap();
        let from = format!("Trip, {}", chrono::DateTime::from_timestamp_millis(when).unwrap().with_timezone(&chrono::Local).format("%-d %b"));
        assert_eq!((got.read, got.found.len(), got.found[0].from.as_str()), (1, 1, from.as_str()));
        let task = s.get_task(&got.found[0].task_id).unwrap();
        assert_eq!(task.source_window_title.as_deref(), Some("Trip"));
        assert_eq!(task.reasoning, Some(format!("They wrote it down. From {from}.")));
        assert!(s.next_import_part().is_some(), "kept as memory, as pasted notes are");
        assert_eq!(*fake.progress.borrow(), vec![(0, 1, "notes"), (1, 1, "notes")]);

        fake.progress.borrow_mut().clear();
        let pages = page_items(vec![crate::notion_read::Page { title: "Launch plan".into(), text: "Send Asha the venue shortlist by Friday.".into(), when }]);
        let got = fake.run(|ways| find_held(&s, ways, pages, now)).unwrap();
        assert_eq!(got.found[0].from, "Launch plan, Notion");
        assert_eq!(*fake.progress.borrow(), vec![(0, 1, "pages"), (1, 1, "pages")]);

        // Pasted text keeps its own word, and a mix has one for all of it.
        let pasted = |text: &str| Item::Notes { label: "Notes you pasted".into(), title: None, text: text.into(), when: None, keep: true, what: "text" };
        assert_eq!(what_they_are(&[pasted("a")]), "text");
        assert_eq!(what_they_are(&[pasted("a"), Item::Meeting { id: "m".into(), label: None }]), "mixed");
        assert_eq!(what_they_are(&[]), "mixed");
        // Read in the order of the rows, whatever order they were added in.
        assert!(rank("meetings_csv") == rank("text") && rank("text") < rank("notion") && rank("notion") < rank("notes"));
        let done = crate::import::with_todos(read_done(1, "note", "notes", "Apple Notes"), 1, "Found in your notes from the last two weeks.");
        assert_eq!((done.lead.as_str(), done.rows[0].label.as_str(), done.note.as_str()), ("Jelly read 1 note from Apple Notes.", "Notes", "Jelly found 1 to-do. It is in Tasks now."));
    }

    #[test]
    fn one_run_asks_the_model_only_so_many_times_over_everything_brought() {
        let s = Storage::in_memory_for_tests();
        let calls = Cell::new(0);
        let mut fake = Fake::new(&s);
        let now = crate::jobs::now_ms();
        fake.notes = Box::new(|_| {
            calls.set(calls.get() + 1);
            Ok(r#"{"todos":[]}"#.to_string())
        });
        fake.meeting = Box::new(|_| panic!("a meeting past the limit is not read"));
        let notes: Vec<crate::notes_read::Note> = (0..MAX_READS + 6).map(|i| crate::notes_read::Note { title: format!("Note {i}"), text: format!("Thing number {i}: {}.", THINGS[i % THINGS.len()].repeat(2)), when: now - DAY }).collect();
        let mut items = note_items(notes);
        let held = s.add_imported_meeting_as(&ImportedMeeting { service: "Imported".into(), title: "Late".into(), started_at: now - DAY, ended_at: now - DAY, summary: String::new(), transcript: CALL.repeat(2), people: Vec::new() }, now, true).unwrap();
        items.push(Item::Meeting { id: held.clone(), label: None });
        let got = fake.run(|ways| find_held(&s, ways, items, now)).unwrap();
        assert_eq!(calls.get(), MAX_READS);
        assert_eq!((got.read, got.skipped), (MAX_READS, 7));
        // What was over the limit is still memory, and the meeting waits.
        let mut kept = 0;
        while let Some(p) = s.next_import_part() {
            s.mark_import_part_learned(&p.id, now);
            kept += 1;
        }
        assert_eq!(kept, MAX_READS + 6);
        assert_eq!(waiting(&s), vec![held]);
    }

    #[test]
    fn with_nothing_to_think_with_it_refuses_in_plain_words() {
        assert!(can_think(true).is_ok());
        // No account and no AI chosen.
        crate::own_ai::test_mode(Some(Some(crate::own_ai::ThinksWith::Key)));
        assert_eq!(can_think(false).unwrap_err(), crate::own_ai::ADD_YOUR_AI);
        crate::own_ai::test_mode(Some(None));
        assert_eq!(can_think(false).unwrap_err(), "Sign in to Smart Jelly, then try again.");
        crate::own_ai::test_mode(None);
    }

    /// The five-minute pass by itself: a call it has not been told about
    /// is still read only when recent, and marked read when old.
    #[test]
    fn the_five_minute_pass_treats_other_meetings_as_before() {
        let s = Storage::in_memory_for_tests();
        let now = crate::jobs::now_ms();
        let add = |title: &str, at: i64| s.add_imported_meeting_as(&ImportedMeeting { service: "Imported".into(), title: title.into(), started_at: at, ended_at: at, summary: String::new(), transcript: CALL.repeat(2), people: Vec::new() }, now, false).unwrap();
        assert!(s.add_imported_meeting(&ImportedMeeting { service: "Imported".into(), title: "Plain".into(), started_at: now - DAY, ended_at: now - DAY, summary: String::new(), transcript: CALL.repeat(2), people: Vec::new() }, now));
        let (recent, old) = (add("Recent", now - 2 * DAY), add("Old", now - 10 * DAY));
        assert_eq!(s.skip_old_meetings_for_commitments(now - 3 * DAY, now), 1);
        let due: Vec<String> = s.meetings_needing_commitments(now - 3 * DAY, now - 3 * 60_000, 10).into_iter().map(|m| m.id).collect();
        assert_eq!(due.len(), 2);
        assert!(due.contains(&recent) && !due.contains(&old));
        // And the call prompt it sends is the one it always sent.
        let m = s.meetings_needing_commitments(now - 3 * DAY, now, 10).remove(0);
        let sent = RefCell::new(String::new());
        let read = crate::meeting_loops::read(&m, &["Kenji Watanabe".to_string()], &|text, _, _| {
            *sent.borrow_mut() = text.to_string();
            Ok(CALL_REPLY.to_string())
        });
        assert_eq!(read.unwrap().len(), 2);
        assert_eq!(*sent.borrow(), crate::meeting_transcribe::named(&m.transcript, "Kenji Watanabe"));
    }
}
