//! The data behind the Dream page. For each loop a Dream pass picked up or left, and each loop
//! a connected app took: who had it, the skill it followed, what it read,
//! its steps, where it stands, and what it made. The pass's report keeps
//! only its latest view, so the rows here (`storage_dream.rs`) are written
//! as things happen: at the hand-over (`dream.rs`), when the settle step
//! sees the agent's work or judges it (`loop_settle.rs`), when a connected
//! app starts or hands in (`bot_handin.rs`), when the agent reads memory
//! through this Mac (`line.rs`), and when the person discards in the Dream
//! panel. Nothing here calls a model or the network.

use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Manager};

use crate::dream::{Left, Made, Report};
use crate::storage::{DreamRunRow, PickupRow, Storage, Task};

/// Still with someone: the page's "now".
const ACTIVE: [&str; 4] = ["picked_up", "in_progress", "ready", "needs_input"];
/// Over: the page's history.
const FINISHED: [&str; 4] = ["done", "discarded", "skipped", "stopped"];
/// Context items kept per pick-up.
pub const CONTEXT_MAX: usize = 8;
/// History items per page.
pub const PAGE: usize = 20;
/// Search results an agent saw that count as read, per search.
const SEARCH_REFS: usize = 3;
/// A read belongs to a pick-up handed over this recently.
const READ_WINDOW_MS: i64 = 12 * 3_600_000;
/// A hand-over at the same time to the same agent is the same one.
const SAME_MS: i64 = 60_000;
/// Steps kept per pick-up: the newest.
const STEPS_MAX: usize = 40;
/// Steps still to come shown per pick-up.
const NEXT_MAX: usize = 10;
const BACKFILL_KEY: &str = "dream_pickups_backfill_v1";
const STOPPED_PARTWAY: &str = "Stopped partway. Nothing was sent or changed.";

/// One pass's id: its start.
pub fn run_id(started_at: i64) -> String {
    format!("run-{started_at}")
}

fn row_id(run: &str, task_id: &str) -> String {
    format!("{run}:{task_id}")
}

// ---- what a row holds as JSON ------------------------------------------------------------------------

/// Something the work used: where the loop came from, the repository, or
/// what the agent read on this Mac.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct ContextItem {
    /// "note" | "mail" | "meeting" | "chat" | "repo" | "file" | "web" | "commits".
    pub kind: String,
    /// In plain words ("Call with Sherman Hale, 12 Nov").
    pub label: String,
    /// What the app can open: a memory ref (`meeting:…`, `event:…`,
    /// `note:…`) or a path.
    #[serde(rename = "ref", default)]
    pub reference: Option<String>,
    /// "task" (the loop's source), "repo", "read" (opened in full) or
    /// "search" (a result it saw). Kept in that order.
    #[serde(default)]
    pub from: String,
    #[serde(default)]
    pub at: Option<i64>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct SkillRef {
    pub id: Option<String>,
    pub title: String,
    pub version: Option<i64>,
    /// Set when the skill was borrowed from another agent (agents share
    /// skills); the page says "from <agent>".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_agent_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_agent_name: Option<String>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct StepItem {
    pub at: Option<String>,
    pub text: String,
    /// "done" | "now" | "stopped", or "next" for a part of the job's list
    /// not reached yet (agreed with the page).
    pub state: String,
}

// ---- what the page reads (the contract with Dream.tsx) ------------------------------------------------

#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct DreamWork {
    pub items: Vec<DreamItem>,
    pub runs: Vec<DreamRun>,
    pub has_older: bool,
    /// By item id: the tasks Jelly gave to an agent it chose.
    pub given: HashMap<String, GivenOut>,
    /// The default agent, "Jelly": its rows are drawn with the logo.
    pub default_agent_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct GivenOut {
    /// "App Growth, given by Jelly": shown in place of the agent's name.
    pub line: String,
    /// Why Jelly chose it, one plain line: the page's Why row.
    pub why: Option<String>,
}

#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct DreamItem {
    pub id: String,
    pub task_id: String,
    pub run_id: Option<String>,
    pub title: String,
    pub picked_at: Option<String>,
    pub agent: Option<ItemAgent>,
    /// "picked_up" | "in_progress" | "ready" | "needs_input" | "skipped" |
    /// "done" | "discarded" | "stopped".
    pub status: String,
    pub reason: Option<String>,
    pub question: Option<String>,
    pub skill: Option<SkillRef>,
    pub context: Vec<ContextOut>,
    pub steps: Vec<StepItem>,
    pub step_n: Option<i64>,
    pub step_total: Option<i64>,
    pub result: Option<ItemResult>,
    pub chat_id: Option<String>,
}

#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct ItemAgent {
    pub id: Option<String>,
    pub name: String,
    /// The tile's colour mark, as the agents list has it.
    pub mark: Option<String>,
    /// "agent" | "app" | "jelly".
    pub kind: String,
}

#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct ContextOut {
    pub kind: String,
    pub label: String,
    #[serde(rename = "ref")]
    pub reference: Option<String>,
}

#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct ItemResult {
    pub text: String,
    pub at: Option<String>,
}

#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct DreamRun {
    pub id: String,
    pub at: String,
    pub checked: Option<i64>,
    pub picked: Option<i64>,
    pub stopped_reason: Option<String>,
}

// ---- small helpers -----------------------------------------------------------------------------------

fn ms_iso(ms: i64) -> String {
    chrono::DateTime::from_timestamp_millis(ms).map(|d| d.to_rfc3339_opts(chrono::SecondsFormat::Millis, true)).unwrap_or_default()
}

fn iso_ms(s: &str) -> Option<i64> {
    chrono::DateTime::parse_from_rfc3339(s.trim()).ok().map(|d| d.timestamp_millis())
}

/// One line a person reads: spaces tidied, no long dashes, not too long.
pub fn plain(s: &str, max: usize) -> String {
    let one = s.split_whitespace().collect::<Vec<_>>().join(" ");
    let one = one.replace(" \u{2014} ", ", ").replace(" \u{2013} ", ", ").replace(" -- ", ", ").replace(['\u{2014}', '\u{2013}'], ", ");
    let one = one.trim().trim_matches('"').trim().to_string();
    if one.chars().count() <= max {
        return one;
    }
    let cut: String = one.chars().take(max.saturating_sub(3)).collect();
    format!("{}...", cut.trim_end())
}

fn some_text(s: Option<&str>) -> Option<String> {
    s.map(str::trim).filter(|s| !s.is_empty()).map(|s| plain(s, 80))
}

fn context_of(p: &PickupRow) -> Vec<ContextItem> {
    serde_json::from_str(&p.context).unwrap_or_default()
}

fn steps_of(p: &PickupRow) -> Vec<StepItem> {
    serde_json::from_str(&p.steps).unwrap_or_default()
}

fn rank(from: &str) -> u8 {
    match from {
        "task" => 0,
        "repo" => 1,
        "read" => 2,
        _ => 3,
    }
}

/// One more item, kept once, in order (the loop's source, the repository,
/// what was opened, what a search showed), at most `CONTEXT_MAX`. A full
/// read takes the place of a search result when the list is full. Pure.
pub fn merge_context(list: &mut Vec<ContextItem>, item: ContextItem) {
    let same = list.iter_mut().find(|c| match (&c.reference, &item.reference) {
        (Some(a), Some(b)) => a == b,
        (None, None) => c.kind == item.kind && c.label == item.label,
        _ => false,
    });
    if let Some(c) = same {
        if rank(&item.from) < rank(&c.from) {
            c.from = item.from;
        }
        list.sort_by_key(|c| rank(&c.from));
        return;
    }
    list.push(item);
    list.sort_by_key(|c| rank(&c.from));
    list.truncate(CONTEXT_MAX);
}

// ---- where a loop came from --------------------------------------------------------------------------

const NOTE_APPS: [&str; 4] = ["Jelly Voice", "Smart Jelly", "Notes", "Notepad"];

/// The loop's source as one context item. `meeting`: the call it came from
/// (id, title). Pure, for the tests.
pub fn source_item(task: &Task, event_id: Option<i64>, origin: Option<&str>, meeting: Option<(String, String)>) -> ContextItem {
    let app = task.source_site.clone().filter(|s| !s.trim().is_empty()).unwrap_or_else(|| task.source_app_name.clone());
    let date = crate::episodes::clock_date(task.created_at);
    let title = some_text(task.source_window_title.as_deref());
    let contact = some_text(task.contact.as_deref());
    let event = event_id.map(|id| format!("event:{id}"));
    let item = |kind: &str, label: String, reference: Option<String>| ContextItem { kind: kind.into(), label: plain(&label, 90), reference, from: "task".into(), at: Some(task.created_at) };
    let group = crate::storage::app_group(&app);
    if origin == Some("missed_call") {
        return item("meeting", format!("Missed call{}, {date}", contact.map(|c| format!(" from {c}")).unwrap_or_default()), event);
    }
    if origin == Some("call") || group == "meetings" || meeting.is_some() {
        let what = match (&contact, &meeting, &title) {
            (Some(c), _, _) => format!("Call with {c}"),
            (None, Some((_, t)), _) if !t.trim().is_empty() => plain(t, 70),
            (None, _, Some(t)) => t.clone(),
            _ => "A call".to_string(),
        };
        return item("meeting", format!("{what}, {date}"), meeting.map(|m| format!("meeting:{}", m.0)).or(event));
    }
    if origin == Some("date") {
        return item("note", format!("A date Jelly remembers, {date}"), event);
    }
    if NOTE_APPS.iter().any(|n| n.eq_ignore_ascii_case(app.trim())) {
        return item("note", format!("Your note, {date}"), event);
    }
    match group {
        "mail" => item(
            "mail",
            match (&title, &contact) {
                (Some(t), _) => format!("{t}, Mail, {date}"),
                (None, Some(c)) => format!("Mail from {c}, {date}"),
                _ => format!("Mail, {date}"),
            },
            event,
        ),
        "chat" => item(
            "chat",
            match (&contact, &title) {
                (Some(c), _) => format!("Chat with {c}, {app}, {date}"),
                (None, Some(t)) => format!("{t}, {app}, {date}"),
                _ => format!("{app}, {date}"),
            },
            event,
        ),
        _ if Storage::is_browser_app(&app) => item("web", format!("{}, {date}", title.unwrap_or_else(|| "A web page".into())), event),
        _ => item("file", title.map(|t| format!("{t}, {app}, {date}")).unwrap_or_else(|| format!("{app}, {date}")), event),
    }
}

/// The loop's source, read from storage.
pub fn task_context(storage: &Storage, task: &Task) -> ContextItem {
    let (event_id, origin) = storage.task_source_ids(&task.id);
    let app = task.source_site.clone().unwrap_or_else(|| task.source_app_name.clone());
    let call = origin.as_deref() == Some("call") || crate::storage::app_group(&app) == "meetings";
    let meeting = if call { storage.meeting_ended_near(task.created_at).map(|(id, title, _)| (id, title)) } else { None };
    source_item(task, event_id, origin.as_deref(), meeting)
}

/// The repository a code loop was handed over in: the folder the judge
/// named, else the only one there is. Pure.
pub fn repo_item(folders: &[crate::coding::Folder], named: Option<&str>, at: i64) -> Option<ContextItem> {
    let named = named.map(str::trim).filter(|n| !n.is_empty());
    let f = match named {
        Some(n) => folders.iter().find(|f| f.name.eq_ignore_ascii_case(n) || f.path == n),
        None if folders.len() == 1 => folders.first(),
        None => None,
    }?;
    Some(ContextItem { kind: "repo".into(), label: plain(&format!("{} repository", f.name), 90), reference: Some(f.path.clone()), from: "repo".into(), at: Some(at) })
}

