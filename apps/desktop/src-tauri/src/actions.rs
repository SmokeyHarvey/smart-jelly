//! Things Jelly does on the reader's behalf, in their Google account: a Slides
//! deck, a Doc, a calendar event, an email. (Google Tasks was dropped the
//! same day: Open Loops is the to-do list.)
//!
//! Nothing is ever done straight from a question. The model can only
//! PROPOSE (`memory_tools`' create_* / draft_email tools land here): the
//! proposal is shown as a card under the answer, with exactly what will be
//! created or sent, and only the reader's press on that card carries it
//! out (`confirm_action`). An email can be sent or saved as a draft.
//!
//! Proposals live in memory for the life of the app: a card not confirmed
//! before a restart is gone, and must be asked for again.

use std::sync::Mutex;

use serde_json::{json, Value};
use tauri::{AppHandle, Emitter, Manager};

use crate::storage::Storage;

#[derive(serde::Serialize, serde::Deserialize, Clone, Debug)]
pub struct PendingAction {
    pub id: String,
    pub session_id: Option<String>,
    /// "slides" | "deck_update" | "doc" | "sheet" | "event" | "event_move" |
    /// "event_cancel" | "email"
    pub kind: String,
    /// One line: "Google Slides · Smart Jelly investor deck (10 slides)".
    pub title: String,
    /// What will be created or sent, in full, for the reader to check.
    pub preview: String,
    /// The thing itself, as it will be made: the side panel draws it and
    /// the reader edits it there (`edit_action`).
    pub payload: Value,
    pub created_at: i64,
    /// "proposed" | "running" | "done" | "cancelled" | "failed" | "limit"
    /// (the plan's allowance for decks and documents is used up)
    pub state: String,
    /// What happened: the error, or "Sent." / "Saved as a draft."
    pub result: Option<String>,
    /// Where the thing now lives, to open it.
    pub link: Option<String>,
    /// Jelly got this ready without being asked (`initiative.rs`): its card
    /// is kept on disk (`ready_items`), and "Not needed" stands for Cancel.
    #[serde(default)]
    pub unasked: bool,
}

static ACTIONS: Mutex<Vec<PendingAction>> = Mutex::new(Vec::new());
/// The chat the question being answered belongs to, so a proposal made by
/// a tool lands under the right answer. Set around each answer.
static CURRENT_SESSION: Mutex<Option<String>> = Mutex::new(None);

/// The question being answered in chat, for the check that typing was asked
/// for (`screen_look::may_type`).
static CURRENT_QUESTION: Mutex<Option<String>> = Mutex::new(None);

pub fn set_current_question(q: Option<String>) {
    *CURRENT_QUESTION.lock().unwrap() = q;
}

pub fn current_question() -> String {
    CURRENT_QUESTION.lock().unwrap().clone().unwrap_or_default()
}

pub fn set_current_session(session: Option<String>) {
    *CURRENT_SESSION.lock().unwrap() = session;
}

fn propose(kind: &str, title: String, preview: String, payload: Value) -> PendingAction {
    let a = PendingAction {
        id: uuid::Uuid::new_v4().to_string(),
        session_id: CURRENT_SESSION.lock().unwrap().clone(),
        kind: kind.to_string(),
        title,
        preview,
        payload,
        created_at: crate::jobs::now_ms(),
        state: "proposed".into(),
        result: None,
        link: None,
        unasked: false,
    };
    keep(a.clone());
    a
}

/// What a tool proposed, taken out of Ask Jelly's list: an agent's use of
/// the same tool has no card in that chat; its yes is asked in the agent's
/// own chat (`memory_tools::for_agent`). `Err` holds what the tool said
/// when it proposed nothing (a missing recipient, Google not connected).
pub fn proposed_by<F: FnOnce() -> String>(f: F) -> Result<PendingAction, String> {
    let before: Vec<String> = ACTIONS.lock().unwrap().iter().map(|a| a.id.clone()).collect();
    let said = f();
    let mut all = ACTIONS.lock().unwrap();
    match all.iter().position(|a| !before.contains(&a.id) && a.state == "proposed") {
        Some(i) => Ok(all.remove(i)),
        None => Err(said),
    }
}

/// Carries out what an agent proposed, after the person's yes. An email
/// is sent only when the agent's call said so and the yes was for that;
/// otherwise it is saved as a draft.
pub fn run_for_agent(storage: &Storage, a: &PendingAction, send: bool) -> String {
    if let Some(why) = over_plan(&a.kind) {
        return why;
    }
    let choice = if a.kind == "email" { Some(if send { "send" } else { "draft" }) } else { None };
    match run(storage, a, choice) {
        Ok((msg, link)) => {
            count_made(&a.kind);
            println!("[actions] {} done for an agent: {}", a.kind, a.title);
            format!("DONE: {msg} ({}).{}", a.title, link.map(|l| format!(" {l}")).unwrap_or_default())
        }
        Err(e) => {
            println!("[actions] {} failed for an agent: {e}", a.kind);
            format!("FAILED, nothing was made: {e}")
        }
    }
}

fn keep(a: PendingAction) {
    let mut all = ACTIONS.lock().unwrap();
    all.push(a);
    // Bounded: an app left open for days must not keep every proposal.
    let len = all.len();
    if len > 200 {
        all.drain(..len - 200);
    }
}

/// A draft Jelly got ready without being asked (`initiative.rs`), in a chat
/// of its own. Nothing goes out until the reader presses the button, as
/// with any proposal.
pub fn propose_unasked(session_id: &str, kind: &str, title: String, preview: String, payload: Value) -> PendingAction {
    let a = PendingAction {
        id: uuid::Uuid::new_v4().to_string(),
        session_id: Some(session_id.to_string()),
        kind: kind.to_string(),
        title,
        preview,
        payload,
        created_at: crate::jobs::now_ms(),
        state: "proposed".into(),
        result: None,
        link: None,
        unasked: true,
    };
    keep(a.clone());
    a
}

/// An unasked draft's card, kept on disk, follows every change to it.
fn mirror(app: &AppHandle, a: &PendingAction) {
    if !a.unasked {
        return;
    }
    let state = match a.state.as_str() {
        "done" => Some("done"),
        "cancelled" => Some("dismissed"),
        _ => None,
    };
    let storage = app.state::<Storage>();
    let v = serde_json::to_value(a).unwrap_or(Value::Null);
    if storage.ready_mirror_action(&a.id, &v, state, crate::jobs::now_ms()) && state.is_some() {
        let _ = app.emit("ready-changed", ());
    }
}

/// "Not needed" from the notch or the Home card: the card goes too.
pub fn cancel_unasked(app: &AppHandle, action_id: &str) {
    let out = {
        let mut all = ACTIONS.lock().unwrap();
        all.iter_mut().find(|a| a.id == action_id && a.state == "proposed").map(|a| {
            a.state = "cancelled".into();
            a.clone()
        })
    };
    if let Some(a) = out {
        let _ = app.emit("action-changed", &a);
    }
}

/// An unasked card changed by Jelly itself (an address found later): the
/// copy in memory follows, while nothing has been done with it.
pub fn replace_unasked(a: PendingAction) {
    let mut all = ACTIONS.lock().unwrap();
    if let Some(slot) = all.iter_mut().find(|x| x.id == a.id && x.state == "proposed") {
        *slot = a;
    }
}

/// The unasked cards of a chat, back from disk after a restart: the list
/// above lives only as long as the app.
fn restore(storage: &Storage, session_id: &str) {
    let saved = storage.ready_actions_for_chat(session_id);
    if saved.is_empty() {
        return;
    }
    let mut all = ACTIONS.lock().unwrap();
    for v in saved {
        let Ok(mut a) = serde_json::from_value::<PendingAction>(v) else { continue };
        if all.iter().any(|x| x.id == a.id) {
            continue;
        }
        // Quit while it was going out: it is shown as not done, to press again.
        if a.state == "running" {
            a.state = "proposed".into();
        }
        all.push(a);
    }
}

/// What the model is told after proposing: the card is waiting, nothing is
/// done yet. Said so plainly, so the answer never claims otherwise.
fn told(a: &PendingAction) -> String {
    format!(
        "PROPOSED, NOT DONE: a card now shows the user exactly this ({}) with a button to confirm. Nothing has been created or sent. \
In your answer, say in one short sentence what is ready and that they can press the button on the card to {}. Do not repeat the whole content.",
        a.title,
        match a.kind.as_str() {
            "email" => "send it or save it as a draft",
            "event" => "add it to their calendar",
            "event_move" => "move it",
            "event_cancel" => "cancel it",
            "deck_update" => "update the deck",
            _ => "create it",
        }
    )
}

fn str_arg<'a>(args: &'a Value, k: &str) -> &'a str {
    args.get(k).and_then(|v| v.as_str()).unwrap_or("").trim()
}

fn need_google(app: &str) -> Option<String> {
    match crate::google_auth::load() {
        Some(t) if !t.refresh_token.is_empty() && t.has(app) => None,
        Some(t) if !t.refresh_token.is_empty() => Some(format!(
            "Google {app} wasn't allowed when the user connected Google. Tell them to disconnect and connect again in Settings › Connected apps, ticking it."
        )),
        _ => Some("Google isn't connected. Tell the user they can connect it in Settings › Connected apps › Google apps.".into()),
    }
}

// ---- proposals (called by memory_tools) ------------------------------------------------

pub fn propose_presentation(args: &Value) -> String {
    if let Some(no) = need_google("drive") {
        return no;
    }
    let title = str_arg(args, "title");
    let slides = crate::deck::slides_from(args);
    if title.is_empty() || slides.is_empty() {
        return "create_presentation needs a title and at least one slide with a title.".into();
    }
    let theme = crate::deck::theme(str_arg(args, "theme"));
    let a = propose(
        "slides",
        format!("Google Slides · {title} ({} slides)", slides.len()),
        crate::deck::preview(theme, &slides),
        json!({ "title": title, "theme": theme.name, "image_style": str_arg(args, "image_style"), "slides": crate::deck::slides_to_json(&slides) }),
    );
    told(&a)
}

/// The deck Smart Jelly made most recently -- in this chat first, then
/// anywhere -- as (its id, its outline when still in memory).
fn last_deck() -> Option<(String, Option<Value>)> {
    let session = CURRENT_SESSION.lock().unwrap().clone();
    let all = ACTIONS.lock().unwrap();
    let made = |a: &&PendingAction| (a.kind == "slides" || a.kind == "deck_update") && a.state == "done";
    let pick = all.iter().rev().filter(made).find(|a| a.session_id == session).or_else(|| all.iter().rev().find(made))?;
    Some((crate::deck::deck_id(pick.link.as_deref()?)?, Some(pick.payload.clone())))
}

/// Rebuilds a deck Smart Jelly made, in place, under the same link. With
/// no slides given, answers with the deck as it is, so the model can write
/// the whole new version.
pub fn propose_revision(storage: &Storage, args: &Value) -> String {
    if let Some(no) = need_google("drive") {
        return no;
    }
    let given = str_arg(args, "deck");
    let (id, known) = match crate::deck::deck_id(given) {
        Some(id) => (id, None),
        None => match last_deck() {
            Some(d) => d,
            None => return "Smart Jelly hasn't made a deck it can change yet. Use create_presentation for a new one; a deck the user made themselves can't be edited.".into(),
        },
    };
    let slides = crate::deck::slides_from(args);
    if slides.is_empty() {
        let outline = match known {
            Some(p) => serde_json::to_string_pretty(&p).unwrap_or_default(),
            None => crate::deck::outline_from_google(storage, &id).unwrap_or_else(|e| format!("(couldn't read it: {e})")),
        };
        return format!(
            "The deck as it is now:\n{outline}\n\nCall revise_presentation again with the COMPLETE new version (title, theme, image_style and every slide), keeping what the user didn't ask to change."
        );
    }
    let title = str_arg(args, "title");
    let title = if title.is_empty() { known.as_ref().and_then(|p| p.get("title").and_then(|t| t.as_str())).unwrap_or("Deck").to_string() } else { title.to_string() };
    let theme = crate::deck::theme(str_arg(args, "theme"));
    let a = propose(
        "deck_update",
        format!("Google Slides · update {title} ({} slides)", slides.len()),
        crate::deck::preview(theme, &slides),
        json!({ "title": title, "theme": theme.name, "image_style": str_arg(args, "image_style"), "slides": crate::deck::slides_to_json(&slides), "replace": id }),
    );
    told(&a)
}

pub fn propose_document(args: &Value) -> String {
    if let Some(no) = need_google("drive") {
        return no;
    }
    let title = str_arg(args, "title");
    let content = args.get("content").and_then(|c| c.as_str()).unwrap_or("").trim();
    if title.is_empty() || content.is_empty() {
        return "create_document needs a title and content.".into();
    }
    let a = propose("doc", format!("Google Doc · {title}"), content.to_string(), json!({ "title": title, "content": content }));
    told(&a)
}

/// The tabs of a sheet as the model gave them: a name and rows of cells,
/// the first row the headers. Cells are text; one starting with "=" is a
/// formula. Bounded so a runaway answer can't build a huge sheet.
pub fn tabs_from(args: &Value) -> Vec<(String, Vec<Vec<String>>)> {
    let cell = |c: &Value| match c {
        Value::String(s) => s.trim().to_string(),
        Value::Number(n) => n.to_string(),
        Value::Bool(b) => b.to_string(),
        _ => String::new(),
    };
    args.get("tabs")
        .and_then(|t| t.as_array())
        .map(|tabs| {
            tabs.iter()
                .take(10)
                .enumerate()
                .filter_map(|(i, t)| {
                    let name = t.get("name").and_then(|n| n.as_str()).map(str::trim).filter(|n| !n.is_empty()).map(str::to_string).unwrap_or_else(|| format!("Sheet{}", i + 1));
                    let rows: Vec<Vec<String>> = t
                        .get("rows")
                        .and_then(|r| r.as_array())
                        .map(|rows| rows.iter().take(500).filter_map(|r| r.as_array().map(|r| r.iter().take(26).map(cell).collect())).collect())
                        .unwrap_or_default();
                    (!rows.is_empty()).then_some((name, rows))
                })
                .collect()
        })
        .unwrap_or_default()
}

fn sheet_preview(tabs: &[(String, Vec<Vec<String>>)]) -> String {
    tabs.iter()
        .map(|(name, rows)| {
            let shown: Vec<String> = rows.iter().take(12).map(|r| r.join(" | ")).collect();
            let more = if rows.len() > 12 { format!("\n… {} more rows", rows.len() - 12) } else { String::new() };
            format!("{name}\n{}{more}", shown.join("\n"))
        })
        .collect::<Vec<_>>()
        .join("\n\n")
}

pub fn propose_spreadsheet(args: &Value) -> String {
    if let Some(no) = need_google("drive") {
        return no;
    }
    let title = str_arg(args, "title");
    let tabs = tabs_from(args);
    if title.is_empty() || tabs.is_empty() {
        return "create_spreadsheet needs a title and at least one tab with rows.".into();
    }
    let rows: usize = tabs.iter().map(|(_, r)| r.len().saturating_sub(1)).sum();
    let a = propose(
        "sheet",
        format!("Google Sheets · {title} ({rows} rows)"),
        sheet_preview(&tabs),
        json!({ "title": title, "tabs": tabs.iter().map(|(n, r)| json!({ "name": n, "rows": r })).collect::<Vec<_>>() }),
    );
    told(&a)
}

pub fn propose_event(storage: &Storage, args: &Value) -> String {
    if let Some(no) = need_google("calendar") {
        return no;
    }
    use chrono::TimeZone;
    let title = str_arg(args, "title");
    let start_raw = str_arg(args, "start");
    let Some(start) = chrono::NaiveDateTime::parse_from_str(start_raw, "%Y-%m-%dT%H:%M")
        .ok()
        .and_then(|d| chrono::Local.from_local_datetime(&d).single())
    else {
        return format!("create_calendar_event needs start as YYYY-MM-DDTHH:MM in the user's time; got {start_raw:?}.");
    };
    if title.is_empty() {
        return "create_calendar_event needs a title.".into();
    }
    let minutes = args.get("duration_minutes").and_then(|d| d.as_i64()).unwrap_or(30).clamp(5, 24 * 60);
    let end = start + chrono::Duration::minutes(minutes);
    let mut invited: Vec<String> = Vec::new();
    let mut names: Vec<String> = Vec::new();
    let mut unknown: Vec<String> = Vec::new();
    let mut taken_as: Vec<String> = Vec::new();
    for who in args.get("attendees").and_then(|a| a.as_array()).into_iter().flatten().filter_map(|x| x.as_str()) {
        match address_for(storage, who) {
            Some((e, shown, note)) => {
                invited.push(e);
                names.push(shown);
                taken_as.extend(note);
            }
            None => unknown.push(who.to_string()),
        }
    }
    if !unknown.is_empty() {
        return unknown.iter().map(|who| crate::google_sync::who_is_meant(storage, who)).collect::<Vec<_>>().join("\n\n");
    }
    let video = args.get("video_call").and_then(|v| v.as_bool()).unwrap_or(!invited.is_empty());
    let description = str_arg(args, "description");
    let when = format!("{} to {}", start.format("%A %-d %B, %-I:%M %p"), end.format("%-I:%M %p"));
    let mut preview = format!("{title}\n{when}");
    if !invited.is_empty() {
        preview.push_str(&format!("\nInvites go to: {}", invited.join(", ")));
    }
    for t in &taken_as {
        preview.push_str(&format!("\n{t}"));
    }
    if video {
        preview.push_str("\nWith a Google Meet link");
    }
    if !description.is_empty() {
        preview.push_str(&format!("\n\n{description}"));
    }
    let a = propose(
        "event",
        format!("Google Calendar · {title}, {}", start.format("%a %-d %b %-I:%M %p")),
        preview,
        json!({
            "title": title, "start": start.to_rfc3339(), "end": end.to_rfc3339(), "attendees": invited,
            "names": names, "video": video, "description": description,
        }),
    );
    told(&a)
}