/// A memory ref an agent read, as an item: what it is, in plain words.
/// None for what is not a source (a person, a stretch of the day).
pub fn ref_item(storage: &Storage, reference: &str, from: &str, at: i64) -> Option<ContextItem> {
    let (kind, id) = reference.split_once(':')?;
    let item = |k: &str, label: String| Some(ContextItem { kind: k.into(), label: plain(&label, 90), reference: Some(reference.to_string()), from: from.into(), at: Some(at) });
    let date = crate::episodes::clock_date;
    match kind {
        "meeting" => {
            let (title, _, _, _, when) = storage.meeting_full(id)?;
            item("meeting", format!("{title}, {}", date(when)))
        }
        "card" => {
            let n = storage.note_hit("card", id)?;
            item("meeting", format!("{}, {}", n.title, date(n.at)))
        }
        "note" => {
            let n = storage.note_hit("note", id)?;
            item("note", if n.title.trim().is_empty() { format!("Your note, {}", date(n.at)) } else { format!("{}, {}", n.title, date(n.at)) })
        }
        "smdoc" => {
            let n = storage.note_hit("smdoc", id)?;
            item("file", format!("{}, {}", n.title, date(n.at)))
        }
        "event" => {
            let e = storage.get_events_by_ids(&[id.parse().ok()?]).into_iter().next()?;
            let k = match crate::storage::app_group(&e.app_name) {
                "mail" => "mail",
                "chat" => "chat",
                "meetings" => "meeting",
                _ if Storage::is_browser_app(&e.app_name) => "web",
                _ => "file",
            };
            let title = some_text(e.window_title.as_deref());
            item(k, title.map(|t| format!("{t}, {}, {}", e.app_name, date(e.ts_utc))).unwrap_or_else(|| format!("{}, {}", e.app_name, date(e.ts_utc))))
        }
        "conv" => {
            let (app, title, _) = storage.conversation_digest_dated(id, 1)?;
            item("chat", format!("{title}, {app}"))
        }
        "gdoc" => {
            let f = storage.gdrive_file(id)?;
            item("file", format!("{}, {}", f.name, date(f.modified_ms)))
        }
        "gcal" => {
            let e = storage.gcal_event(id)?;
            item("meeting", format!("{}, {}", e.title, date(e.start_ms)))
        }
        _ => None,
    }
}

/// The refs in a tool's answer ("ref: meeting:abc", "(ref: note:x)"), in
/// order, once each. Pure.
pub fn refs_in(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for (i, _) in text.match_indices("ref: ") {
        let token: String = text[i + 5..].chars().take_while(|c| c.is_ascii_alphanumeric() || matches!(c, ':' | '-' | '_' | '.')).collect();
        let token = token.trim_end_matches('.').to_string();
        if token.contains(':') && !token.ends_with(':') && !out.contains(&token) {
            out.push(token);
        }
    }
    out
}

// ---- statuses ----------------------------------------------------------------------------------------

/// A hand-over's state as the page's status, with why when it waits.
pub fn made_status(state: &str) -> (&'static str, Option<String>) {
    match state {
        "started" => ("picked_up", None),
        "drafted" => ("ready", None),
        "needs_plan" => ("skipped", Some("This needs an agent, and agents come with Plus and Pro.".into())),
        "waiting_tasks" => ("skipped", Some("This month's agent tasks are used, so this waits.".into())),
        _ => ("skipped", None),
    }
}

/// A loop Dream left: skipped with why, or waiting on the person with the
/// question (the judge's why, for needs_say). (status, reason, question).
pub fn left_status(reason: &str, why: &str) -> (&'static str, Option<String>, Option<String>) {
    let why = why.trim();
    let or = |d: &str| if why.is_empty() { d.to_string() } else { why.to_string() };
    match reason {
        "needs_say" => ("needs_input", None, Some(or("This needs your say before I start."))),
        "needs_setup" => ("needs_input", None, Some(or("Connect a coding tool and I'll do this in my next pass."))),
        "chat" => ("skipped", Some(or("You're already doing this in a chat with me.")), None),
        "agent" => ("skipped", Some(or("One of your agents already has this.")), None),
        "doing" => ("skipped", Some(or("You're already working on this yourself.")), None),
        "depends" => ("skipped", Some(or("This waits on another task.")), None),
        "no_agent_needed" => ("skipped", Some(or("There is nothing for an agent to make for this now.")), None),
        "ready" => ("skipped", Some(or("This waits for my next pass.")), None),
        "done" => ("skipped", Some(or("This looks done already.")), None),
        _ => ("skipped", Some(or("This is something only you can do.")), None),
    }
}

/// A row Dream only looked at: never handed to anyone.
fn only_looked(p: &PickupRow) -> bool {
    p.picked_at.is_none() && p.agent_kind.is_none()
}

// ---- writes ------------------------------------------------------------------------------------------

/// The pass as it stands, kept (called each time `dream.rs` saves its
/// report). Idempotent: a row already handed over keeps what the settle
/// step and the agent's reads added. `left_at`: when a left loop was seen.
pub fn sync_report(storage: &Storage, r: &Report, left_at: i64, now: i64) {
    if r.started_at <= 0 {
        return;
    }
    let run = run_id(r.started_at);
    let picked = r.made.iter().filter(|m| m.state == "started" || m.state == "drafted").count() as i64;
    storage.dream_run_put(&DreamRunRow { run_id: run.clone(), at: r.started_at, checked: Some(r.looked as i64), picked: Some(picked), stopped_reason: r.stopped.then(|| STOPPED_PARTWAY.to_string()) });
    for m in &r.made {
        sync_made(storage, &run, m, now);
    }
    for l in &r.left {
        sync_left(storage, &run, l, left_at, now);
    }
    one_open_row_a_loop(storage);
}

/// A loop has one open row. Each pass writes its own row for a loop it only
/// looked at, so a loop waiting on the person gained a row every pass and
/// none ever closed: 72 rows for a handful of loops, and a loop an agent
/// already held was asked about again beside its own row. The newest look stays; a loop that
/// someone holds keeps only the hand-over. Hand-overs are never removed.
pub fn one_open_row_a_loop(storage: &Storage) {
    let mut held: HashSet<String> = HashSet::new();
    let rows = storage.pickups_with_status(&ACTIVE);
    for p in rows.iter().filter(|p| !only_looked(p)) {
        held.insert(p.task_id.clone());
    }
    // Newest first: the first look of a loop no one holds is the one kept.
    let mut kept: HashSet<String> = HashSet::new();
    for p in rows.iter().filter(|p| only_looked(p)) {
        if held.contains(&p.task_id) || !kept.insert(p.task_id.clone()) {
            storage.pickup_delete(&p.id);
        }
    }
}

fn sync_made(storage: &Storage, run: &str, m: &Made, now: i64) {
    let id = row_id(run, &m.task_id);
    let old = storage.pickup_get(&id);
    let handed = m.state == "started" || m.state == "drafted";
    // The same hand-over seen again keeps everything learned since.
    if let Some(p) = &old {
        // A hand-over Jelly gave on stays the row of the agent that has it
        // now, until Dream hands the loop over anew.
        if crate::loop_owner::given(storage).get(&m.task_id).is_some_and(|g| g.from_at > 0 && g.from_at >= m.at && p.agent_id.as_deref() == Some(g.agent_id.as_str())) {
            return;
        }
        let same_agent = p.agent_id == m.agent_id;
        let same_time = p.picked_at.is_some_and(|at| (at - m.at).abs() <= SAME_MS);
        if p.status == "discarded" || (!only_looked(p) && same_agent && (same_time || !handed)) {
            return;
        }
    }
    let (status, reason) = made_status(&m.state);
    // What the loop came from stays; what an earlier hand-over read goes.
    let mut context: Vec<ContextItem> = old.as_ref().map(context_of).unwrap_or_default().into_iter().filter(|c| c.from == "task" || c.from == "repo").collect();
    if !context.iter().any(|c| c.from == "task") {
        if let Some(t) = storage.get_task(&m.task_id) {
            merge_context(&mut context, task_context(storage, &t));
        }
    }
    let kind = if m.state == "started" {
        Some("agent")
    } else if m.state == "drafted" {
        Some("jelly")
    } else {
        None
    };
    storage.pickup_put(&PickupRow {
        id,
        run_id: Some(run.to_string()),
        task_id: m.task_id.clone(),
        title: m.title.clone(),
        seen_at: old.as_ref().map(|p| p.seen_at).unwrap_or(m.at),
        picked_at: handed.then_some(m.at),
        agent_id: m.agent_id.clone().filter(|_| kind == Some("agent")),
        agent_name: if kind == Some("jelly") { Some("Jelly".into()) } else { m.agent_name.clone().filter(|_| kind.is_some()) },
        agent_kind: kind.map(str::to_string),
        kind: Some(m.kind.clone()).filter(|k| !k.is_empty()),
        status: status.into(),
        reason,
        result_text: (m.state == "drafted").then(|| m.what.clone()).filter(|w| !w.trim().is_empty()),
        result_at: (m.state == "drafted").then_some(m.at),
        context: serde_json::to_string(&context).unwrap_or_else(|_| "[]".into()),
        steps: "[]".into(),
        updated_at: now,
        ..Default::default()
    });
}

fn sync_left(storage: &Storage, run: &str, l: &Left, left_at: i64, now: i64) {
    let id = row_id(run, &l.task_id);
    let (status, reason, question) = left_status(&l.reason, &l.why);
    let chat_id = l.chat_id.clone().filter(|c| !c.trim().is_empty());
    // A loop someone holds has its row already: it is not asked about again.
    if status == "needs_input" && storage.pickups_for_task(&l.task_id).iter().any(|p| p.id != id && !only_looked(p) && ACTIVE.contains(&p.status.as_str())) {
        return;
    }
    match storage.pickup_get(&id) {
        // A hand-over stays one; the person's discard stays theirs.
        Some(p) if !only_looked(&p) || p.status == "discarded" => {}
        Some(p) if p.status == status && p.reason == reason && p.question == question && p.chat_id == chat_id => {}
        Some(p) => storage.pickup_put(&PickupRow { status: status.into(), reason, question, chat_id, updated_at: now, ..p }),
        None => {
            let context: Vec<ContextItem> = storage.get_task(&l.task_id).map(|t| vec![task_context(storage, &t)]).unwrap_or_default();
            storage.pickup_put(&PickupRow {
                id,
                run_id: Some(run.to_string()),
                task_id: l.task_id.clone(),
                title: l.title.clone(),
                seen_at: left_at,
                status: status.into(),
                reason,
                question,
                chat_id,
                context: serde_json::to_string(&context).unwrap_or_else(|_| "[]".into()),
                steps: "[]".into(),
                updated_at: now,
                ..Default::default()
            });
        }
    }
}

/// A code loop's repository, once it is handed over.
pub fn add_repo(storage: &Storage, run: &str, task_id: &str, folder: Option<&str>, now: i64) {
    let Some(mut p) = storage.pickup_get(&row_id(run, task_id)) else { return };
    let Some(item) = repo_item(&crate::coding_place::work_folders(storage), folder, now) else { return };
    let mut ctx = context_of(&p);
    merge_context(&mut ctx, item);
    p.context = serde_json::to_string(&ctx).unwrap_or_else(|_| "[]".into());
    p.updated_at = now;
    storage.pickup_put(&p);
}

/// The person discarded the loop's row in the Dream panel.
pub fn discarded(storage: &Storage, task_id: &str, now: i64) {
    // Every open row of the loop, a connected app's too: one was marked
    // before, so an app's hand-in stayed under ready and Discard on it did
    // nothing (found 2026-11-28).
    for p in storage.pickups_for_task(task_id).into_iter().filter(|p| p.status != "done" && p.status != "discarded") {
        storage.pickup_put(&PickupRow { status: "discarded".into(), question: None, updated_at: now, ..p });
    }
}

/// What a look that asked says once they answered.
const ANSWERED: &str = "You answered this. It waits for my next pass.";