/// The address for a name: an exact match, else the one person the
/// evidence settles on (`google_sync::pick_person`), with a line saying
/// who they were taken to be so the card and the spoken answer show it.
/// Returns (address, the name to show for them, a line on who they were
/// taken to be when it was decided rather than matched).
fn address_for(storage: &Storage, who: &str) -> Option<(String, String, Option<String>)> {
    if who.contains('@') {
        let e = who.trim().to_lowercase();
        return Some((e.clone(), e, None));
    }
    if let Some(e) = crate::google_sync::email_for_name(storage, who) {
        return Some((e, who.trim().to_string(), None));
    }
    let (shown, email, why) = crate::google_sync::pick_person(storage, who)?;
    let why = if why.is_empty() { String::new() } else { format!(" ({why})") };
    let note = format!("\"{who}\" taken as {shown}{why}");
    Some((email, shown, Some(note)))
}

/// Talk has no card to press: the newest proposal of `kind` is carried out
/// at once, the way the button would. An event is added to the calendar;
/// an email is only ever saved as a Gmail draft from here, never sent.
/// Returns what to tell the user, or `None` when there was nothing to do.
///
/// Live 2026-10-30: in Talk, "schedule a meet with Pranav" ended with
/// "press the button on the card to add it" and no card anywhere on screen.
pub fn carry_out_spoken(storage: &Storage, kind: &str) -> Option<String> {
    let a = {
        let mut all = ACTIONS.lock().unwrap();
        let a = all.iter_mut().rev().find(|a| a.kind == kind && a.state == "proposed")?;
        a.state = "running".into();
        a.clone()
    };
    if let Some(why) = over_plan(&a.kind) {
        set_outcome(&a.id, "limit", Some(why.clone()), None);
        return Some(why);
    }
    let choice = if kind == "email" { Some("draft") } else { None };
    match run(storage, &a, choice) {
        Ok((msg, link)) => {
            count_made(&a.kind);
            println!("[actions] {} done by voice: {}", a.kind, a.title);
            set_outcome(&a.id, "done", Some(msg.clone()), link);
            let nobody = a.kind == "event" && a.payload.get("attendees").and_then(|v| v.as_array()).map_or(true, |v| v.is_empty());
            let alone = if nobody { " Nobody was invited, so no invite email and no Meet link went out; say so." } else { "" };
            Some(format!("DONE: {msg} ({}). {}{alone}", a.title, a.preview.lines().skip(1).collect::<Vec<_>>().join("; ")))
        }
        Err(e) => {
            println!("[actions] {} failed by voice: {e}", a.kind);
            set_outcome(&a.id, "failed", Some(e.clone()), None);
            Some(format!("FAILED, nothing was added: {e}"))
        }
    }
}

/// A meeting Jelly put on the calendar is a meeting like any booked by
/// mail: an open loop of kind "meeting", which is what the prep and the
/// brief are built from (`Storage::upcoming_meeting_tasks`). Only when
/// someone is invited: an event for the user alone is not a meeting.
///
/// Live 2026-10-30: "schedule a meet with Pranav" was added to the
/// calendar and appeared nowhere else; the booking path (`mail.rs`) is
/// the only thing that made meetings into loops, and it reads mail.
fn meeting_on_the_list(storage: &Storage, p: &Value) {
    let names: Vec<String> = p.get("names").and_then(|v| v.as_array()).map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect()).unwrap_or_default();
    if names.is_empty() {
        return;
    }
    let Some(start) = p.get("start").and_then(|v| v.as_str()).and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok()) else { return };
    let title = p.get("title").and_then(|v| v.as_str()).unwrap_or("Meeting").to_string();
    let m = crate::mail::BookedMeeting { with: Some(names.join(" and ")), title: title.clone(), start_ts: start.timestamp_millis(), cancelled: false, moved: false };
    crate::mail::schedule_booking(storage, "Google Calendar", &format!("{title}\nScheduled by Smart Jelly"), &m, crate::jobs::now_ms());
}

/// The card text of the newest proposal of `kind` still waiting: what the
/// spoken check reads.
pub fn newest_preview(kind: &str) -> Option<String> {
    let all = ACTIONS.lock().unwrap();
    all.iter().rev().find(|a| a.kind == kind && a.state == "proposed").map(|a| format!("{}\n{}", a.title, a.preview))
}

/// The newest proposal of `kind` withdrawn: the spoken check asked first,
/// and the next call proposes afresh.
pub fn drop_newest(kind: &str) {
    let mut all = ACTIONS.lock().unwrap();
    if let Some(a) = all.iter_mut().rev().find(|a| a.kind == kind && a.state == "proposed") {
        a.state = "cancelled".into();
    }
}

fn set_outcome(id: &str, state: &str, result: Option<String>, link: Option<String>) {
    let mut all = ACTIONS.lock().unwrap();
    if let Some(slot) = all.iter_mut().find(|x| x.id == id) {
        slot.state = state.into();
        slot.result = result;
        slot.link = link;
    }
}

/// Words that name a kind of event rather than which one: "the meeting
/// with Pranav" is found by "pranav".
const EVENT_WORDS: &[&str] = &["meeting", "meet", "call", "with", "the", "and", "event", "my", "our", "sync", "both", "all", "those", "that", "this"];

/// Events that could be the one the user named: upcoming ones on `date`
/// (or in the next two weeks) whose title or guests carry a word of what
/// they said. Gathered, not decided: more than one goes back to the model
/// to ask which.
fn events_named(storage: &Storage, what: &str, date: Option<chrono::NaiveDate>, now_ms: i64) -> Vec<crate::storage::GcalEvent> {
    let (from, to) = match date.and_then(|d| Some((crate::tasks::at_time_ms(d, 0, 0)?, crate::tasks::at_time_ms(d + chrono::Duration::days(1), 0, 0)?))) {
        Some(w) => w,
        None => (now_ms - 3_600_000, now_ms + 14 * 86_400_000),
    };
    let words: Vec<String> = what
        .to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| w.chars().count() >= 3 && !EVENT_WORDS.contains(w))
        .map(str::to_string)
        .collect();
    storage
        .gcal_events_between(from, to)
        .into_iter()
        .filter(|e| e.end_ms > now_ms && e.my_response.as_deref() != Some("declined"))
        .filter(|e| {
            let hay = format!("{} {}", e.title, e.attendee_names().join(" ")).to_lowercase();
            words.is_empty() || words.iter().any(|w| hay.contains(w.as_str()))
        })
        .collect()
}

fn event_line(e: &crate::storage::GcalEvent) -> String {
    let with = e.attendee_names();
    format!(
        "{}, {} {}{}",
        e.title,
        crate::episodes::clock_date(e.start_ms),
        crate::episodes::clock_time(e.start_ms),
        if with.is_empty() { String::new() } else { format!(" with {}", with.join(", ")) }
    )
}

/// Moving or cancelling events already on the calendar. Proposed like
/// every other change: a card in chat, carried out at once in Talk after
/// the check that nothing was misheard (`agent.rs`).
pub fn propose_change(storage: &Storage, args: &Value, now_ms: i64) -> String {
    if let Some(no) = need_google("calendar") {
        return no;
    }
    use chrono::TimeZone;
    let action = str_arg(args, "action");
    let what = str_arg(args, "event");
    if action != "move" && action != "cancel" {
        return "change_calendar_event needs action \"move\" or \"cancel\".".into();
    }
    let date = chrono::NaiveDate::parse_from_str(str_arg(args, "date"), "%Y-%m-%d").ok();
    let found = events_named(storage, what, date, now_ms);
    if found.is_empty() {
        return format!("No upcoming event on the calendar fits {what:?}{}. Check with the calendar tool, or ask the user which one.", date.map(|d| format!(" on {d}")).unwrap_or_default());
    }
    let pick = args.get("pick").and_then(|v| v.as_u64()).map(|n| n as usize);
    let every = args.get("every_match").and_then(|v| v.as_bool()).unwrap_or(false);
    let chosen: Vec<crate::storage::GcalEvent> = match pick {
        Some(n) if n >= 1 && n <= found.len() => vec![found[n - 1].clone()],
        Some(_) => return format!("pick must be between 1 and {}.", found.len()),
        None if every || found.len() == 1 => found,
        None => {
            let list: Vec<String> = found.iter().enumerate().map(|(i, e)| format!("{}. {}", i + 1, event_line(e))).collect();
            return format!(
                "Several events fit {what:?}:\n{}\nAsk the user which one (or whether all of them), then call again with pick, or every_match: true.",
                list.join("\n")
            );
        }
    };
    if action == "move" && chosen.len() != 1 {
        return "Move one event at a time: say which with pick.".into();
    }
    let events: Vec<Value> = chosen
        .iter()
        .map(|e| json!({ "id": e.id, "calendar_id": e.calendar_id, "title": e.title, "start_ms": e.start_ms, "end_ms": e.end_ms, "names": e.attendee_names() }))
        .collect();
    let a = if action == "cancel" {
        let lines: Vec<String> = chosen.iter().map(event_line).collect();
        let title = if chosen.len() == 1 { format!("Google Calendar · Cancel {}", lines[0]) } else { format!("Google Calendar · Cancel {} events", chosen.len()) };
        let guests = chosen.iter().any(|e| !e.attendee_names().is_empty());
        let preview = format!("Cancel:\n{}{}", lines.join("\n"), if guests { "\nGuests are emailed that it is cancelled." } else { "" });
        propose("event_cancel", title, preview, json!({ "events": events }))
    } else {
        let e = &chosen[0];
        let Some(start) = chrono::NaiveDateTime::parse_from_str(str_arg(args, "new_start"), "%Y-%m-%dT%H:%M")
            .ok()
            .and_then(|d| chrono::Local.from_local_datetime(&d).single())
        else {
            return "To move it, change_calendar_event needs new_start as YYYY-MM-DDTHH:MM in the user's time.".into();
        };
        let minutes = args.get("duration_minutes").and_then(|d| d.as_i64()).unwrap_or((e.end_ms - e.start_ms) / 60_000).clamp(5, 24 * 60);
        let end = start + chrono::Duration::minutes(minutes);
        let when = format!("{} to {}", start.format("%A %-d %B, %-I:%M %p"), end.format("%-I:%M %p"));
        let preview = format!(
            "Move {}\nTo {when}{}",
            event_line(e),
            if e.attendee_names().is_empty() { "" } else { "\nGuests are emailed the new time." }
        );
        propose(
            "event_move",
            format!("Google Calendar · Move {} to {}", e.title, start.format("%a %-d %b %-I:%M %p")),
            preview,
            json!({ "events": events, "start": start.to_rfc3339(), "end": end.to_rfc3339() }),
        )
    };
    told(&a)
}

/// The open loop of a meeting follows the calendar: moved with it, or
/// taken off the list when it is cancelled (the same rules as a booking
/// moved or cancelled by mail, `mail::schedule_booking`).
fn meeting_follows(storage: &Storage, ev: &Value, new_start_ms: Option<i64>) {
    let names: Vec<String> = ev.get("names").and_then(|v| v.as_array()).map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect()).unwrap_or_default();
    let title = ev.get("title").and_then(|v| v.as_str()).unwrap_or("Meeting").to_string();
    let old_start = ev.get("start_ms").and_then(|v| v.as_i64()).unwrap_or(0);
    let m = crate::mail::BookedMeeting {
        with: (!names.is_empty()).then(|| names.join(" and ")),
        title: title.clone(),
        start_ts: new_start_ms.unwrap_or(old_start),
        cancelled: new_start_ms.is_none(),
        moved: new_start_ms.is_some(),
    };
    crate::mail::schedule_booking(storage, "Google Calendar", &format!("{title}\nChanged by Smart Jelly"), &m, crate::jobs::now_ms());
}

pub fn propose_email(storage: &Storage, args: &Value) -> String {
    if let Some(no) = need_google("gmail") {
        return no;
    }
    let to_raw = str_arg(args, "to");
    let subject = str_arg(args, "subject");
    let body = args.get("body").and_then(|b| b.as_str()).unwrap_or("").trim();
    if to_raw.is_empty() || body.is_empty() {
        return "draft_email needs who it is to and a body.".into();
    }
    let mut to: Vec<String> = Vec::new();
    for who in to_raw.split([',', ';']).map(str::trim).filter(|w| !w.is_empty()) {
        match address_for(storage, who) {
            Some((e, _, _)) => to.push(e),
            None => return crate::google_sync::who_is_meant(storage, who),
        }
    }
    let subject = if subject.is_empty() { "(no subject)" } else { subject };
    // In their voice, measured on mail they wrote (never their chats); as
    // written when Jelly has too little of their mail (`your_voice.rs`).
    let (body, first_score, score) = crate::your_voice::in_their_voice(storage, &crate::your_voice::Target::email(), &format!("User: {}", current_question()), body);
    crate::your_voice::record(
        storage,
        "email",
        &crate::your_voice::Target::new("Gmail", &to.join(", ")),
        &[crate::your_voice::Ranked { text: body.clone(), score }],
        Some((args.get("body").and_then(|b| b.as_str()).unwrap_or("").trim(), first_score)),
    );
    let body = body.as_str();
    let a = propose(
        "email",
        format!("Email to {} · {subject}", to.join(", ")),
        format!("To: {}\nSubject: {subject}\n\n{body}", to.join(", ")),
        json!({ "to": to, "subject": subject, "body": body }),
    );
    told(&a)
}

// ---- carrying them out -------------------------------------------------------------------

fn b64_std(bytes: &[u8]) -> String {
    let mut s = crate::google_auth::b64url_encode(bytes).replace('-', "+").replace('_', "/");
    while s.len() % 4 != 0 {
        s.push('=');
    }
    s
}

/// An RFC 2822 message, as Gmail takes it (base64url of the whole).
pub fn raw_email(to: &[String], subject: &str, body: &str) -> String {
    crate::google_auth::b64url_encode(&mime_message(to, subject, body, &[], &[]))
}

/// A header value on one line: a line break in a subject, address or
/// file name would start a new header (a hidden Bcc) or the body.
fn one_line(v: &str) -> String {
    v.chars().map(|c| if c.is_control() { ' ' } else { c }).collect()
}

/// A header value in plain ASCII, or encoded words for anything else.
fn header_text(v: &str) -> String {
    let v = one_line(v);
    if v.is_ascii() {
        v
    } else {
        format!("=?UTF-8?B?{}?=", b64_std(v.as_bytes()))
    }
}

/// A file's type as type/subtype only; anything else goes as plain bytes,
/// so it cannot carry its own headers.
fn mime_type(v: &str) -> &str {
    let token = |s: &str| !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || "!#$&^_.+-".contains(c));
    match v.split_once('/') {
        Some((a, b)) if token(a) && token(b) => v,
        _ => "application/octet-stream",
    }
}

/// Base64 in lines of 76, as attachments are written.
fn b64_lines(bytes: &[u8]) -> String {
    let flat = b64_std(bytes);
    flat.as_bytes().chunks(76).map(|c| std::str::from_utf8(c).unwrap_or("")).collect::<Vec<_>>().join("\r\n")
}

/// A file for an email: its name, type and bytes.
pub struct Attachment {
    pub name: String,
    pub mime: String,
    pub bytes: Vec<u8>,
}

/// The whole message: the text, any extra headers (a reply's In-Reply-To
/// and References), and any files.
pub fn mime_message(to: &[String], subject: &str, body: &str, headers: &[(String, String)], files: &[Attachment]) -> Vec<u8> {
    let to: Vec<String> = to.iter().map(|t| one_line(t)).collect();
    let mut out = format!("To: {}\r\nSubject: {}\r\n", to.join(", "), header_text(subject));
    for (k, v) in headers {
        out.push_str(&format!("{}: {}\r\n", one_line(k), one_line(v)));
    }
    out.push_str("MIME-Version: 1.0\r\n");
    let text = format!("Content-Type: text/plain; charset=UTF-8\r\nContent-Transfer-Encoding: base64\r\n\r\n{}", b64_std(body.as_bytes()));
    if files.is_empty() {
        out.push_str(&text);
        return out.into_bytes();
    }
    let boundary = format!("jelly-{}", uuid::Uuid::new_v4().simple());
    out.push_str(&format!("Content-Type: multipart/mixed; boundary=\"{boundary}\"\r\n\r\n--{boundary}\r\n{text}\r\n"));
    for f in files {
        let name = header_text(&f.name.replace('"', "'"));
        out.push_str(&format!(
            "--{boundary}\r\nContent-Type: {}; name=\"{name}\"\r\nContent-Disposition: attachment; filename=\"{name}\"\r\nContent-Transfer-Encoding: base64\r\n\r\n{}\r\n",
            mime_type(&f.mime),
            b64_lines(&f.bytes)
        ));
    }
    out.push_str(&format!("--{boundary}--\r\n"));
    out.into_bytes()
}

/// Gmail's limit is 25 MB a message; base64 makes files a third bigger.
const ATTACH_MAX_BYTES: usize = 18 * 1024 * 1024;

/// The Drive files an email names (`attach`: [{id, name, mime}]), fetched:
/// a Google Doc, Sheet or Slides deck goes as a PDF, anything else as it is.
fn fetch_attachments(storage: &Storage, p: &Value) -> Result<Vec<Attachment>, String> {
    let mut out: Vec<Attachment> = Vec::new();
    let mut total = 0usize;
    for f in p.get("attach").and_then(|v| v.as_array()).into_iter().flatten() {
        let id = f.get("id").and_then(|v| v.as_str()).unwrap_or("");
        if id.is_empty() {
            continue;
        }
        let name = f.get("name").and_then(|v| v.as_str()).unwrap_or("File").to_string();
        let mime = f.get("mime").and_then(|v| v.as_str()).unwrap_or("application/octet-stream").to_string();
        let base = "https://www.googleapis.com/drive/v3/files";
        let (url, name, mime) = if mime.starts_with("application/vnd.google-apps.") {
            let pdf = if name.to_lowercase().ends_with(".pdf") { name } else { format!("{name}.pdf") };
            (format!("{base}/{}/export?mimeType=application/pdf", crate::google_sync::enc(id)), pdf, "application/pdf".to_string())
        } else {
            (format!("{base}/{}?alt=media&supportsAllDrives=true", crate::google_sync::enc(id)), name, mime)
        };
        let bytes = crate::google_sync::get_bytes(storage, &url).map_err(|e| format!("Couldn't get {name} from your Drive: {e}"))?;
        total += bytes.len();
        if total > ATTACH_MAX_BYTES {
            return Err("The files are too big to send by email together (over 18 MB). Remove one in the panel and try again.".into());
        }
        out.push(Attachment { name, mime, bytes });
    }
    Ok(out)
}