/// They answered what a pass asked about a loop (the phone's Reply; it
/// once said "Sent. Jelly picks it up again." and the loop stayed
/// under Needs your input with the same question). The look that asked is
/// over: its question goes and it leaves "now". A hand-over is not touched:
/// the settle step moves an agent's own row. Read back: true when no look
/// of this loop still asks.
pub fn answered(storage: &Storage, task_id: &str, now: i64) -> bool {
    let asks = |p: &PickupRow| p.status == "needs_input" && only_looked(p);
    for p in storage.pickups_for_task(task_id).into_iter().filter(asks) {
        storage.pickup_put(&PickupRow { status: "skipped".into(), reason: Some(ANSWERED.into()), question: None, updated_at: now, ..p });
    }
    !storage.pickups_for_task(task_id).iter().any(asks)
}

/// The newest row for this loop handed to this agent, while it can still move.
fn agent_row(storage: &Storage, task_id: &str, agent_id: &str) -> Option<PickupRow> {
    storage
        .pickups_for_task(task_id)
        .into_iter()
        .find(|p| p.agent_kind.as_deref() == Some("agent") && p.agent_id.as_deref() == Some(agent_id) && matches!(p.status.as_str(), "picked_up" | "in_progress" | "ready" | "needs_input" | "stopped"))
}

/// A loop handed to an agent outside a Dream pass (asked in Ask Jelly, or
/// chosen under "Who does it") gets the same row a Dream hand-over has, so
/// its steps, skill and context are kept and shown too. Before, only
/// Dream's own hand-overs had a row, and the settle step's reads of any
/// other had nowhere to go, so a task Ask Jelly started for an agent
/// showed no steps. Once per hand-over; a closed loop gets none.
pub fn handed_over(storage: &Storage, task: &Task, agent_id: &str, agent_name: &str, at: i64, now: i64) {
    if agent_id.is_empty() || matches!(task.status.as_str(), "done" | "dismissed") {
        return;
    }
    let rows = storage.pickups_for_task(&task.id);
    let same = |p: &PickupRow| p.agent_kind.as_deref() == Some("agent") && p.agent_id.as_deref() == Some(agent_id);
    // This hand-over's row, whatever became of it, or a newer one to the same agent.
    if rows.iter().any(|p| same(p) && p.picked_at.is_some_and(|x| x + SAME_MS >= at)) {
        return;
    }
    storage.pickup_put(&PickupRow {
        id: format!("own:{}:{at}", task.id),
        run_id: None,
        task_id: task.id.clone(),
        title: task.description.clone(),
        seen_at: at,
        picked_at: Some(at),
        agent_id: Some(agent_id.to_string()),
        agent_name: Some(agent_name.to_string()).filter(|n| !n.trim().is_empty()),
        agent_kind: Some("agent".into()),
        status: "picked_up".into(),
        context: serde_json::to_string(&vec![task_context(storage, task)]).unwrap_or_else(|_| "[]".into()),
        steps: "[]".into(),
        updated_at: now,
        ..Default::default()
    });
    one_open_row_a_loop(storage);
}

/// The default agent gave the loop on to another agent (`loop_settle`): the
/// loop's row becomes that agent's, as of then, with nothing of the default
/// agent's own steps left on it. No row yet: the settle step writes one.
pub fn given_on(storage: &Storage, task_id: &str, from_agent: &str, to_id: &str, to_name: &str, at: i64, now: i64) {
    let Some(p) = agent_row(storage, task_id, from_agent) else { return };
    storage.pickup_put(&PickupRow {
        agent_id: Some(to_id.to_string()),
        agent_name: Some(to_name.to_string()).filter(|n| !n.trim().is_empty()),
        picked_at: Some(at),
        status: "picked_up".into(),
        job_id: None,
        reason: None,
        question: None,
        result_text: None,
        result_at: None,
        done_at: None,
        skill: None,
        steps: "[]".into(),
        step_n: None,
        step_total: None,
        updated_at: now,
        ..p
    });
}

/// The row's words when Jelly chose its agent: ("App Growth, given by
/// Jelly", why). Only for the hand-over the choice was recorded for, and
/// never for Jelly's own work. Pure, for the tests.
pub fn given_words(p: &PickupRow, name: &str, g: Option<&crate::loop_owner::Given>) -> Option<(String, Option<String>)> {
    let g = g?;
    let same_time = p.picked_at.is_some_and(|at| (at - g.at).abs() <= GIVEN_SAME_MS);
    if p.agent_kind.as_deref() != Some("agent") || p.agent_id.as_deref() != Some(g.agent_id.as_str()) || !same_time || g.by.trim().is_empty() || name.trim() == g.by.trim() {
        return None;
    }
    Some((format!("{name}, given by {}", g.by.trim()), Some(g.why.trim().to_string()).filter(|w| !w.is_empty())))
}

/// How far a row's hand-over and the record of who gave it may be apart
/// (the message to an agent can take minutes to land).
const GIVEN_SAME_MS: i64 = 15 * 60_000;

/// The settle step judged the agent's work (`loop_settle::apply`):
/// completed (done, once the loop closed), needs_ok (ready for their OK) or
/// not_done (stopped).
pub fn settled(storage: &Storage, task_id: &str, agent_id: &str, verdict: &str, line: &str, now: i64) {
    let Some(mut p) = agent_row(storage, task_id, agent_id) else { return };
    let closed = storage.get_task(task_id).is_some_and(|t| t.status == "done");
    let line = plain(line, 400);
    let text = Some(line.clone()).filter(|l| !l.is_empty());
    match verdict {
        "completed" if closed => {
            p.status = "done".into();
            p.result_text = text.or(p.result_text);
            p.result_at = Some(now);
            p.done_at = Some(now);
        }
        "completed" | "needs_ok" => {
            p.status = "ready".into();
            p.result_text = text.or(p.result_text);
            p.result_at = Some(now);
        }
        "not_done" => {
            p.status = "stopped".into();
            p.reason = text;
            let mut steps = steps_of(&p);
            steps.retain(|s| s.state != "next");
            if let Some(last) = steps.last_mut().filter(|s| s.state == "now") {
                last.state = "stopped".into();
            }
            p.steps = serde_json::to_string(&steps).unwrap_or_else(|_| "[]".into());
        }
        _ => return,
    }
    // The work has stopped: nothing is "now" or still to come.
    if p.status != "stopped" {
        let mut steps = steps_of(&p);
        steps.retain(|s| s.state != "next");
        if let Some(last) = steps.last_mut().filter(|s| s.state == "now") {
            last.state = "done".into();
        }
        p.steps = serde_json::to_string(&steps).unwrap_or_else(|_| "[]".into());
    }
    p.question = None;
    p.updated_at = now;
    storage.pickup_put(&p);
}

/// What the settle step saw of one hand-over's work, for `observe`.
pub struct Seen<'a> {
    pub task_id: &'a str,
    pub title: &'a str,
    pub agent_id: &'a str,
    /// The hand-over's window: from a little before it to the agent's next one.
    pub from: i64,
    pub to: i64,
    pub status: &'a crate::agents::AgentStatus,
    pub jobs: &'a [crate::loop_settle::JobSeen],
    /// The agent's coding job, when it is in the window.
    pub code: Option<&'a serde_json::Value>,
    pub chat: &'a [crate::agents::AgentTurn],
    /// "working" | "needs_ok" while it runs.
    pub live: Option<&'a str>,
}

/// The agent's work on a pick-up, as the settle step read it: the job it
/// started (its id kept once seen, so later reads are exact), its steps, the
/// skill it followed, and whether it is at work or waits on the person.
pub fn observe(storage: &Storage, s: &Seen, now: i64) {
    let Some(mut p) = agent_row(storage, s.task_id, s.agent_id) else { return };
    let before = p.clone();
    let raw: Vec<&serde_json::Value> = s.status.task.iter().chain(s.status.tasks.iter()).collect();
    let id_of = |v: &serde_json::Value| v.get("id").and_then(|x| x.as_str()).map(str::to_string).filter(|x| !x.is_empty());
    let code_id = s.code.and_then(id_of);
    if p.job_id.is_none() {
        p.job_id = s.jobs.iter().map(|j| j.id.clone()).find(|id| !id.is_empty()).or(code_id.clone());
    }
    // The live copy first: it carries the list and the wait.
    let job = p.job_id.as_deref().and_then(|id| raw.iter().find(|v| id_of(v).as_deref() == Some(id)).copied());
    let code = s.code.filter(|_| p.job_id.is_some() && p.job_id == code_id);
    let steps = match (job, code) {
        (Some(j), _) => steps_of_job(j),
        (None, Some(c)) => steps_of_code(c),
        _ => steps_of_chat(s.chat, s.title, s.from, s.to, s.live == Some("working")),
    };
    if !steps.is_empty() {
        p.steps = serde_json::to_string(&steps).unwrap_or_else(|_| "[]".into());
    }
    if p.skill.is_none() {
        let read_in_window = s.status.skills_read.iter().find_map(|v| {
            let at = v.get("at").and_then(|x| x.as_str()).and_then(iso_ms)?;
            (at >= s.from && at < s.to).then(|| skill_of(v)).flatten()
        });
        let skill = job.and_then(skill_of_job).or(read_in_window).or_else(|| steps.iter().find_map(|st| skill_from_line(&st.text)));
        p.skill = skill.and_then(|k| serde_json::to_string(&k).ok());
    }
    if let Some((n, total)) = job.and_then(counts_of) {
        p.step_n = Some(n);
        p.step_total = Some(total);
    }
    let moving = matches!(p.status.as_str(), "picked_up" | "in_progress" | "needs_input");
    match s.live {
        Some("working") if moving => {
            p.status = "in_progress".into();
            p.question = None;
        }
        Some("needs_ok") if moving => {
            p.status = "needs_input".into();
            p.question = question_of(job, s.chat, s.from, s.to);
        }
        _ => {}
    }
    if p != before {
        p.updated_at = now;
        storage.pickup_put(&p);
    }
}

fn skill_of(v: &serde_json::Value) -> Option<SkillRef> {
    let title = v.get("title").and_then(|x| x.as_str()).map(str::trim).filter(|t| !t.is_empty())?;
    let text = |k: &str| v.get(k).and_then(|x| x.as_str()).filter(|x| !x.is_empty()).map(str::to_string);
    Some(SkillRef { id: text("id"), title: title.to_string(), version: v.get("version").and_then(|x| x.as_i64()), from_agent_id: text("from_agent_id"), from_agent_name: text("from_agent_name") })
}

/// The skill a job followed: the row's own (`skill`), else the step that
/// carries it.
fn skill_of_job(j: &serde_json::Value) -> Option<SkillRef> {
    j.get("skill").filter(|k| !k.is_null()).and_then(skill_of).or_else(|| {
        j.get("steps")?.as_array()?.iter().find_map(|st| st.get("skills")?.as_array()?.iter().find_map(skill_of))
    })
}

/// Jobs from before the server named the skill: its own fixed line,
/// "Using what I learned before: Title (v3)". The title and version only.
pub fn skill_from_line(line: &str) -> Option<SkillRef> {
    let rest = line.trim().strip_prefix("Using what I learned before: ")?;
    let first = rest.split(", ").next()?.trim();
    let (title, version) = match first.rsplit_once(" (v") {
        Some((t, v)) => (t.trim(), v.trim_end_matches(')').parse::<i64>().ok()),
        None => (first, None),
    };
    (!title.is_empty()).then(|| SkillRef { id: None, title: title.to_string(), version, from_agent_id: None, from_agent_name: None })
}

/// A list job's progress: (done, of how many).
fn counts_of(j: &serde_json::Value) -> Option<(i64, i64)> {
    let list = j.get("items").and_then(|x| x.as_array()).filter(|l| !l.is_empty()).or_else(|| j.get("subtasks").and_then(|x| x.as_array()).filter(|l| !l.is_empty()))?;
    let done = list.iter().filter(|i| i.get("state").and_then(|s| s.as_str()) == Some("done")).count();
    Some((done as i64, list.len() as i64))
}

fn running(state: &str) -> bool {
    state == "running" || state.starts_with("waiting_") || matches!(state, "starting" | "working" | "waiting" | "pushing")
}

fn stopped(state: &str) -> bool {
    matches!(state, "failed" | "stopped")
}

fn when_of(v: Option<&serde_json::Value>) -> Option<String> {
    let v = v?;
    v.as_str().and_then(iso_ms).or_else(|| v.as_i64()).map(ms_iso)
}

/// The steps as the page lists them: each done, the last one now while the
/// work runs, or stopped when it stopped. Pure.
pub fn finish_steps(mut steps: Vec<StepItem>, state: &str) -> Vec<StepItem> {
    if steps.len() > STEPS_MAX {
        steps.drain(..steps.len() - STEPS_MAX);
    }
    if let Some(last) = steps.last_mut() {
        if running(state) {
            last.state = "now".into();
        } else if stopped(state) {
            last.state = "stopped".into();
        }
    }
    steps
}

/// A browser or Edits job's own steps ({at, what}), then, while it runs,
/// the parts of its list not reached yet as "next".
fn steps_of_job(j: &serde_json::Value) -> Vec<StepItem> {
    let state = j.get("state").and_then(|s| s.as_str()).unwrap_or("");
    let list: Vec<StepItem> = j
        .get("steps")
        .and_then(|x| x.as_array())
        .map(|a| a.iter().filter_map(|st| Some(StepItem { at: when_of(st.get("at")), text: plain(st.get("what")?.as_str()?, 160), state: "done".into() })).filter(|s| !s.text.is_empty()).collect())
        .unwrap_or_default();
    let mut steps = finish_steps(list, state);
    if running(state) {
        steps.extend(next_of(j));
    }
    steps
}

/// The parts of the job's own list it has not reached: the people or
/// things of a list job, else the sites of a job split in parts. Only what
/// the job lists itself; its plan's prose is not matched against the steps
/// done (that would be guessing). Pure.
pub fn next_of(j: &serde_json::Value) -> Vec<StepItem> {
    let todo = |key: &str, name: &str| -> Vec<StepItem> {
        j.get(key)
            .and_then(|x| x.as_array())
            .map(|a| {
                a.iter()
                    .filter(|i| i.get("state").and_then(|s| s.as_str()) == Some("todo"))
                    .filter_map(|i| i.get(name).and_then(|n| n.as_str()).map(|n| plain(n, 160)).filter(|n| !n.is_empty()))
                    .take(NEXT_MAX)
                    .map(|text| StepItem { at: None, text, state: "next".into() })
                    .collect()
            })
            .unwrap_or_default()
    };
    let items = todo("items", "name");
    if items.is_empty() {
        todo("subtasks", "goal")
    } else {
        items
    }
}

/// A coding job's steps ({at, text}).
fn steps_of_code(c: &serde_json::Value) -> Vec<StepItem> {
    let list: Vec<StepItem> = c
        .get("steps")
        .and_then(|x| x.as_array())
        .map(|a| a.iter().filter_map(|st| Some(StepItem { at: when_of(st.get("at")), text: plain(st.get("text")?.as_str()?, 160), state: "done".into() })).filter(|s| !s.text.is_empty()).collect())
        .unwrap_or_default();
    finish_steps(list, c.get("state").and_then(|s| s.as_str()).unwrap_or(""))
}

fn turn_ms(t: &crate::agents::AgentTurn) -> i64 {
    iso_ms(&t.at).unwrap_or(0)
}

/// The agent's turns for this hand-over: from Jelly's own message for the
/// loop when it is there, else the window's start (as `loop_settle`).
fn turns_for<'a>(chat: &'a [crate::agents::AgentTurn], title: &str, from: i64, to: i64) -> impl Iterator<Item = &'a crate::agents::AgentTurn> {
    let marker = format!("open loop \"{}\"", title.trim());
    let anchor = chat.iter().filter(|t| t.role == "user" && !title.trim().is_empty() && t.text.contains(&marker)).map(turn_ms).filter(|a| *a >= from && *a < to).max();
    let from = anchor.unwrap_or(from);
    chat.iter().filter(move |t| (from..to).contains(&turn_ms(t)))
}

/// With no job seen: the agent's progress lines and replies in its chat.
/// Pure, for the tests.
pub fn steps_of_chat(chat: &[crate::agents::AgentTurn], title: &str, from: i64, to: i64, working: bool) -> Vec<StepItem> {
    let list: Vec<StepItem> = turns_for(chat, title, from, to)
        .filter(|t| t.role != "user" && t.ack != Some(true))
        .filter_map(|t| {
            let first = t.text.lines().find(|l| !l.trim().is_empty())?;
            Some(StepItem { at: when_of(Some(&serde_json::json!(t.at))), text: plain(first, 160), state: "done".into() })
        })
        .collect();
    finish_steps(list, if working { "running" } else { "" })
}

/// What the work waits on them for: the job's own question, else the
/// agent's last question card or line.
fn question_of(job: Option<&serde_json::Value>, chat: &[crate::agents::AgentTurn], from: i64, to: i64) -> Option<String> {
    let asked = job.and_then(|j| j.get("awaiting")).and_then(|a| a.get("question").and_then(|q| q.as_str()).or_else(|| a.as_str())).map(str::to_string);
    let said = || {
        turns_for(chat, "", from, to).filter(|t| t.role != "user" && t.step != Some(true) && t.ack != Some(true)).last().map(|t| {
            t.card.as_ref().and_then(|c| c.get("title")).and_then(|x| x.as_str()).filter(|_| t.card.as_ref().and_then(|c| c.get("kind")).and_then(|k| k.as_str()) == Some("question")).map(str::to_string).unwrap_or_else(|| t.text.clone())
        })
    };
    asked.filter(|q| !q.trim().is_empty()).or_else(said).map(|q| plain(&q, 300)).filter(|q| !q.is_empty())
}

// ---- connected apps (bot_handin.rs) ---------------------------------------------------------------------

fn app_row(storage: &Storage, task_id: &str, from: &str, statuses: &[&str]) -> Option<PickupRow> {
    storage.pickups_for_task(task_id).into_iter().find(|p| p.agent_kind.as_deref() == Some("app") && p.agent_name.as_deref() == Some(from) && statuses.contains(&p.status.as_str()))
}

fn new_app_row(storage: &Storage, task: &Task, from: &str, now: i64) -> PickupRow {
    PickupRow {
        id: format!("app:{}:{now}", task.id),
        run_id: None,
        task_id: task.id.clone(),
        title: task.description.clone(),
        seen_at: now,
        picked_at: Some(now),
        agent_name: Some(from.to_string()),
        agent_kind: Some("app".into()),
        status: "in_progress".into(),
        context: serde_json::to_string(&vec![task_context(storage, task)]).unwrap_or_else(|_| "[]".into()),
        steps: "[]".into(),
        updated_at: now,
        ..Default::default()
    }
}

/// A connected app said it is working on the loop.
pub fn app_started(storage: &Storage, task: &Task, from: &str, now: i64) {
    if app_row(storage, &task.id, from, &["picked_up", "in_progress"]).is_some() {
        return;
    }
    storage.pickup_put(&new_app_row(storage, task, from, now));
}

/// The app's work on the loop ended with nothing handed in
/// (`local_runner.rs`): the page says why, and no longer shows it at work.
pub fn app_stopped(storage: &Storage, task_id: &str, from: &str, why: &str, now: i64) {
    if let Some(p) = app_row(storage, task_id, from, &["picked_up", "in_progress"]) {
        storage.pickup_put(&PickupRow { status: "stopped".into(), reason: Some(why.to_string()), updated_at: now, ..p });
    }
}

/// A connected app handed in what it made: it waits for their OK, the
/// result in the loop's chat.
pub fn app_handed_in(storage: &Storage, task: &Task, from: &str, summary: &str, chat_id: &str, now: i64) {
    let p = app_row(storage, &task.id, from, &["picked_up", "in_progress", "ready"]).unwrap_or_else(|| new_app_row(storage, task, from, now));
    storage.pickup_put(&PickupRow { status: "ready".into(), result_text: Some(plain(summary, 400)), result_at: Some(now), chat_id: Some(chat_id.to_string()).filter(|c| !c.is_empty()), updated_at: now, ..p });
}

// ---- what agents read on this Mac (line.rs) ----------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ReadKind {
    /// A memory search: the top results it saw.
    Search,
    /// One memory opened in full by its ref.
    Open,
    /// One of Smart Jelly's own reads (open loops, notes, a day).
    Tool,
}

/// What an agent read, attached to the pick-up it was working on then:
/// the one handed to that agent, or, from a server that does not say which
/// agent asked, the only one at work. Runs off the agents' socket.
pub fn note_read(storage: &Storage, agent_id: Option<&str>, kind: ReadKind, asked: &str, answer: &str, now: i64) {
    let refs: Vec<String> = match kind {
        ReadKind::Open if !answer.trim().is_empty() && !answer.starts_with("Nothing is stored") => vec![asked.trim().to_string()],
        ReadKind::Open => Vec::new(),
        ReadKind::Search | ReadKind::Tool => refs_in(answer).into_iter().take(SEARCH_REFS).collect(),
    };
    if refs.is_empty() {
        return;
    }
    let at_work: Vec<PickupRow> = storage
        .pickups_with_status(&["picked_up", "in_progress", "needs_input"])
        .into_iter()
        .filter(|p| p.agent_kind.as_deref() == Some("agent") && p.picked_at.is_some_and(|at| at <= now + SAME_MS && now - at <= READ_WINDOW_MS))
        .collect();
    let target = match agent_id {
        Some(a) => at_work.into_iter().find(|p| p.agent_id.as_deref() == Some(a)),
        None if at_work.len() == 1 => at_work.into_iter().next(),
        None => None,
    };
    let Some(mut p) = target else { return };
    let from = if kind == ReadKind::Open { "read" } else { "search" };
    let mut ctx = context_of(&p);
    let was = ctx.clone();
    for r in refs {
        if let Some(item) = ref_item(storage, &r, from, now) {
            merge_context(&mut ctx, item);
        }
    }
    if ctx != was {
        p.context = serde_json::to_string(&ctx).unwrap_or_else(|_| "[]".into());
        p.updated_at = now;
        storage.pickup_put(&p);
    }
}

// ---- keeping rows true -------------------------------------------------------------------------------

/// A loop closed or dismissed since: its open rows say so.
pub fn reconcile(storage: &Storage, now: i64) {
    for p in storage.pickups_with_status(&ACTIVE) {
        let Some(t) = storage.get_task(&p.task_id) else { continue };
        match t.status.as_str() {
            "done" => {
                let result = p.result_text.clone().or_else(|| t.completion_understanding.clone().or(t.completion_evidence.clone()).map(|r| plain(&r, 400)));
                let at = t.completed_at.unwrap_or(now);
                storage.pickup_put(&PickupRow { status: "done".into(), result_at: p.result_at.or(Some(at)).filter(|_| result.is_some()), result_text: result, done_at: Some(at), question: None, updated_at: now, ..p });
            }
            "dismissed" => storage.pickup_put(&PickupRow { status: "discarded".into(), question: None, updated_at: now, ..p }),
            _ => {}
        }
    }
    one_open_row_a_loop(storage);
}