/// A reply's headers, from the message it answers: In-Reply-To and
/// References, so it lands in that thread for everyone.
fn reply_headers(storage: &Storage, base: &str, message_id: &str) -> Vec<(String, String)> {
    let url = format!("{base}/messages/{}?format=metadata&metadataHeaders=Message-ID&metadataHeaders=References", crate::google_sync::enc(message_id));
    let Ok(text) = crate::google_sync::get_raw(storage, &url) else { return Vec::new() };
    let v: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
    let header = |name: &str| {
        v.pointer("/payload/headers")
            .and_then(|h| h.as_array())
            .and_then(|h| h.iter().find(|x| x.get("name").and_then(|n| n.as_str()).is_some_and(|n| n.eq_ignore_ascii_case(name))))
            .and_then(|x| x.get("value").and_then(|v| v.as_str()))
            .map(str::to_string)
    };
    let Some(mid) = header("Message-ID") else { return Vec::new() };
    let refs = header("References").map(|r| format!("{r} {mid}")).unwrap_or_else(|| mid.clone());
    vec![("In-Reply-To".into(), mid), ("References".into(), refs)]
}

/// Sends the email or saves it as a draft, in its thread when it is a
/// reply, with its Drive files attached.
fn send_email(storage: &Storage, a: &PendingAction, choice: Option<&str>) -> Result<(String, Option<String>), String> {
    let p = &a.payload;
    let s = |k: &str| p.get(k).and_then(|v| v.as_str()).unwrap_or("").to_string();
    let to: Vec<String> = p.get("to").and_then(|v| v.as_array()).map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect()).unwrap_or_default();
    if to.is_empty() {
        return Err("Add who it goes to first.".into());
    }
    // Got ready unasked while Google isn't connected: Gmail opens with it
    // written, for the reader to send there.
    if need_google("gmail").is_some() {
        if !a.unasked {
            return Err("Google isn't connected. Connect it in Settings › Connected apps › Google apps.".into());
        }
        let url = format!(
            "https://mail.google.com/mail/?view=cm&fs=1&to={}&su={}&body={}",
            crate::google_sync::enc(&to.join(",")),
            crate::google_sync::enc(&s("subject")),
            crate::google_sync::enc(&s("body"))
        );
        open_external(&url)?;
        let files = p.get("attach").and_then(|v| v.as_array()).map(|a| a.len()).unwrap_or(0);
        let note = if files > 0 { " Attach the files there." } else { "" };
        return Ok((format!("Opened in Gmail, written and ready to send there.{note}"), None));
    }
    let base = "https://gmail.googleapis.com/gmail/v1/users/me";
    let thread_id = p.pointer("/thread/thread_id").and_then(|v| v.as_str()).filter(|t| !t.is_empty()).map(str::to_string);
    let headers = p.pointer("/thread/message_id").and_then(|v| v.as_str()).filter(|m| !m.is_empty()).map(|m| reply_headers(storage, base, m)).unwrap_or_default();
    let files = fetch_attachments(storage, p)?;
    let msg = mime_message(&to, &s("subject"), &s("body"), &headers, &files);
    let draft = choice == Some("draft");
    let done = if files.is_empty() {
        let mut m = json!({ "raw": crate::google_auth::b64url_encode(&msg) });
        if let Some(t) = &thread_id {
            m["threadId"] = json!(t);
        }
        if draft {
            crate::google_sync::send_json(storage, "POST", &format!("{base}/drafts"), &json!({ "message": m }))?
        } else {
            crate::google_sync::send_json(storage, "POST", &format!("{base}/messages/send"), &m)?
        }
    } else {
        // With files: Gmail's upload endpoint, the message whole beside its
        // thread, so a large one is not refused for size.
        let meta = match (&thread_id, draft) {
            (Some(t), true) => json!({ "message": { "threadId": t } }),
            (None, true) => json!({ "message": {} }),
            (Some(t), false) => json!({ "threadId": t }),
            (None, false) => json!({}),
        };
        let boundary = format!("jelly-up-{}", uuid::Uuid::new_v4().simple());
        let mut body = format!("--{boundary}\r\nContent-Type: application/json; charset=UTF-8\r\n\r\n{meta}\r\n--{boundary}\r\nContent-Type: message/rfc822\r\n\r\n").into_bytes();
        body.extend_from_slice(&msg);
        body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
        let path = if draft { "drafts" } else { "messages/send" };
        crate::google_sync::send_bytes(
            storage,
            &format!("https://gmail.googleapis.com/upload/gmail/v1/users/me/{path}?uploadType=multipart"),
            &format!("multipart/related; boundary={boundary}"),
            body,
        )?
    };
    if draft {
        let msg = done.pointer("/message/id").and_then(|v| v.as_str()).unwrap_or("");
        Ok(("Saved as a draft in Gmail.".into(), Some(format!("https://mail.google.com/mail/u/0/#drafts?compose={msg}"))))
    } else {
        let thread = done.get("threadId").and_then(|v| v.as_str()).unwrap_or("");
        crate::your_voice::email_sent(storage, &s("body"));
        Ok(("Sent.".into(), Some(format!("https://mail.google.com/mail/u/0/#sent/{thread}"))))
    }
}

#[cfg(windows)]
fn open_external(target: &str) -> Result<(), String> {
    crate::win_shell::open(target).map_err(|_| "couldn't open it".to_string())
}

#[cfg(not(windows))]
fn open_external(target: &str) -> Result<(), String> {
    std::process::Command::new("open").arg(target).spawn().map(|_| ()).map_err(|e| format!("couldn't open it: {e}"))
}

/// A message for a chat app Smart Jelly can't send in (X, WhatsApp...):
/// copied, and the chat opened, for the reader to paste and send.
fn copy_message(p: &Value) -> Result<(String, Option<String>), String> {
    #[cfg(not(windows))]
    use std::io::Write;
    let text = p.get("text").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
    if text.is_empty() {
        return Err("Write the message first.".into());
    }
    #[cfg(not(windows))]
    {
    let mut child = std::process::Command::new("pbcopy").stdin(std::process::Stdio::piped()).spawn().map_err(|e| format!("couldn't copy it: {e}"))?;
    child.stdin.take().ok_or("couldn't copy it")?.write_all(text.as_bytes()).map_err(|e| format!("couldn't copy it: {e}"))?;
    let _ = child.wait();
    }
    #[cfg(windows)]
    crate::win_shell::copy_text(&text)?;
    let to = p.get("to").and_then(|v| v.as_str()).unwrap_or("them");
    let app = p.get("app").and_then(|v| v.as_str()).unwrap_or("the chat");
    let url = p.get("url").and_then(|v| v.as_str()).filter(|u| u.starts_with("http"));
    let opened = match url {
        Some(u) => open_external(u).is_ok(),
        None => p
            .get("open_app")
            .and_then(|v| v.as_str())
            .filter(|a| !a.is_empty())
            .is_some_and(|a| open_app(a)),
    };
    Ok((
        if opened { format!("Copied. Paste it in your {app} chat with {to} and send.") } else { format!("Copied. Paste it in {app} to {to} and send.") },
        url.map(str::to_string),
    ))
}

/// Brings an app up by its name.
#[cfg(not(windows))]
fn open_app(name: &str) -> bool {
    std::process::Command::new("open").args(["-a", name]).spawn().is_ok()
}

/// Windows opens an app by name only when the app registered one; when
/// it did not, this says so and the message stays copied for pasting.
#[cfg(windows)]
fn open_app(name: &str) -> bool {
    crate::win_shell::open(name).is_ok()
}