/// Once, after the update: the passes on record (the last 30), what the
/// settle step judged, the connected apps' marks and the person's discards,
/// so the page is not empty. Rows already written are kept.
pub fn backfill_once(storage: &Storage, now: i64) {
    if storage.get_string_setting(BACKFILL_KEY, "") == "done" {
        return;
    }
    let mut reports = crate::dream::history(storage);
    reports.reverse();
    let latest = crate::dream::report(storage);
    for r in reports.iter().chain(std::iter::once(&latest)) {
        sync_report(storage, r, r.ended_at.max(r.started_at), now);
    }
    for (task_id, s) in crate::loop_settle::all(storage) {
        match (s.live.as_deref(), s.verdict.as_deref()) {
            (Some(live), _) => {
                if let Some(mut p) = agent_row(storage, &task_id, &s.agent_id).filter(|p| p.status == "picked_up") {
                    p.status = if live == "needs_ok" { "needs_input" } else { "in_progress" }.into();
                    p.updated_at = now;
                    storage.pickup_put(&p);
                }
            }
            (None, Some(v)) => settled(storage, &task_id, &s.agent_id, v, s.why.as_deref().unwrap_or(""), s.at),
            _ => {}
        }
    }
    let (starts, handins) = crate::bot_handin::records(storage);
    let mut marks: Vec<(i64, bool, String, crate::bot_handin::Mark)> = starts.into_iter().map(|(id, m)| (m.at, false, id, m)).chain(handins.into_iter().map(|(id, m)| (m.at, true, id, m))).collect();
    marks.sort_by_key(|m| m.0);
    for (at, handed, task_id, m) in marks {
        let Some(t) = storage.get_task(&task_id) else { continue };
        if handed {
            let chat = crate::loop_owner::chat_for(storage, &task_id, false).ok().flatten().unwrap_or_default();
            app_handed_in(storage, &t, &m.from, m.summary.as_deref().unwrap_or(""), &chat, at);
        } else {
            app_started(storage, &t, &m.from, at);
        }
    }
    for (task_id, at) in crate::dream::not_needed(storage) {
        for p in storage.pickups_for_task(&task_id).into_iter().filter(|p| p.agent_kind.as_deref() != Some("app") && p.picked_at.is_some_and(|x| x <= at) && p.status != "done" && p.status != "discarded") {
            storage.pickup_put(&PickupRow { status: "discarded".into(), updated_at: now, ..p });
        }
    }
    reconcile(storage, now);
    storage.set_string_setting(BACKFILL_KEY, "done");
}

// ---- the page's read ---------------------------------------------------------------------------------

fn item_of(p: PickupRow, marks: &HashMap<String, String>) -> DreamItem {
    let agent = p.agent_kind.clone().map(|k| ItemAgent {
        id: p.agent_id.clone(),
        name: p.agent_name.clone().filter(|n| !n.trim().is_empty()).unwrap_or_else(|| match k.as_str() {
            "jelly" => "Jelly".into(),
            "app" => "A connected app".into(),
            _ => "An agent".into(),
        }),
        mark: if k == "agent" { p.agent_id.as_ref().and_then(|id| marks.get(id).cloned()) } else { None },
        kind: k,
    });
    let context = context_of(&p).into_iter().map(|c| ContextOut { kind: c.kind, label: c.label, reference: c.reference }).collect();
    let steps = steps_of(&p);
    DreamItem {
        skill: p.skill.as_deref().and_then(|s| serde_json::from_str(s).ok()),
        result: p.result_text.clone().filter(|t| !t.trim().is_empty()).map(|text| ItemResult { text, at: p.result_at.or(p.done_at).map(ms_iso) }),
        picked_at: p.picked_at.map(ms_iso),
        id: p.id,
        task_id: p.task_id,
        run_id: p.run_id,
        title: p.title,
        agent,
        status: p.status,
        reason: p.reason,
        question: p.question,
        context,
        steps,
        step_n: p.step_n,
        step_total: p.step_total,
        chat_id: p.chat_id,
    }
}

fn run_of(r: DreamRunRow) -> DreamRun {
    DreamRun { id: r.run_id, at: ms_iso(r.at), checked: r.checked, picked: r.picked, stopped_reason: r.stopped_reason }
}

/// The page's read: "now" (the latest pass, and anything earlier still with
/// someone) or "history" (what is over, newest first, a page at a time
/// before `before`). `agents`: the list in memory, for the tiles' marks.
pub fn work(storage: &Storage, agents: &[crate::agents::Agent], scope: &str, before: Option<&str>) -> Result<DreamWork, String> {
    let marks: HashMap<String, String> = agents.iter().filter(|a| !a.mark.trim().is_empty()).map(|a| (a.id.clone(), a.mark.clone())).collect();
    let (rows, has_older, latest) = match scope {
        "now" => {
            let latest = storage.dream_run_latest();
            let mut rows = latest.as_ref().map(|r| storage.pickups_in_run(&r.run_id)).unwrap_or_default();
            for p in storage.pickups_with_status(&ACTIVE) {
                if !rows.iter().any(|x| x.id == p.id) {
                    rows.push(p);
                }
            }
            rows.sort_by(|a, b| b.seen_at.cmp(&a.seen_at).then_with(|| b.id.cmp(&a.id)));
            (rows, false, latest)
        }
        "history" => {
            let before = match before.map(str::trim).filter(|b| !b.is_empty()) {
                Some(b) => iso_ms(b).ok_or("That time could not be read. Try again.")?,
                None => i64::MAX,
            };
            let mut rows = storage.pickups_before(&FINISHED, before, PAGE + 50);
            // A page never splits rows seen at the same moment: "Show older"
            // starts before that moment.
            let mut end = rows.len().min(PAGE);
            while end > 0 && end < rows.len() && rows[end].seen_at == rows[end - 1].seen_at {
                end += 1;
            }
            let older = rows.len() > end;
            rows.truncate(end);
            (rows, older, None)
        }
        _ => return Err("Choose now or history.".into()),
    };
    let mut run_ids: Vec<String> = rows.iter().filter_map(|p| p.run_id.clone()).collect();
    if let Some(l) = &latest {
        run_ids.insert(0, l.run_id.clone());
    }
    let mut seen = std::collections::HashSet::new();
    run_ids.retain(|id| seen.insert(id.clone()));
    let mut runs: Vec<DreamRun> = run_ids.iter().filter_map(|id| storage.dream_run_get(id)).map(run_of).collect();
    runs.sort_by(|a, b| b.at.cmp(&a.at));
    let kept = crate::loop_owner::given(storage);
    let given = rows
        .iter()
        .filter_map(|p| {
            let name = p.agent_name.as_deref().filter(|n| !n.trim().is_empty())?;
            let (line, why) = given_words(p, name, kept.get(&p.task_id))?;
            Some((p.id.clone(), GivenOut { line, why }))
        })
        .collect();
    Ok(DreamWork { items: rows.into_iter().map(|p| item_of(p, &marks)).collect(), runs, has_older, given, default_agent_id: crate::agents::default_agent_id() })
}

// ---- commands ----------------------------------------------------------------------------------------

/// The Dream page's data. Local rows only: the page
/// opens at once. Work still at it asks the settle step to look again,
/// behind the answer.
#[tauri::command(async)]
pub fn dream_work(app: AppHandle, scope: String, before: Option<String>) -> Result<DreamWork, String> {
    let storage = app.state::<Storage>();
    let now = crate::jobs::now_ms();
    backfill_once(&storage, now);
    reconcile(&storage, now);
    let agents = crate::agents::last_agents().unwrap_or_default();
    let out = work(&storage, &agents, scope.trim(), before.as_deref())?;
    if out.items.iter().any(|i| matches!(i.status.as_str(), "picked_up" | "in_progress" | "needs_input")) {
        crate::loop_settle::soon(&app);
    }
    Ok(out)
}