fn run(storage: &Storage, a: &PendingAction, choice: Option<&str>) -> Result<(String, Option<String>), String> {
    let p = &a.payload;
    let s = |k: &str| p.get(k).and_then(|v| v.as_str()).unwrap_or("").to_string();
    match a.kind.as_str() {
        "slides" => crate::deck::build(storage, p, None),
        "deck_update" => crate::deck::build(storage, p, p.get("replace").and_then(|v| v.as_str())),
        "sheet" => {
            let tabs = tabs_from(p);
            let created = crate::google_sync::send_json(
                storage,
                "POST",
                "https://sheets.googleapis.com/v4/spreadsheets",
                &json!({
                    "properties": { "title": s("title") },
                    "sheets": tabs.iter().map(|(name, _)| json!({ "properties": { "title": name } })).collect::<Vec<_>>(),
                }),
            )?;
            let id = created.get("spreadsheetId").and_then(|v| v.as_str()).ok_or("Google didn't return the new sheet")?.to_string();
            let sheet_ids: Vec<i64> = created
                .get("sheets")
                .and_then(|v| v.as_array())
                .map(|a| a.iter().filter_map(|t| t.pointer("/properties/sheetId").and_then(|x| x.as_i64())).collect())
                .unwrap_or_default();
            // The cells, as if typed: numbers stay numbers, "=SUM(...)" a formula.
            let data: Vec<Value> = tabs
                .iter()
                .map(|(name, rows)| json!({ "range": format!("'{}'!A1", name.replace('\'', "''")), "values": rows }))
                .collect();
            crate::google_sync::send_json(
                storage,
                "POST",
                &format!("https://sheets.googleapis.com/v4/spreadsheets/{id}/values:batchUpdate"),
                &json!({ "valueInputOption": "USER_ENTERED", "data": data }),
            )?;
            // A header row that reads as one: bold, shaded, frozen; columns
            // sized to what is in them.
            let mut requests: Vec<Value> = Vec::new();
            for (sid, (_, rows)) in sheet_ids.iter().zip(tabs.iter()) {
                let cols = rows.iter().map(|r| r.len()).max().unwrap_or(1) as i64;
                requests.push(json!({ "repeatCell": {
                    "range": { "sheetId": sid, "startRowIndex": 0, "endRowIndex": 1 },
                    "cell": { "userEnteredFormat": { "textFormat": { "bold": true }, "backgroundColor": { "red": 0.95, "green": 0.93, "blue": 0.90 } } },
                    "fields": "userEnteredFormat(textFormat,backgroundColor)"
                }}));
                requests.push(json!({ "updateSheetProperties": {
                    "properties": { "sheetId": sid, "gridProperties": { "frozenRowCount": 1 } },
                    "fields": "gridProperties.frozenRowCount"
                }}));
                requests.push(json!({ "autoResizeDimensions": { "dimensions": { "sheetId": sid, "dimension": "COLUMNS", "startIndex": 0, "endIndex": cols } } }));
            }
            if !requests.is_empty() {
                let _ = crate::google_sync::send_json(storage, "POST", &format!("https://sheets.googleapis.com/v4/spreadsheets/{id}:batchUpdate"), &json!({ "requests": requests }));
            }
            Ok(("Created in your Google Sheets.".into(), Some(format!("https://docs.google.com/spreadsheets/d/{id}/edit"))))
        }
        "doc" => {
            let created = crate::google_sync::send_json(storage, "POST", "https://docs.googleapis.com/v1/documents", &json!({ "title": s("title") }))?;
            let id = created.get("documentId").and_then(|v| v.as_str()).ok_or("Google didn't return the new document")?.to_string();
            crate::google_sync::send_json(
                storage,
                "POST",
                &format!("https://docs.googleapis.com/v1/documents/{id}:batchUpdate"),
                &json!({ "requests": [{ "insertText": { "location": { "index": 1 }, "text": s("content") } }] }),
            )?;
            Ok(("Created in your Google Docs.".into(), Some(format!("https://docs.google.com/document/d/{id}/edit"))))
        }
        "event" => {
            let attendees: Vec<Value> = p.get("attendees").and_then(|v| v.as_array()).cloned().unwrap_or_default().into_iter().map(|e| json!({ "email": e })).collect();
            let mut ev = json!({
                "summary": s("title"), "description": s("description"),
                "start": { "dateTime": s("start") }, "end": { "dateTime": s("end") }, "attendees": attendees,
            });
            if p.get("video").and_then(|v| v.as_bool()).unwrap_or(false) {
                ev["conferenceData"] = json!({ "createRequest": { "requestId": a.id, "conferenceSolutionKey": { "type": "hangoutsMeet" } } });
            }
            let made = crate::google_sync::send_json(
                storage,
                "POST",
                "https://www.googleapis.com/calendar/v3/calendars/primary/events?sendUpdates=all&conferenceDataVersion=1",
                &ev,
            )?;
            if let Some(e) = crate::google_sync::gcal_from_api("primary", &made) {
                storage.upsert_gcal_event(&e);
            }
            meeting_on_the_list(storage, p);
            Ok(("Added to your Google Calendar.".into(), made.get("htmlLink").and_then(|v| v.as_str()).map(str::to_string)))
        }
        "event_cancel" => {
            let events = p.get("events").and_then(|v| v.as_array()).cloned().unwrap_or_default();
            for ev in &events {
                let (Some(id), Some(cal)) = (ev.get("id").and_then(|v| v.as_str()), ev.get("calendar_id").and_then(|v| v.as_str())) else { continue };
                crate::google_sync::send_json(
                    storage,
                    "DELETE",
                    &format!("https://www.googleapis.com/calendar/v3/calendars/{}/events/{}?sendUpdates=all", crate::google_sync::enc(cal), crate::google_sync::enc(id)),
                    &json!({}),
                )?;
                storage.delete_gcal_event(id);
                meeting_follows(storage, ev, None);
            }
            Ok((if events.len() == 1 { "Cancelled on your Google Calendar.".into() } else { format!("{} events cancelled on your Google Calendar.", events.len()) }, None))
        }
        "event_move" => {
            let ev = p.get("events").and_then(|v| v.as_array()).and_then(|a| a.first()).cloned().ok_or("Nothing to move.")?;
            let (Some(id), Some(cal)) = (ev.get("id").and_then(|v| v.as_str()), ev.get("calendar_id").and_then(|v| v.as_str())) else { return Err("Nothing to move.".into()) };
            let made = crate::google_sync::send_json(
                storage,
                "PATCH",
                &format!("https://www.googleapis.com/calendar/v3/calendars/{}/events/{}?sendUpdates=all", crate::google_sync::enc(cal), crate::google_sync::enc(id)),
                &json!({ "start": { "dateTime": s("start") }, "end": { "dateTime": s("end") } }),
            )?;
            if let Some(e) = crate::google_sync::gcal_from_api(cal, &made) {
                storage.upsert_gcal_event(&e);
            }
            let new_start = chrono::DateTime::parse_from_rfc3339(&s("start")).ok().map(|d| d.timestamp_millis());
            if new_start.is_some() {
                meeting_follows(storage, &ev, new_start);
            }
            Ok(("Moved on your Google Calendar.".into(), made.get("htmlLink").and_then(|v| v.as_str()).map(str::to_string)))
        }
        "email" => send_email(storage, a, choice),
        "message" => copy_message(p),
        other => Err(format!("Smart Jelly can't do {other:?}.")),
    }
}

// ---- the plan ----------------------------------------------------------------------------

/// Decks and documents count against the reader's plan;
/// emails and invites don't. The relay decides
/// (`/v1/actions/check`); a deck is counted only once it was made
/// (`/v1/actions/done`).
const COUNTED: &[&str] = &["slides", "deck_update", "doc", "sheet"];

/// Who is asked: the relay, when the reader uses it. Own keys lift every
/// limit, as everywhere else in the app.
fn relay() -> Option<(String, String)> {
    // Their own AI does the work, so nothing is counted on the plan.
    if crate::backend::using_own_keys() || crate::backend::own_ai_only() {
        return None;
    }
    crate::backend::session_token().map(|t| (crate::backend::proxy_base_public(), t))
}

/// One Ask Jelly answer was shown: counted once on the plan's answers
/// meter, in the background (see `openai::wire_purpose`). Never on the
/// reader's own keys, never in tests, and a relay that can't be reached
/// costs the reader nothing.
pub fn count_answer() {
    if cfg!(test) {
        return;
    }
    std::thread::spawn(|| {
        let _ = relay_post("/v1/asks/done", "answer");
    });
}

fn relay_post(path: &str, kind: &str) -> Option<(u16, Value)> {
    let (base, token) = relay()?;
    crate::rt::block_on(async {
        let res = reqwest::Client::new()
            .post(format!("{base}{path}"))
            .bearer_auth(&token)
            .json(&json!({ "kind": kind }))
            .timeout(std::time::Duration::from_secs(15))
            .send()
            .await
            .ok()?;
        let status = res.status().as_u16();
        Some((status, res.json::<Value>().await.unwrap_or(json!({}))))
    })
}

/// None: go ahead. Some(message): this month's allowance is used up, in
/// the relay's words. A relay that can't be reached doesn't stop the reader.
fn over_plan(kind: &str) -> Option<String> {
    if !COUNTED.contains(&kind) {
        return None;
    }
    match relay_post("/v1/actions/check", kind) {
        Some((429, v)) if v.get("code").and_then(|c| c.as_str()) == Some("plan_limit") => Some(
            v.get("error")
                .and_then(|e| e.as_str())
                .unwrap_or("You've reached your plan's limit for decks, docs and sheets this month. To continue, please upgrade.")
                .to_string(),
        ),
        _ => None,
    }
}

fn count_made(kind: &str) {
    if COUNTED.contains(&kind) {
        let kind = kind.to_string();
        std::thread::spawn(move || {
            let _ = relay_post("/v1/actions/done", &kind);
        });
    }
}

// ---- commands ----------------------------------------------------------------------------

/// The proposals made in one chat, newest last. An unasked draft's card
/// comes back from disk after a restart.
#[tauri::command]
pub fn pending_actions(storage: tauri::State<Storage>, session_id: String) -> Vec<PendingAction> {
    restore(&storage, &session_id);
    actions_in(&session_id)
}

fn actions_in(session_id: &str) -> Vec<PendingAction> {
    ACTIONS.lock().unwrap().iter().filter(|a| a.session_id.as_deref() == Some(session_id)).cloned().collect()
}

/// The reader pressed the card's button. `choice`: "draft" saves an email
/// instead of sending it.
#[tauri::command]
pub async fn confirm_action(app: AppHandle, id: String, choice: Option<String>) -> Result<PendingAction, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let a = {
            let mut all = ACTIONS.lock().unwrap();
            let a = all.iter_mut().find(|a| a.id == id).ok_or("That card has expired. Ask Jelly again.")?;
            // A failed one can be pressed again ("Try again").
            if a.state != "proposed" && a.state != "failed" {
                return Ok(a.clone());
            }
            // Claimed before it runs, so a double press does it once.
            a.state = "running".into();
            a.clone()
        };
        // The plan, before anything is made.
        if let Some(why) = over_plan(&a.kind) {
            let mut all = ACTIONS.lock().unwrap();
            let slot = all.iter_mut().find(|x| x.id == id).ok_or("That card has expired.")?;
            slot.state = "limit".into();
            slot.result = Some(why);
            let out = slot.clone();
            drop(all);
            let _ = app.emit("action-changed", &out);
            return Ok(out);
        }
        let storage = app.state::<Storage>();
        let outcome = run(&storage, &a, choice.as_deref());
        if outcome.is_ok() {
            count_made(&a.kind);
        }
        let mut all = ACTIONS.lock().unwrap();
        let slot = all.iter_mut().find(|x| x.id == id).ok_or("That card has expired.")?;
        match outcome {
            Ok((msg, link)) => {
                println!("[actions] {} done: {}", slot.kind, slot.title);
                slot.state = "done".into();
                slot.result = Some(msg);
                slot.link = link;
            }
            Err(e) => {
                println!("[actions] {} failed: {e}", slot.kind);
                slot.state = "failed".into();
                slot.result = Some(e);
            }
        }
        let out = slot.clone();
        drop(all);
        mirror(&app, &out);
        let _ = app.emit("action-changed", &out);
        Ok(out)
    })
    .await
    .map_err(|e| e.to_string())?
}

/// The reader changed the proposal in the side panel: a deck's theme or
/// title, a document's text, an email's recipients, subject or body, an
/// event's or task's details. Only the fields that kind has are taken, and
/// only while nothing has been done yet.
#[tauri::command]
pub fn edit_action(app: AppHandle, id: String, edit: Value) -> Result<PendingAction, String> {
    let out = edit_in(&id, &edit)?;
    mirror(&app, &out);
    Ok(out)
}

fn edit_in(id: &str, edit: &Value) -> Result<PendingAction, String> {
    let mut all = ACTIONS.lock().unwrap();
    let a = all.iter_mut().find(|a| a.id == id).ok_or("That card has expired. Ask Jelly again.")?;
    if a.state != "proposed" && a.state != "failed" {
        return Err("This has already been done, so it can't be changed here.".into());
    }
    apply_edit(a, edit)?;
    Ok(a.clone())
}

fn apply_edit(a: &mut PendingAction, edit: &Value) -> Result<(), String> {
    let text = |k: &str| edit.get(k).and_then(|v| v.as_str()).map(|v| v.trim().to_string());
    let p = &mut a.payload;
    match a.kind.as_str() {
        "slides" | "deck_update" => {
            if let Some(t) = text("theme") {
                p["theme"] = json!(crate::deck::theme(&t).name);
            }
            if let Some(t) = text("title").filter(|t| !t.is_empty()) {
                p["title"] = json!(t);
            }
            let slides = crate::deck::slides_from(p);
            let theme = crate::deck::theme(p.get("theme").and_then(|v| v.as_str()).unwrap_or(""));
            let title = p.get("title").and_then(|v| v.as_str()).unwrap_or("").to_string();
            a.title = if a.kind == "slides" {
                format!("Google Slides · {title} ({} slides)", slides.len())
            } else {
                format!("Google Slides · update {title} ({} slides)", slides.len())
            };
            a.preview = crate::deck::preview(theme, &slides);
        }
        "sheet" => {
            if let Some(v) = text("title").filter(|v| !v.is_empty()) {
                p["title"] = json!(v);
            }
            if edit.get("tabs").is_some() {
                let tabs = tabs_from(edit);
                if tabs.is_empty() {
                    return Err("A sheet needs at least one row.".into());
                }
                p["tabs"] = json!(tabs.iter().map(|(n, r)| json!({ "name": n, "rows": r })).collect::<Vec<_>>());
            }
            let tabs = tabs_from(p);
            let rows: usize = tabs.iter().map(|(_, r)| r.len().saturating_sub(1)).sum();
            a.title = format!("Google Sheets · {} ({rows} rows)", p["title"].as_str().unwrap_or(""));
            a.preview = sheet_preview(&tabs);
        }
        "doc" => {
            for k in ["title", "content"] {
                if let Some(v) = text(k).filter(|v| !v.is_empty()) {
                    p[k] = json!(v);
                }
            }
            a.title = format!("Google Doc · {}", p["title"].as_str().unwrap_or(""));
            a.preview = p["content"].as_str().unwrap_or("").to_string();
        }
        "email" => {
            if let Some(to) = edit.get("to") {
                let list: Vec<String> = match to {
                    Value::Array(v) => v.iter().filter_map(|x| x.as_str().map(|x| x.trim().to_string())).collect(),
                    Value::String(s) => s.split([',', ';']).map(|x| x.trim().to_string()).collect(),
                    _ => Vec::new(),
                };
                let list: Vec<String> = list.into_iter().filter(|x| !x.is_empty()).collect();
                if list.is_empty() || list.iter().any(|x| !x.contains('@')) {
                    return Err("Each recipient needs an email address.".into());
                }
                p["to"] = json!(list);
            }
            if let Some(v) = text("subject") {
                p["subject"] = json!(if v.is_empty() { "(no subject)".to_string() } else { v });
            }
            if let Some(v) = text("body").filter(|v| !v.is_empty()) {
                p["body"] = json!(v);
            }
            // A file taken off in the panel: the ones kept, by id.
            if let Some(keep) = edit.get("attach").and_then(|v| v.as_array()) {
                let ids: Vec<&str> = keep.iter().filter_map(|x| x.as_str()).collect();
                let kept: Vec<Value> = p.get("attach").and_then(|v| v.as_array()).cloned().unwrap_or_default().into_iter().filter(|f| f.get("id").and_then(|i| i.as_str()).is_some_and(|i| ids.contains(&i))).collect();
                p["attach"] = json!(kept);
            }
            let to: Vec<String> = p["to"].as_array().map(|v| v.iter().filter_map(|x| x.as_str().map(str::to_string)).collect()).unwrap_or_default();
            let subject = p["subject"].as_str().unwrap_or("").to_string();
            a.title = format!("Email to {} · {subject}", to.join(", "));
            a.preview = format!("To: {}\nSubject: {subject}\n\n{}", to.join(", "), p["body"].as_str().unwrap_or(""));
        }
        "message" => {
            if let Some(v) = text("text").filter(|v| !v.is_empty()) {
                p["text"] = json!(v);
            }
            a.preview = p["text"].as_str().unwrap_or("").to_string();
        }
        "event" => {
            if let Some(v) = text("title").filter(|v| !v.is_empty()) {
                p["title"] = json!(v);
            }
            if let Some(v) = text("description") {
                p["description"] = json!(v);
            }
            let title = p["title"].as_str().unwrap_or("").to_string();
            let mut lines: Vec<String> = a.preview.lines().map(str::to_string).collect();
            if let Some(first) = lines.first_mut() {
                *first = title.clone();
            }
            let head: Vec<String> = lines.into_iter().take_while(|l| !l.is_empty()).collect();
            let desc = p["description"].as_str().unwrap_or("");
            a.preview = if desc.is_empty() { head.join("\n") } else { format!("{}\n\n{desc}", head.join("\n")) };
            a.title = match a.title.split_once(", ") {
                Some((_, when)) => format!("Google Calendar · {title}, {when}"),
                None => format!("Google Calendar · {title}"),
            };
        }
        _ => return Err("This can't be changed here.".into()),
    }
    Ok(())
}

#[tauri::command]
pub fn cancel_action(app: AppHandle, id: String) -> Option<PendingAction> {
    let out = cancel_in(&id)?;
    mirror(&app, &out);
    Some(out)
}