/// One of an agent's own skills, whole, for "Open skill". The text is the
/// skill as the agent keeps it now (a newer run may have rewritten it).
#[tauri::command]
pub async fn dream_skill(agent_id: String, skill_id: String) -> Result<crate::agents::AgentSkill, String> {
    // No account: the agents' skills are kept on this computer
    // (local_skills.rs), with those brought in from the person's other AI apps.
    if crate::own_ai::server_off() {
        let app = crate::agents::app().ok_or("This skill can't be opened just now. Try again in a moment.")?;
        let storage = app.state::<Storage>();
        let own = crate::local_skills::all_of(&storage, &agent_id).into_iter().find(|s| s.id == skill_id);
        return own.or_else(|| crate::local_skills::find_to_read(&storage, &skill_id).map(|(_, _, s)| s)).ok_or_else(|| "This skill isn't kept any more.".to_string());
    }
    match crate::agents::agent_skills(agent_id).await? {
        Some(list) => list.into_iter().find(|s| s.id == skill_id).ok_or_else(|| "This skill isn't kept any more.".to_string()),
        None => Err("This skill can't be opened just now. Try again in a moment.".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agents::{Agent, AgentStatus, AgentTurn};

    fn task(s: &Storage, text: &str, app: &str) -> Task {
        s.insert_task(text, None, None, app, None, "", None, None, "high", None)
    }

    fn made(t: &Task, state: &str, agent: Option<&str>, at: i64) -> Made {
        Made { task_id: t.id.clone(), title: t.description.clone(), kind: "docs".into(), state: state.into(), agent_id: agent.map(str::to_string), agent_name: agent.map(|_| "Docs Maker".to_string()), what: "The revised deck".into(), at }
    }

    fn left(t: &Task, reason: &str, why: &str) -> Left {
        Left { task_id: t.id.clone(), title: t.description.clone(), reason: reason.into(), why: why.into(), chat_id: None }
    }

    fn agent(id: &str, mark: &str) -> Agent {
        Agent { id: id.into(), name: "Docs Maker".into(), mark: mark.into(), may_google: false, may_inbox: false, may_card: false, may_memory: false, agent_email: None, state: "idle".into(), last_line: None, last_at: None, created_at: String::new(), updated_at: String::new(), brief: String::new() }
    }

    fn status(task: Option<serde_json::Value>, tasks: Vec<serde_json::Value>, skills_read: Vec<serde_json::Value>) -> AgentStatus {
        AgentStatus { agent: agent("a1", "#346FEE"), task, logins: vec![], tasks, skills_read, handoffs: vec![] }
    }

    fn turn(id: &str, role: &str, text: &str, at: &str, step: bool) -> AgentTurn {
        AgentTurn { id: id.into(), role: role.into(), text: text.into(), chips: None, card: None, image: None, step: step.then_some(true), mark: None, ack: None, at: at.into() }
    }

    const T0: i64 = 1_764_000_000_000;

    /// When Jelly gave a task to another agent, the row says
    /// "<Agent>, given by Jelly" with a Why line.
    #[test]
    fn a_task_jelly_gave_on_says_who_has_it_given_by_jelly_and_why() {
        use crate::loop_owner::{note_given, Given};
        let s = Storage::in_memory_for_tests();
        let t = task(&s, "List on Launch Board", "Smart Jelly");
        // Dream gave it to the default agent; the row is Jelly's own.
        let mut m = made(&t, "started", Some("jelly"), T0);
        m.agent_name = Some("Jelly".into());
        let r = Report { started_at: T0, made: vec![m], ..Default::default() };
        sync_report(&s, &r, T0, T0);
        let own = work(&s, &[], "now", None).unwrap();
        assert_eq!((own.items[0].agent.as_ref().unwrap().name.as_str(), own.given.len()), ("Jelly", 0));
        // Jelly gave it on: the same row is App Growth's, with why.
        let at = T0 + 20_000;
        given_on(&s, &t.id, "jelly", "growth", "App Growth", at, at);
        note_given(&s, &t.id, Given { agent_id: "growth".into(), by: "Jelly".into(), why: "It has a skill for Launch Board listings and is free now.".into(), at, from_at: T0 });
        let w = work(&s, &[], "now", None).unwrap();
        assert_eq!(w.items.len(), 1, "one row a loop");
        let a = w.items[0].agent.as_ref().unwrap();
        assert_eq!((a.id.as_deref(), a.name.as_str(), w.items[0].status.as_str()), (Some("growth"), "App Growth", "picked_up"));
        assert_eq!(w.given.get(&w.items[0].id), Some(&GivenOut { line: "App Growth, given by Jelly".into(), why: Some("It has a skill for Launch Board listings and is free now.".into()) }));
        // The pass's report read again does not hand the row back to Jelly,
        // and the settle step's own row for the new agent is this one.
        sync_report(&s, &r, T0 + 60_000, T0 + 60_000);
        handed_over(&s, &t, "growth", "App Growth", at, T0 + 70_000);
        let rows = s.pickups_for_task(&t.id);
        assert_eq!((rows.len(), rows[0].agent_id.as_deref()), (1, Some("growth")));
        // A later hand-over of the same loop is not "given by Jelly".
        let later = PickupRow { picked_at: Some(at + 3_600_000), ..rows[0].clone() };
        assert_eq!(given_words(&later, "App Growth", crate::loop_owner::given(&s).get(&t.id)), None);
        // Nor is another agent's row, or Jelly's own.
        let other = PickupRow { agent_id: Some("code".into()), ..rows[0].clone() };
        assert_eq!(given_words(&other, "Code Helper", crate::loop_owner::given(&s).get(&t.id)), None);
        assert_eq!(given_words(&rows[0], "Jelly", crate::loop_owner::given(&s).get(&t.id)), None);
        assert_eq!(given_words(&rows[0], "App Growth", None), None);
    }

    /// Every loop a pass looked at gets one
    /// row in that pass; a hand-over is picked up, a loop left is skipped
    /// with why, or waits on them with the question.
    #[test]
    fn a_loop_handed_over_in_a_chat_gets_a_row_once() {
        let s = Storage::in_memory_for_tests();
        let t = task(&s, "Make new pitch the standard product answer", "Jelly Voice");
        handed_over(&s, &t, "a1", "Code Helper", T0, T0 + 5);
        handed_over(&s, &t, "a1", "Code Helper", T0, T0 + 900_000);
        let rows = s.pickups_for_task(&t.id);
        assert_eq!(rows.len(), 1, "once a hand-over");
        assert_eq!((rows[0].status.as_str(), rows[0].agent_name.as_deref(), rows[0].run_id.as_deref()), ("picked_up", Some("Code Helper"), None));
        // The settle step's verdict lands on it, and it is not made again.
        settled(&s, &t.id, "a1", "needs_ok", "The change is ready.", T0 + 60_000);
        handed_over(&s, &t, "a1", "Code Helper", T0, T0 + 1_000_000);
        let rows = s.pickups_for_task(&t.id);
        assert_eq!((rows.len(), rows[0].status.as_str()), (1, "ready"));
        // A Dream hand-over already has its row.
        let u = task(&s, "Fix the inbox scroll", "Smart Jelly");
        sync_report(&s, &Report { started_at: T0, made: vec![made(&u, "started", Some("a3"), T0)], ..Default::default() }, T0, T0);
        handed_over(&s, &u, "a3", "Docs Maker", T0, T0 + 10);
        assert_eq!(s.pickups_for_task(&u.id).len(), 1);
        // A closed loop gets none.
        let c = task(&s, "Old thing", "Smart Jelly");
        s.update_task_status(&c.id, "done");
        handed_over(&s, &s.get_task(&c.id).unwrap(), "a1", "Code Helper", T0, T0);
        assert!(s.pickups_for_task(&c.id).is_empty());
    }

    #[test]
    fn a_loop_waiting_on_the_person_has_one_row_however_many_passes_ask() {
        let s = Storage::in_memory_for_tests();
        let hour = 3_600_000;
        let a = task(&s, "Launch it on Scrolllaunch too.", "Smart Jelly");
        let b = task(&s, "Integrate the docs API", "Smart Jelly");
        // Five passes each ask about both loops.
        for n in 0..5 {
            let at = T0 + n * hour;
            sync_report(&s, &Report { started_at: at, left: vec![left(&a, "needs_say", "Which product?"), left(&b, "needs_say", "Which account?")], ..Default::default() }, at, at);
        }
        let now = work(&s, &[], "now", None).unwrap();
        let asks: Vec<&str> = now.items.iter().filter(|i| i.status == "needs_input").map(|i| i.task_id.as_str()).collect();
        assert_eq!(asks.len(), 2, "one row a loop: {asks:?}");
        assert!(now.items.iter().all(|i| i.run_id.as_deref() == Some(run_id(T0 + 4 * hour).as_str())), "the newest ask is the one kept");

        // An agent takes the first loop: its hand-over is the loop's only row,
        // and a later pass asking again adds none.
        let at = T0 + 5 * hour;
        sync_report(&s, &Report { started_at: at, made: vec![made(&a, "started", Some("a1"), at)], left: vec![left(&b, "needs_say", "Which account?")], ..Default::default() }, at, at);
        let at = T0 + 6 * hour;
        sync_report(&s, &Report { started_at: at, left: vec![left(&a, "needs_say", "Which product?"), left(&b, "needs_say", "Which account?")], ..Default::default() }, at, at);
        reconcile(&s, at);
        let now = work(&s, &[], "now", None).unwrap();
        let of = |t: &Task| now.items.iter().filter(|i| i.task_id == t.id).map(|i| i.status.clone()).collect::<Vec<_>>();
        assert_eq!(of(&a), vec!["picked_up"], "held by an agent: not asked about again");
        assert_eq!(of(&b), vec!["needs_input"]);
    }

    /// A reply from the phone once said "Sent. Jelly picks it
    /// up again." while the loop stayed under Needs your input with the same
    /// question. The look that asked closes; an agent's hand-over is not
    /// touched, and another loop's question stays.
    #[test]
    fn an_answered_question_leaves_needs_your_input() {
        let s = Storage::in_memory_for_tests();
        let a = task(&s, "Launch it on Scrolllaunch too.", "Smart Jelly");
        let b = task(&s, "Integrate the docs API", "Smart Jelly");
        let c = task(&s, "Fix the pairing screen", "Smart Jelly");
        sync_report(&s, &Report { started_at: T0, made: vec![made(&c, "started", Some("a1"), T0)], left: vec![left(&a, "needs_say", "Which product?"), left(&b, "needs_say", "Which account?")], ..Default::default() }, T0, T0);
        // The agent's own row waits on the person too.
        let mut held = s.pickups_for_task(&c.id).remove(0);
        held.status = "needs_input".into();
        held.question = Some("Which screen?".into());
        s.pickup_put(&held);

        assert!(answered(&s, &a.id, T0 + 5));
        let row = s.pickups_for_task(&a.id).remove(0);
        assert_eq!((row.status.as_str(), row.question.as_deref(), row.reason.as_deref()), ("skipped", None, Some(ANSWERED)));
        assert_eq!(s.pickups_for_task(&b.id)[0].status, "needs_input", "another loop's question stays");
        // A hand-over is the agent's: nothing here closes it.
        assert!(answered(&s, &c.id, T0 + 6));
        assert_eq!(s.pickups_for_task(&c.id)[0].status, "needs_input");
        // Nothing asking is still nothing asking.
        assert!(answered(&s, &a.id, T0 + 7));
        let now = work(&s, &[], "now", None).unwrap();
        assert!(!now.items.iter().any(|i| i.task_id == a.id && i.status == "needs_input"));
    }

    #[test]
    fn a_pass_writes_one_row_per_loop_and_a_run() {
        let s = Storage::in_memory_for_tests();
        let deck = task(&s, "Send the client the revised pricing deck", "Slack");
        let promise = task(&s, "Keep the client updated", "Zoom");
        let video = task(&s, "Edit the onboarding video", "Notes");
        let r = Report {
            started_at: T0,
            ended_at: T0 + 60_000,
            looked: 3,
            made: vec![made(&deck, "started", Some("a1"), T0 + 10_000)],
            left: vec![left(&promise, "no_agent_needed", "It is a promise to keep them posted."), left(&video, "needs_say", "Which folder holds the footage?")],
            ..Default::default()
        };
        sync_report(&s, &r, T0 + 20_000, T0 + 20_000);
        let run = run_id(T0);
        assert_eq!(s.dream_run_get(&run), Some(DreamRunRow { run_id: run.clone(), at: T0, checked: Some(3), picked: Some(1), stopped_reason: None }));
        let p = s.pickup_get(&format!("{run}:{}", deck.id)).unwrap();
        assert_eq!((p.status.as_str(), p.agent_id.as_deref(), p.agent_kind.as_deref(), p.picked_at), ("picked_up", Some("a1"), Some("agent"), Some(T0 + 10_000)));
        let ctx = context_of(&p);
        assert_eq!(ctx.len(), 1);
        assert_eq!(ctx[0].kind, "chat");
        let q = s.pickup_get(&format!("{run}:{}", promise.id)).unwrap();
        assert_eq!((q.status.as_str(), q.reason.as_deref(), q.picked_at), ("skipped", Some("It is a promise to keep them posted."), None));
        let v = s.pickup_get(&format!("{run}:{}", video.id)).unwrap();
        assert_eq!((v.status.as_str(), v.question.as_deref(), v.reason.as_deref()), ("needs_input", Some("Which folder holds the footage?"), None));
        assert_eq!(context_of(&v)[0].label, format!("Your note, {}", crate::episodes::clock_date(video.created_at)));

        // Saved again (every log line saves the report): nothing changes.
        let before = s.pickup_get(&p.id).unwrap();
        sync_report(&s, &r, T0 + 90_000, T0 + 90_000);
        assert_eq!(s.pickup_get(&p.id).unwrap(), before);
        assert_eq!(s.pickup_get(&q.id).unwrap().seen_at, T0 + 20_000);

        // "Make an agent for this" on the loop left: the same row becomes a hand-over.
        let mut r2 = r.clone();
        r2.left.retain(|l| l.task_id != video.id);
        r2.made.push(Made { kind: "video".into(), ..made(&video, "started", Some("a2"), T0 + 3_600_000) });
        sync_report(&s, &r2, T0 + 3_600_000, T0 + 3_600_000);
        let v = s.pickup_get(&v.id).unwrap();
        assert_eq!((v.status.as_str(), v.agent_id.as_deref(), v.question.as_deref()), ("picked_up", Some("a2"), None));
        assert_eq!(context_of(&v).len(), 1, "the loop's source stays");

        // A pass that stopped partway says so.
        sync_report(&s, &Report { stopped: true, ..r.clone() }, T0, T0);
        assert_eq!(s.dream_run_get(&run).unwrap().stopped_reason.as_deref(), Some(STOPPED_PARTWAY));
        // Plan and month limits are skipped with a plain why; a draft is ready.
        let mut r3 = Report { started_at: T0 + 86_400_000, ..Default::default() };
        let other = task(&s, "Reply to the venue", "Gmail");
        r3.made = vec![made(&promise, "needs_plan", None, T0 + 86_400_000), Made { what: "Thanks, Friday works.".into(), ..made(&other, "drafted", None, T0 + 86_400_000) }];
        sync_report(&s, &r3, T0 + 86_400_000, T0 + 86_400_000);
        let run3 = run_id(T0 + 86_400_000);
        let np = s.pickup_get(&format!("{run3}:{}", promise.id)).unwrap();
        assert_eq!((np.status.as_str(), np.agent_kind.as_deref()), ("skipped", None));
        assert!(np.reason.unwrap().contains("Plus and Pro"));
        let dr = s.pickup_get(&format!("{run3}:{}", other.id)).unwrap();
        assert_eq!((dr.status.as_str(), dr.agent_kind.as_deref(), dr.agent_name.as_deref(), dr.result_text.as_deref()), ("ready", Some("jelly"), Some("Jelly"), Some("Thanks, Friday works.")));
    }

    /// The settle step's word moves a pick-up: at work, waiting on them,
    /// ready, done, or stopped; the person's discard and a closed loop too.
    #[test]
    fn a_pick_up_moves_with_the_work_and_the_person() {
        let s = Storage::in_memory_for_tests();
        let t = task(&s, "Draft the pricing deck", "Slack");
        sync_report(&s, &Report { started_at: T0, made: vec![made(&t, "started", Some("a1"), T0)], ..Default::default() }, T0, T0);
        let id = format!("{}:{}", run_id(T0), t.id);
        let at = |m: i64| ms_iso(T0 + m * 60_000);
        let job = serde_json::json!({ "id": "j1", "title": "Make the deck", "state": "running", "started_at": T0 + 60_000,
            "steps": [{ "at": at(1), "what": "Made a plan" }, { "at": at(2), "what": "Using what I learned before: Pricing decks (v2)", "skills": [{ "id": "k1", "title": "Pricing decks", "version": 2 }] }, { "at": at(3), "what": "Opened the template" }],
            "items": [{ "name": "Cover", "state": "done" }, { "name": "Prices", "state": "doing" }, { "name": "Terms", "state": "todo" }] });
        let st = status(Some(job.clone()), vec![], vec![]);
        let jobs = vec![crate::loop_settle::JobSeen { id: "j1".into(), title: "Make the deck".into(), state: "running".into(), started: T0 + 60_000, ended: None, outcome: String::new() }];
        let seen = Seen { task_id: &t.id, title: &t.description, agent_id: "a1", from: T0 - 600_000, to: i64::MAX, status: &st, jobs: &jobs, code: None, chat: &[], live: Some("working") };
        observe(&s, &seen, T0 + 200_000);
        let p = s.pickup_get(&id).unwrap();
        assert_eq!((p.status.as_str(), p.job_id.as_deref(), p.step_n, p.step_total), ("in_progress", Some("j1"), Some(1), Some(3)));
        let steps = steps_of(&p);
        // The list's parts not reached yet come after, greyed out on the page.
        assert_eq!(steps.iter().map(|s| s.state.as_str()).collect::<Vec<_>>(), vec!["done", "done", "now", "next"]);
        assert_eq!(steps[2].text, "Opened the template");
        assert_eq!((steps[3].text.as_str(), steps[3].at.as_deref()), ("Terms", None));
        assert_eq!(serde_json::from_str::<SkillRef>(p.skill.as_deref().unwrap()).unwrap(), SkillRef { id: Some("k1".into()), title: "Pricing decks".into(), version: Some(2), from_agent_id: None, from_agent_name: None });

        // The job is kept by its id: a later job of the agent's is not this one.
        let later = serde_json::json!({ "id": "j9", "title": "Something else", "state": "running", "started_at": T0 + 900_000, "steps": [{ "at": at(15), "what": "Other work" }] });
        let st2 = status(Some(later), vec![serde_json::json!({ "id": "j1", "state": "waiting_yes", "started_at": ms_iso(T0 + 60_000), "steps": job["steps"].clone(), "awaiting": { "question": "Send the deck to the client?" } })], vec![]);
        let seen = Seen { status: &st2, live: Some("needs_ok"), ..seen };
        observe(&s, &seen, T0 + 300_000);
        let p = s.pickup_get(&id).unwrap();
        assert_eq!((p.status.as_str(), p.job_id.as_deref(), p.question.as_deref()), ("needs_input", Some("j1"), Some("Send the deck to the client?")));
        assert!(steps_of(&p).iter().all(|s| s.text != "Other work"));

        settled(&s, &t.id, "a1", "needs_ok", "A deck waits for you \u{2014} look before it goes.", T0 + 400_000);
        let p = s.pickup_get(&id).unwrap();
        assert_eq!((p.status.as_str(), p.result_text.as_deref(), p.question.as_deref()), ("ready", Some("A deck waits for you, look before it goes."), None));
        assert!(steps_of(&p).iter().all(|s| s.state == "done"), "nothing is now or next once it stopped");

        // Completed but the loop is still open: ready; once closed, done.
        settled(&s, &t.id, "a1", "completed", "Sent after you said yes.", T0 + 500_000);
        assert_eq!(s.pickup_get(&id).unwrap().status, "ready");
        s.update_task_status(&t.id, "done");
        settled(&s, &t.id, "a1", "completed", "Sent after you said yes.", T0 + 600_000);
        let p = s.pickup_get(&id).unwrap();
        assert_eq!((p.status.as_str(), p.done_at), ("done", Some(T0 + 600_000)));
        // Another agent's verdict never moves it.
        settled(&s, &t.id, "a2", "not_done", "x", T0);
        assert_eq!(s.pickup_get(&id).unwrap().status, "done");

        // Work that came to nothing stops, its last step marked so.
        let u = task(&s, "Fix the inbox scroll", "Smart Jelly");
        sync_report(&s, &Report { started_at: T0 + 1, made: vec![made(&u, "started", Some("a3"), T0)], ..Default::default() }, T0, T0);
        let uid = format!("{}:{}", run_id(T0 + 1), u.id);
        let chat = vec![
            turn("1", "user", "Fix it.\n\nThis is for my open loop \"Fix the inbox scroll\" (Dream, while I'm away).", &at(0), false),
            turn("2", "agent", "Reading the inbox code", &at(1), true),
            turn("3", "agent", "Changed the scroll handler.\nMore detail here.", &at(2), false),
        ];
        let st3 = status(None, vec![], vec![serde_json::json!({ "id": "k7", "title": "Inbox fixes", "version": 4, "at": at(1) }), serde_json::json!({ "id": "old", "title": "Before", "version": 1, "at": ms_iso(T0 - 86_400_000) })]);
        observe(&s, &Seen { task_id: &u.id, title: &u.description, agent_id: "a3", from: T0 - 600_000, to: i64::MAX, status: &st3, jobs: &[], code: None, chat: &chat, live: Some("working") }, T0 + 180_000);
        let p = s.pickup_get(&uid).unwrap();
        assert_eq!(steps_of(&p).iter().map(|s| (s.text.as_str(), s.state.as_str())).collect::<Vec<_>>(), vec![("Reading the inbox code", "done"), ("Changed the scroll handler.", "now")]);
        assert_eq!(serde_json::from_str::<SkillRef>(p.skill.as_deref().unwrap()).unwrap().id.as_deref(), Some("k7"));
        settled(&s, &u.id, "a3", "not_done", "The coding job stopped before it finished.", T0 + 400_000);
        let p = s.pickup_get(&uid).unwrap();
        assert_eq!((p.status.as_str(), p.reason.as_deref()), ("stopped", Some("The coding job stopped before it finished.")));
        assert_eq!(steps_of(&p).last().unwrap().state, "stopped");

        // The person's discard, and a loop dismissed or closed by them.
        let w = task(&s, "Write the launch post", "Slack");
        let x = task(&s, "Book the venue", "Gmail");
        sync_report(&s, &Report { started_at: T0 + 2, made: vec![made(&w, "started", Some("a4"), T0), made(&x, "started", Some("a5"), T0)], ..Default::default() }, T0, T0);
        discarded(&s, &w.id, T0 + 5);
        assert_eq!(s.pickup_get(&format!("{}:{}", run_id(T0 + 2), w.id)).unwrap().status, "discarded");
        s.mark_task_auto_completed(&x.id, "Booked for Friday", Some("You booked the venue for Friday."));
        reconcile(&s, T0 + 10);
        let p = s.pickup_get(&format!("{}:{}", run_id(T0 + 2), x.id)).unwrap();
        assert_eq!((p.status.as_str(), p.result_text.as_deref()), ("done", Some("You booked the venue for Friday.")));
    }

    #[test]
    fn a_connected_app_starts_and_hands_in() {
        let s = Storage::in_memory_for_tests();
        let t = task(&s, "Write the launch post", "Slack");
        app_started(&s, &t, "Notes Helper", T0);
        app_started(&s, &t, "Notes Helper", T0 + 5);
        let rows = s.pickups_for_task(&t.id);
        assert_eq!(rows.len(), 1, "one start is one row");
        assert_eq!((rows[0].status.as_str(), rows[0].agent_kind.as_deref(), rows[0].run_id.as_deref()), ("in_progress", Some("app"), None));
        app_handed_in(&s, &t, "Notes Helper", "Drafted the post", "chat-1", T0 + 60_000);
        let rows = s.pickups_for_task(&t.id);
        assert_eq!(rows.len(), 1);
        assert_eq!((rows[0].status.as_str(), rows[0].result_text.as_deref(), rows[0].chat_id.as_deref()), ("ready", Some("Drafted the post"), Some("chat-1")));
        // Through bot_handin itself.
        let u = task(&s, "Draft the FAQ", "Slack");
        crate::bot_handin::start(&s, "notes-helper", &u.id, T0).unwrap();
        assert_eq!(s.pickups_for_task(&u.id)[0].status, "in_progress");
        crate::bot_handin::hand_in(&s, "notes-helper", &u.id, "Wrote the FAQ", "# FAQ", T0 + 1).unwrap();
        let p = &s.pickups_for_task(&u.id)[0];
        assert_eq!((p.status.as_str(), p.agent_name.as_deref()), ("ready", Some("Notes Helper")));
        assert!(p.chat_id.is_some());
    }

    /// The loop's source in plain words, and the ref the app opens.
    #[test]
    fn context_labels_say_where_a_loop_came_from() {
        let s = Storage::in_memory_for_tests();
        let mk = |text: &str, app: &str, title: Option<&str>, contact: Option<&str>| {
            let t = s.insert_task(text, None, None, app, title, "", None, None, "high", None);
            Task { contact: contact.map(str::to_string), ..t }
        };
        let d = |t: &Task| crate::episodes::clock_date(t.created_at);
        let call = mk("Send the pricing", "Zoom", Some("Zoom Meeting"), Some("Sherman Hale"));
        let c = source_item(&call, None, Some("call"), Some(("m1".into(), "Zoom with Sherman".into())));
        assert_eq!((c.kind.as_str(), c.label.clone(), c.reference.as_deref()), ("meeting", format!("Call with Sherman Hale, {}", d(&call)), Some("meeting:m1")));
        let mail = mk("Fix the crash", "Gmail", Some("Bug report from a tester"), Some("Ana"));
        let c = source_item(&mail, Some(42), None, None);
        assert_eq!((c.kind.as_str(), c.label.clone(), c.reference.as_deref()), ("mail", format!("Bug report from a tester, Mail, {}", d(&mail)), Some("event:42")));
        let chat = mk("Share the deck", "WhatsApp", None, Some("Rowan"));
        assert_eq!(source_item(&chat, None, None, None).label, format!("Chat with Rowan, WhatsApp, {}", d(&chat)));
        let note = mk("Make a comparison video", "Jelly Voice", None, None);
        let c = source_item(&note, None, None, None);
        assert_eq!((c.kind.as_str(), c.label.clone()), ("note", format!("Your note, {}", d(&note))));
        let web = mk("Apply to the program", "Google Chrome", Some("Apply \u{2014} Accelerator"), None);
        let c = source_item(&web, None, None, None);
        assert_eq!((c.kind.as_str(), c.label.clone()), ("web", format!("Apply, Accelerator, {}", d(&web))));
        let doc = mk("Finish the spec", "Notion", Some("Spec"), None);
        assert_eq!(source_item(&doc, None, None, None).kind, "file");
        for c in [&call, &mail, &chat, &note, &web, &doc] {
            let l = source_item(c, None, None, None).label;
            assert!(!l.contains('\u{2014}') && !l.contains('\u{2013}'), "{l}");
        }
        // The repository a code loop went to.
        let folders = vec![crate::coding::Folder { name: "jelly-windows".into(), path: "/w/jelly-windows".into() }, crate::coding::Folder { name: "jelly-line".into(), path: "/w/jelly-line".into() }];
        let r = repo_item(&folders, Some("jelly-windows"), T0).unwrap();
        assert_eq!((r.kind.as_str(), r.label.as_str(), r.reference.as_deref()), ("repo", "jelly-windows repository", Some("/w/jelly-windows")));
        assert!(repo_item(&folders, None, T0).is_none(), "two folders and none named: not guessed");
        assert!(repo_item(&folders[..1], None, T0).is_some());
        // Refs in a tool's answer.
        assert_eq!(refs_in("ref: meeting:abc\n[Meeting] x\n---\nref: event:12\n- 1 Nov [Note] y  (ref: note:n-1)\nref: event:12"), vec!["meeting:abc", "event:12", "note:n-1"]);
        assert!(refs_in("no refs here, ref: nothing").is_empty());
    }

    /// What the agent read is kept against the pick-up it was working on,
    /// once each, the loop's source first, at most eight.
    #[test]
    fn what_an_agent_read_is_attached_to_its_pick_up() {
        let s = Storage::in_memory_for_tests();
        let t = task(&s, "Send the pricing", "Slack");
        let now = crate::jobs::now_ms();
        sync_report(&s, &Report { started_at: now - 1, made: vec![made(&t, "started", Some("a1"), now - 60_000)], ..Default::default() }, now, now);
        s.conn_for_tests().execute("INSERT INTO meeting_notes (id, service, title, started_at, ended_at) VALUES ('m1', 'Zoom', 'Zoom with Sherman', ?1, ?2)", rusqlite::params![now - 86_400_000, now - 86_000_000]).unwrap();
        note_read(&s, Some("a1"), ReadKind::Open, "meeting:m1", "Meeting: Zoom with Sherman\n...", now);
        note_read(&s, Some("a1"), ReadKind::Open, "meeting:m1", "Meeting: Zoom with Sherman\n...", now + 1);
        note_read(&s, Some("other"), ReadKind::Open, "meeting:m1", "Meeting", now);
        note_read(&s, Some("a1"), ReadKind::Open, "meeting:gone", "Nothing is stored under \"meeting:gone\" any more", now);
        let p = &s.pickups_for_task(&t.id)[0];
        let ctx = context_of(p);
        assert_eq!(ctx.iter().map(|c| (c.from.as_str(), c.reference.clone())).collect::<Vec<_>>(), vec![("task", None), ("read", Some("meeting:m1".into()))]);
        assert!(ctx[1].label.starts_with("Zoom with Sherman, "));
        // From an older server that does not say which agent: the only one at work.
        s.conn_for_tests().execute("INSERT INTO meeting_notes (id, service, title, started_at, ended_at) VALUES ('m2', 'Meet', 'Google Meet with Sinead', ?1, ?1)", [now]).unwrap();
        note_read(&s, None, ReadKind::Search, "pricing", "2 result(s)\n\nref: meeting:m2\n[Meeting] x\n\n---\n\nref: person:p1\n[Person] y", now);
        assert_eq!(context_of(&s.pickups_for_task(&t.id)[0]).len(), 3, "a person is not a source");
        // Never past eight; a full read takes a search result's place.
        let mut list = vec![ContextItem { kind: "chat".into(), label: "src".into(), reference: None, from: "task".into(), at: None }];
        for i in 0..10 {
            merge_context(&mut list, ContextItem { kind: "note".into(), label: format!("s{i}"), reference: Some(format!("note:s{i}")), from: "search".into(), at: None });
        }
        assert_eq!(list.len(), CONTEXT_MAX);
        merge_context(&mut list, ContextItem { kind: "meeting".into(), label: "r".into(), reference: Some("meeting:r".into()), from: "read".into(), at: None });
        assert_eq!(list.len(), CONTEXT_MAX);
        assert_eq!((list[0].from.as_str(), list[1].from.as_str()), ("task", "read"));
        merge_context(&mut list, ContextItem { kind: "note".into(), label: "s3".into(), reference: Some("note:s3".into()), from: "read".into(), at: None });
        assert_eq!(list.iter().filter(|c| c.reference.as_deref() == Some("note:s3")).count(), 1, "kept once, now as read");
    }

    /// After the update the page is not empty: the passes on record, the
    /// settle step's verdicts, the apps' marks and the person's discards.
    #[test]
    fn the_backfill_fills_the_page_from_what_was_kept_once() {
        let s = Storage::in_memory_for_tests();
        let a = task(&s, "Send the pricing deck", "Slack");
        let b = task(&s, "Keep the client posted", "Zoom");
        let c = task(&s, "Cut the launch reel", "Notes");
        let d = task(&s, "Write the launch post", "Slack");
        let old = Report { started_at: T0, ended_at: T0 + 1_000, looked: 2, made: vec![made(&a, "started", Some("a1"), T0 + 100)], left: vec![left(&b, "no_agent_needed", "")], ..Default::default() };
        let new = Report { started_at: T0 + 86_400_000, ended_at: T0 + 86_401_000, looked: 1, made: vec![Made { kind: "video".into(), ..made(&c, "started", Some("a2"), T0 + 86_400_100) }], ..Default::default() };
        s.set_string_setting("dream_history", &serde_json::to_string(&vec![new.clone(), old.clone()]).unwrap());
        s.set_string_setting("dream_report", &serde_json::to_string(&new).unwrap());
        let settled_map = serde_json::json!({ a.id.clone(): { "agent_id": "a1", "handed_at": T0 + 100, "verdict": "needs_ok", "why": "A deck waits for you.", "seen": "x", "at": T0 + 5_000 } });
        s.set_string_setting("loop_settled", &settled_map.to_string());
        s.set_string_setting("bot_handins", &serde_json::json!({ d.id.clone(): { "from": "Notes Helper", "at": T0 + 2_000, "summary": "Drafted the post" } }).to_string());
        s.set_string_setting("dream_not_needed", &serde_json::json!({ c.id.clone(): T0 + 86_500_000 }).to_string());
        backfill_once(&s, T0 + 90_000_000);
        let get = |r: i64, t: &Task| s.pickup_get(&format!("{}:{}", run_id(r), t.id)).unwrap();
        assert_eq!((get(T0, &a).status.as_str(), get(T0, &a).result_text.as_deref()), ("ready", Some("A deck waits for you.")));
        assert_eq!(get(T0, &b).status, "skipped");
        assert_eq!(get(T0, &b).seen_at, T0 + 1_000);
        assert_eq!(get(T0 + 86_400_000, &c).status, "discarded");
        assert_eq!(s.pickups_for_task(&d.id)[0].status, "ready");
        assert_eq!(s.dream_run_latest().unwrap().run_id, run_id(T0 + 86_400_000));
        // Once: a second call writes nothing over later changes.
        settled(&s, &a.id, "a1", "not_done", "Stopped.", T0 + 6_000);
        backfill_once(&s, T0 + 90_000_000);
        assert_eq!(get(T0, &a).status, "stopped");
    }

    /// The page's read, in the exact shape Dream.tsx reads.
    #[test]
    fn the_command_shapes_now_and_history_for_the_page() {
        let s = Storage::in_memory_for_tests();
        let mut tasks = Vec::new();
        for i in 0..25 {
            tasks.push(task(&s, &format!("Loop {i}"), "Slack"));
        }
        // An older pass: one still at work, the rest left (finished).
        let old = Report {
            started_at: T0,
            looked: 24,
            made: vec![made(&tasks[0], "started", Some("a1"), T0 + 10)],
            left: tasks[1..24].iter().map(|t| left(t, "skip", "Only you can do this.")).collect(),
            ..Default::default()
        };
        sync_report(&s, &old, T0 + 20, T0 + 20);
        // Make the left rows' times distinct but for a tie at the page's edge.
        for (i, t) in tasks[1..24].iter().enumerate() {
            let mut p = s.pickup_get(&format!("{}:{}", run_id(T0), t.id)).unwrap();
            p.seen_at = T0 + 100 + if i >= 2 && i <= 4 { 2 } else { i as i64 };
            s.pickup_put(&p);
        }
        let latest = Report { started_at: T0 + 86_400_000, looked: 1, made: vec![made(&tasks[24], "started", Some("a2"), T0 + 86_400_010)], ..Default::default() };
        sync_report(&s, &latest, T0 + 86_400_020, T0 + 86_400_020);
        let agents = vec![agent("a2", "#346FEE")];

        let now = work(&s, &agents, "now", None).unwrap();
        assert_eq!(now.items.iter().map(|i| i.task_id.clone()).collect::<Vec<_>>(), vec![tasks[24].id.clone(), tasks[0].id.clone()]);
        assert!(!now.has_older);
        assert_eq!(now.runs.iter().map(|r| r.id.clone()).collect::<Vec<_>>(), vec![run_id(T0 + 86_400_000), run_id(T0)]);
        let first = &now.items[0];
        assert_eq!(first.agent, Some(ItemAgent { id: Some("a2".into()), name: "Docs Maker".into(), mark: Some("#346FEE".into()), kind: "agent".into() }));
        assert_eq!(first.picked_at.as_deref(), Some(ms_iso(T0 + 86_400_010).as_str()));
        assert!(first.picked_at.as_deref().unwrap().ends_with('Z'));

        // The JSON the page reads: every field by its name, "ref" spelled so.
        let v = serde_json::to_value(&now).unwrap();
        let item = &v["items"][0];
        for k in ["id", "task_id", "run_id", "title", "picked_at", "agent", "status", "reason", "question", "skill", "context", "steps", "step_n", "step_total", "result", "chat_id"] {
            assert!(item.get(k).is_some(), "missing {k}");
        }
        assert!(item["context"][0].get("ref").is_some() && item["context"][0].get("from").is_none());
        assert!(v.get("has_older").is_some() && v["runs"][0].get("stopped_reason").is_some() && v["runs"][0].get("checked").is_some());

        // History: 20 a page, newest first, never splitting a moment.
        let h = work(&s, &agents, "history", None).unwrap();
        assert!(h.items.iter().all(|i| i.status == "skipped"));
        // Rows 19 to 21 share one moment: the page takes all three.
        assert_eq!(h.items.len(), 21);
        assert!(h.has_older);
        assert!(h.items.windows(2).all(|w| s.pickup_get(&w[0].id).unwrap().seen_at >= s.pickup_get(&w[1].id).unwrap().seen_at));
        let last = h.items.last().unwrap();
        let last_at = s.pickup_get(&last.id).unwrap().seen_at;
        let older = work(&s, &agents, "history", Some(&ms_iso(last_at))).unwrap();
        assert_eq!(h.items.len() + older.items.len(), 23);
        assert!(!older.has_older);
        assert!(older.items.iter().all(|i| !h.items.iter().any(|x| x.id == i.id)));
        assert!(work(&s, &agents, "history", Some("not a time")).is_err());
        assert!(work(&s, &agents, "later", None).is_err());

        // Finished, it moves from now to history.
        settled(&s, &tasks[0].id, "a1", "not_done", "Nothing came of it.", T0 + 86_500_000);
        let now = work(&s, &agents, "now", None).unwrap();
        assert_eq!(now.items.len(), 1);
        // It was seen first, so it is on the older page.
        let older = work(&s, &agents, "history", Some(&ms_iso(last_at))).unwrap();
        assert!(older.items.iter().any(|i| i.task_id == tasks[0].id && i.status == "stopped" && i.reason.as_deref() == Some("Nothing came of it.")));
    }

    #[test]
    fn an_old_jobs_skill_line_is_read_for_its_title_and_version() {
        assert_eq!(skill_from_line("Using what I learned before: Export Luma guest lists (v3), Order lunch (v1)"), Some(SkillRef { id: None, title: "Export Luma guest lists".into(), version: Some(3), from_agent_id: None, from_agent_name: None }));
        assert_eq!(skill_from_line("Opened lu.ma"), None);
        assert_eq!(left_status("needs_say", ""), ("needs_input", None, Some("This needs your say before I start.".into())));
        for (_, r, q) in ["chat", "agent", "doing", "depends", "no_agent_needed", "ready", "done", "skip", "needs_setup"].map(|r| left_status(r, "")) {
            let t = r.or(q).unwrap();
            assert!(!t.contains('\u{2014}') && !t.contains('\u{2013}'), "{t}");
        }
    }
}