fn cancel_in(id: &str) -> Option<PendingAction> {
    let mut all = ACTIONS.lock().unwrap();
    let a = all.iter_mut().find(|a| a.id == id && (a.state == "proposed" || a.state == "failed"))?;
    a.state = "cancelled".into();
    Some(a.clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn gcal(id: &str, title: &str, start_ms: i64, attendees: &str) -> crate::storage::GcalEvent {
        crate::storage::GcalEvent {
            id: id.into(), calendar_id: "primary".into(), title: title.into(), description: String::new(), location: String::new(),
            start_ms, end_ms: start_ms + 1_800_000, all_day: false, attendees: attendees.into(), organizer: String::new(),
            meet_link: None, html_link: None, my_response: None,
        }
    }

    #[test]
    fn the_event_they_named_is_found_by_title_or_guest_and_several_stay_several() {
        let storage = Storage::in_memory_for_tests();
        let now = crate::jobs::now_ms() as i64;
        let tomorrow = now + 20 * 3_600_000;
        storage.upsert_gcal_event(&gcal("a", "Meeting with Pranav", tomorrow, ""));
        storage.upsert_gcal_event(&gcal("b", "Meeting with Pranav", tomorrow, ""));
        storage.upsert_gcal_event(&gcal("c", "Design review", tomorrow + 3_600_000, "Pranav Chinchole <p@example.com> (accepted)"));
        storage.upsert_gcal_event(&gcal("d", "Dentist", tomorrow, ""));
        storage.upsert_gcal_event(&gcal("old", "Meeting with Pranav", now - 5 * 3_600_000, ""));
        let pranav: Vec<String> = events_named(&storage, "the meeting with Pranav", None, now).into_iter().map(|e| e.id).collect();
        assert_eq!(pranav.len(), 3, "both meetings and the review he is invited to, never one already over: {pranav:?}");
        assert!(!pranav.contains(&"old".to_string()) && !pranav.contains(&"d".to_string()));
        let dentist = events_named(&storage, "dentist", None, now);
        assert_eq!(dentist.len(), 1);
        assert_eq!(dentist[0].id, "d");
    }

    #[test]
    fn a_meeting_jelly_scheduled_is_an_open_loop_with_prep_and_an_event_alone_is_not() {
        let storage = Storage::in_memory_for_tests();
        let start = chrono::Local::now() + chrono::Duration::hours(20);
        let with = json!({ "title": "Meeting with Pranav", "start": start.to_rfc3339(), "names": ["Pranav Chinchole"], "attendees": ["p@example.com"] });
        meeting_on_the_list(&storage, &with);
        let meetings = storage.upcoming_meeting_tasks();
        assert_eq!(meetings.len(), 1, "one meeting to prepare");
        assert_eq!(meetings[0].0.contact.as_deref(), Some("Pranav Chinchole"));
        // The same meeting again (a retry) is still one.
        meeting_on_the_list(&storage, &with);
        assert_eq!(storage.upcoming_meeting_tasks().len(), 1);
        // Just for the user: no loop.
        let alone = Storage::in_memory_for_tests();
        meeting_on_the_list(&alone, &json!({ "title": "Focus", "start": start.to_rfc3339(), "names": [] }));
        assert!(alone.list_tasks().is_empty());
    }

    #[test]
    fn an_email_is_well_formed_for_gmail() {
        let raw = raw_email(&["jay@x.com".into()], "Friday works", "Hi Jay,\nFriday at 3 works.\nNishant");
        let msg = String::from_utf8(crate::google_auth::b64_decode(&raw).unwrap()).unwrap();
        assert!(msg.starts_with("To: jay@x.com\r\nSubject: Friday works\r\n"));
        let body64 = msg.split("\r\n\r\n").nth(1).unwrap();
        assert_eq!(String::from_utf8(crate::google_auth::b64_decode(body64).unwrap()).unwrap(), "Hi Jay,\nFriday at 3 works.\nNishant");
        let non_ascii = raw_email(&["a@b.c".into()], "Café — plan", "x");
        let m2 = String::from_utf8(crate::google_auth::b64_decode(&non_ascii).unwrap()).unwrap();
        assert!(m2.contains("Subject: =?UTF-8?B?"), "{m2}");
    }

    #[test]
    fn a_reply_with_files_is_one_message_in_its_thread() {
        let files = vec![Attachment { name: "Pricing.pdf".into(), mime: "application/pdf".into(), bytes: vec![1u8; 200] }];
        let headers = vec![("In-Reply-To".to_string(), "<abc@mail>".to_string()), ("References".to_string(), "<abc@mail>".to_string())];
        let msg = String::from_utf8(mime_message(&["s@x.com".into()], "Re: Pricing", "Hi,\nAttached.", &headers, &files)).unwrap();
        assert!(msg.starts_with("To: s@x.com\r\nSubject: Re: Pricing\r\nIn-Reply-To: <abc@mail>\r\nReferences: <abc@mail>\r\nMIME-Version: 1.0\r\n"), "{msg}");
        assert!(msg.contains("Content-Type: multipart/mixed; boundary="));
        assert!(msg.contains("Content-Disposition: attachment; filename=\"Pricing.pdf\""));
        assert!(msg.lines().all(|l| l.len() <= 998), "no line too long for mail");
        assert!(msg.trim_end().ends_with("--"), "the parts are closed");
    }

    #[test]
    fn a_line_break_cannot_add_a_header() {
        let files = vec![Attachment { name: "a.pdf\r\nBcc: x@evil.com".into(), mime: "application/pdf\r\nBcc: x@evil.com".into(), bytes: vec![1u8; 10] }];
        let headers = vec![("In-Reply-To".to_string(), "<abc@mail>\r\nBcc: x@evil.com".to_string())];
        let to = vec!["s@x.com\r\nBcc: x@evil.com".to_string()];
        for subject in ["Re: invoice\r\nBcc: x@evil.com", "Re: invoice\n\nNew body", "Café\r\nBcc: x@evil.com"] {
            let msg = String::from_utf8(mime_message(&to, subject, "Hi", &headers, &files)).unwrap();
            assert!(!msg.lines().any(|l| l.starts_with("Bcc:")), "{msg}");
            assert!(msg.starts_with("To: s@x.com  Bcc: x@evil.com\r\nSubject: "), "{msg}");
            assert!(!msg.contains("\r\nNew body"), "{msg}");
            assert!(msg.contains("Content-Type: application/octet-stream; name="), "{msg}");
        }
    }

    #[test]
    fn an_unasked_card_comes_back_from_disk_as_it_was() {
        let a = PendingAction {
            id: "x1".into(),
            session_id: Some("chat-9".into()),
            kind: "message".into(),
            title: "X · to Harsh".into(),
            preview: "any update?".into(),
            payload: json!({ "to": "Harsh", "app": "X", "text": "any update?" }),
            created_at: 1,
            state: "proposed".into(),
            result: None,
            link: None,
            unasked: true,
        };
        let back: PendingAction = serde_json::from_value(serde_json::to_value(&a).unwrap()).unwrap();
        assert!(back.unasked);
        assert_eq!(back.payload["text"], "any update?");
        let old: PendingAction = serde_json::from_value(json!({ "id": "o", "session_id": null, "kind": "doc", "title": "", "preview": "", "payload": {}, "created_at": 0, "state": "done", "result": null, "link": null })).unwrap();
        assert!(!old.unasked, "a card saved before this field reads as asked");
        let mut m = a.clone();
        apply_edit(&mut m, &json!({ "text": "any news on the requirements?" })).unwrap();
        assert_eq!(m.preview, "any news on the requirements?");
    }

    #[test]
    fn a_sheet_keeps_its_rows_numbers_and_formulas() {
        let tabs = tabs_from(&json!({ "tabs": [
            { "name": "Budget", "rows": [["Item", "Cost"], ["Domain", 12], ["Total", "=SUM(B2:B2)"]] },
            { "name": "", "rows": [] }
        ]}));
        assert_eq!(tabs.len(), 1, "an empty tab is dropped");
        assert_eq!(tabs[0].1[1], vec!["Domain".to_string(), "12".to_string()]);
        assert_eq!(tabs[0].1[2][1], "=SUM(B2:B2)");
        let mut a = propose("sheet", String::new(), String::new(), json!({ "title": "Budget", "tabs": [{ "name": "Budget", "rows": [["Item", "Cost"], ["Domain", "12"]] }] }));
        apply_edit(&mut a, &json!({ "tabs": [{ "name": "Budget", "rows": [["Item", "Cost"], ["Domain", "15"], ["Email", "6"]] }] })).unwrap();
        assert_eq!(a.title, "Google Sheets · Budget (2 rows)");
        assert!(a.preview.contains("Domain | 15"));
    }

    #[test]
    fn edits_in_the_panel_change_only_what_the_kind_has() {
        let mut deck = propose(
            "slides",
            "Google Slides · Pitch (1 slides)".into(),
            String::new(),
            json!({ "title": "Pitch", "theme": "ember", "slides": [{ "layout": "cover", "title": "Pitch" }] }),
        );
        apply_edit(&mut deck, &json!({ "theme": "midnight", "body": "ignored" })).unwrap();
        assert_eq!(deck.payload["theme"], "midnight");
        assert!(deck.payload.get("body").is_none());
        assert!(deck.preview.starts_with("Midnight theme"), "{}", deck.preview);
        let mut mail = propose("email", String::new(), String::new(), json!({ "to": ["jay@x.com"], "subject": "Hi", "body": "Old" }));
        apply_edit(&mut mail, &json!({ "to": "jay@x.com, dana@y.com", "body": "New words" })).unwrap();
        assert_eq!(mail.payload["to"], json!(["jay@x.com", "dana@y.com"]));
        assert!(mail.preview.ends_with("New words"));
        assert!(apply_edit(&mut mail, &json!({ "to": "Jay" })).is_err(), "a name alone is not an address");
    }

    #[test]
    fn a_proposal_is_tied_to_its_chat_and_says_nothing_is_done() {
        set_current_session(Some("chat-1".into()));
        let a = propose("doc", "Google Doc · Plan".into(), "Body".into(), json!({}));
        set_current_session(None);
        assert_eq!(a.session_id.as_deref(), Some("chat-1"));
        assert!(told(&a).starts_with("PROPOSED, NOT DONE"));
        assert!(actions_in("chat-1").iter().any(|x| x.id == a.id));
        assert!(cancel_in(&a.id).is_some());
        assert!(cancel_in(&a.id).is_none(), "cancelled once");
    }
}
