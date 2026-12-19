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
    /// The yes card's words, worked out from the kind and the payload.
    #[serde(default)]
    pub card: YesCard,
    /// What was shown, sealed: the press carries it back, and a proposal
    /// that changed since it was shown is not run (`approve_action`).
    #[serde(default)]
    pub seal: String,
    /// Proposed in Talk: its card shows in the Talk panel, and a spoken yes
    /// can stand for the press (`spoken_yes`).
    #[serde(default)]
    pub talk: bool,
}

/// One line of the card: "Title", "Fix the login page".
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, Default, PartialEq)]
pub struct CardField {
    pub label: String,
    pub value: String,
}

/// The yes card under an answer, as board "Ask Jelly yes card" option A
/// draws it (owner, 2026-12-12: "go with A"): the app, what will happen,
/// every field, who sees it, and the main button named with its verb.
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, Default, PartialEq)]
pub struct YesCard {
    /// "Linear", "Gmail".
    pub app: String,
    /// Its picture under public/brand/apps, when there is one ("linear");
    /// "jelly" is Smart Jelly's own logo.
    pub icon: Option<String>,
    /// "Create an issue in Linear: Fix the login page, in team Web".
    pub line: String,
    pub fields: Vec<CardField>,
    /// "Everyone in team Web can see it." / "This sends to Rohit right away.
    /// It cannot be unsent."
    pub reach: String,
    /// It reaches other people (a send), not only a place they can see.
    pub sends: bool,
    /// The button: "Create the issue", two to four words.
    pub verb: String,
    /// "Creating the issue…"
    pub doing: String,
    /// "Created in Linear: Fix the login page, in team Web".
    pub done: String,
    /// After Not now: "Nothing was created in Linear."
    pub not_done: String,
    /// When it did not go through, said plainly.
    pub failed: String,
    /// "Open in Linear", when the thing made has a link.
    pub open: Option<String>,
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
    let mut a = PendingAction {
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
        card: YesCard::default(),
        seal: String::new(),
        talk: false,
    };
    seal_up(&mut a);
    keep(a.clone());
    a
}

/// The card's words and the seal, from what the proposal now holds.
fn seal_up(a: &mut PendingAction) {
    a.card = card_for(a);
    a.seal = seal_of(&a.kind, &a.payload);
}

/// What will be run, as a short fingerprint: the kind and the payload.
fn seal_of(kind: &str, payload: &Value) -> String {
    use sha2::{Digest, Sha256};
    let d = Sha256::digest(format!("{kind}\n{payload}").as_bytes());
    d[..12].iter().map(|b| format!("{b:02x}")).collect()
}

/// The apps with a picture under public/brand/apps.
const APP_ICONS: &[&str] = &[
    "asana", "atlassian", "canva", "cloudflare", "contacts", "drive", "gcal", "github", "gmail", "hubspot", "intercom", "linear", "notion", "sentry", "stripe", "supabase",
];

fn icon_for(app: &str) -> Option<String> {
    let key = app.trim().to_lowercase().replace(' ', "");
    APP_ICONS.contains(&key.as_str()).then_some(key)
}

/// A tool's title as a button: "Create page" is "Create the page", a
/// title of three or four words stays as it is, anything longer is
/// "Do it in" the app. Never the plain "Go ahead" (board note, 2026-12-12).
pub fn verb_label(title: &str, app: &str) -> String {
    let words: Vec<&str> = title.split(|c: char| c.is_whitespace() || c == '_').filter(|w| !w.is_empty()).collect();
    let cap = |w: &str| {
        let mut c = w.chars();
        c.next().map(|f| f.to_uppercase().collect::<String>() + &c.as_str().to_lowercase()).unwrap_or_default()
    };
    match words.len() {
        2 => format!("{} the {}", cap(words[0]), words[1].to_lowercase()),
        3 | 4 => std::iter::once(cap(words[0])).chain(words[1..].iter().map(|w| w.to_lowercase())).collect::<Vec<_>>().join(" "),
        1 => format!("{} it", cap(words[0])),
        _ => format!("Do it in {}", app.trim()),
    }
}

/// The first letter small: "Create the issue" in "did not create the issue".
fn lower_first(s: &str) -> String {
    let mut c = s.chars();
    c.next().map(|f| f.to_lowercase().collect::<String>() + c.as_str()).unwrap_or_default()
}

fn field(label: &str, value: impl Into<String>) -> Option<CardField> {
    let value = value.into();
    (!value.trim().is_empty()).then(|| CardField { label: label.into(), value: value.trim().to_string() })
}

/// "Tuesday 16 December, 3:00 PM to 3:30 PM" from two RFC 3339 times.
fn when_of(start: &str, end: &str) -> (String, String) {
    let parse = |s: &str| chrono::DateTime::parse_from_rfc3339(s).ok().map(|d| d.with_timezone(&chrono::Local));
    match (parse(start), parse(end)) {
        (Some(s), Some(e)) => (format!("{} to {}", s.format("%A %-d %B, %-I:%M %p"), e.format("%-I:%M %p")), s.format("%a %-d %b %-I:%M %p").to_string()),
        (Some(s), None) => (s.format("%A %-d %B, %-I:%M %p").to_string(), s.format("%a %-d %b %-I:%M %p").to_string()),
        _ => (String::new(), String::new()),
    }
}

fn when_ms(start_ms: i64, end_ms: i64) -> String {
    use chrono::TimeZone;
    match (chrono::Local.timestamp_millis_opt(start_ms).single(), chrono::Local.timestamp_millis_opt(end_ms).single()) {
        (Some(s), Some(e)) => format!("{} to {}", s.format("%A %-d %B, %-I:%M %p"), e.format("%-I:%M %p")),
        _ => String::new(),
    }
}

fn names_in(v: &Value, key: &str) -> Vec<String> {
    v.get(key).and_then(|x| x.as_array()).map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).filter(|x| !x.trim().is_empty()).collect()).unwrap_or_default()
}

/// "Rohit", "Rohit and Asha", "Rohit, Asha and Sam".
fn and_list(v: &[String]) -> String {
    match v {
        [] => String::new(),
        [one] => one.clone(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    }
}

/// A connected app's argument name as a label: "team_id" is "Team id".
fn label_of(key: &str) -> String {
    let mut out = String::new();
    for (i, c) in key.chars().enumerate() {
        if c == '_' || c == '-' {
            out.push(' ');
        } else if c.is_uppercase() && i > 0 {
            out.push(' ');
            out.extend(c.to_lowercase());
        } else {
            out.push(c);
        }
    }
    let out = out.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut c = out.chars();
    c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
}

/// The card for what a proposal holds. Every word is plain: no internals,
/// no long dashes (owner rules, AGENTS.md).
fn card_for(a: &PendingAction) -> YesCard {
    let p = &a.payload;
    let s = |k: &str| p.get(k).and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
    let fields = |v: Vec<Option<CardField>>| v.into_iter().flatten().collect::<Vec<_>>();
    let failed = |app: &str, verb: &str| format!("{app} did not {}. Nothing was changed. Try again in a moment.", lower_first(verb));
    let mut c = match a.kind.as_str() {
        "email" => {
            let to = names_in(p, "to");
            let names = names_in(p, "names");
            let who = and_list(if names.len() == to.len() && !names.is_empty() { &names } else { &to });
            let shown_to: Vec<String> = if names.len() == to.len() { to.iter().zip(names.iter()).map(|(e, n)| if n.eq_ignore_ascii_case(e) { e.clone() } else { format!("{n} ({e})") }).collect() } else { to.clone() };
            let files: Vec<String> = p.get("attach").and_then(|v| v.as_array()).map(|a| a.iter().filter_map(|f| f.get("name").and_then(|n| n.as_str()).map(str::to_string)).collect()).unwrap_or_default();
            let subject = s("subject");
            let send = p.get("send").and_then(|v| v.as_bool()) == Some(true);
            let f = fields(vec![field("To", shown_to.join(", ")), field("Subject", subject.clone()), field("Message", s("body")), field("Files", files.join(", "))]);
            if send {
                YesCard {
                    line: format!("Send an email to {who}: {subject}"),
                    fields: f,
                    reach: format!("This sends to {who} right away. It cannot be unsent."),
                    sends: true,
                    verb: "Send the email".into(),
                    doing: "Sending the email…".into(),
                    done: format!("Sent to {who}: {subject}"),
                    not_done: "Nothing was sent.".into(),
                    ..Default::default()
                }
            } else {
                YesCard {
                    line: format!("Save a draft to {who} in Gmail: {subject}"),
                    fields: f,
                    reach: "It stays in your Gmail drafts. Nothing is sent.".into(),
                    verb: "Save the draft".into(),
                    doing: "Saving the draft…".into(),
                    done: format!("Saved in your Gmail drafts: {subject}"),
                    not_done: "Nothing was saved.".into(),
                    ..Default::default()
                }
            }
            .with_app("Gmail", Some("gmail"), Some("Open in Gmail"))
        }
        "event" => {
            let (when, short) = when_of(&s("start"), &s("end"));
            let names = names_in(p, "names");
            let guests = if names.is_empty() { names_in(p, "attendees") } else { names };
            let video = p.get("video").and_then(|v| v.as_bool()) == Some(true);
            YesCard {
                line: format!("Add an event to your calendar: {}, {short}", s("title")),
                fields: fields(vec![
                    field("Title", s("title")),
                    field("When", when),
                    field("Guests", guests.join(", ")),
                    field("Call", if video { "With a Google Meet link" } else { "" }),
                    field("Details", s("description")),
                ]),
                reach: if guests.is_empty() { "Only you can see it.".into() } else { format!("Invites go to {} right away.", and_list(&guests)) },
                sends: !guests.is_empty(),
                verb: "Add the event".into(),
                doing: "Adding the event…".into(),
                done: format!("Added to your calendar: {}, {short}", s("title")),
                not_done: "Nothing was added to your calendar.".into(),
                ..Default::default()
            }
            .with_app("Google Calendar", Some("gcal"), Some("Open in Google Calendar"))
        }
        "event_move" | "event_cancel" => {
            let events: Vec<Value> = p.get("events").and_then(|v| v.as_array()).cloned().unwrap_or_default();
            let title_of = |e: &Value| e.get("title").and_then(|v| v.as_str()).unwrap_or("").to_string();
            let old_when = |e: &Value| when_ms(e.get("start_ms").and_then(|v| v.as_i64()).unwrap_or(0), e.get("end_ms").and_then(|v| v.as_i64()).unwrap_or(0));
            let guests: Vec<String> = events.iter().flat_map(|e| names_in(e, "names")).collect();
            let first = events.first().cloned().unwrap_or(Value::Null);
            if a.kind == "event_move" {
                let (when, short) = when_of(&s("start"), &s("end"));
                YesCard {
                    line: format!("Move {} to {short}", title_of(&first)),
                    fields: fields(vec![field("Event", title_of(&first)), field("From", old_when(&first)), field("To", when), field("Guests", guests.join(", "))]),
                    reach: if guests.is_empty() { "Only you can see it.".into() } else { format!("{} are emailed the new time.", and_list(&guests)) },
                    sends: !guests.is_empty(),
                    verb: "Move the event".into(),
                    doing: "Moving the event…".into(),
                    done: format!("Moved {} to {short}", title_of(&first)),
                    not_done: "Nothing was changed on your calendar.".into(),
                    ..Default::default()
                }
                .with_app("Google Calendar", Some("gcal"), Some("Open in Google Calendar"))
            } else {
                let one = events.len() == 1;
                let what = if one { title_of(&first) } else { format!("{} events", events.len()) };
                YesCard {
                    line: format!("Cancel {what} on your calendar"),
                    fields: events.iter().filter_map(|e| field("Event", format!("{}, {}", title_of(e), old_when(e)))).collect(),
                    reach: if guests.is_empty() { "Only you can see it.".into() } else { format!("{} are emailed that it is cancelled. It cannot be undone.", and_list(&guests)) },
                    sends: !guests.is_empty(),
                    verb: if one { "Cancel the event".into() } else { "Cancel the events".into() },
                    doing: "Cancelling…".into(),
                    done: format!("Cancelled on your calendar: {what}"),
                    not_done: "Nothing was cancelled.".into(),
                    ..Default::default()
                }
                .with_app("Google Calendar", Some("gcal"), None)
            }
        }
        "doc" => YesCard {
            line: format!("Create a document in Google Docs: {}", s("title")),
            fields: fields(vec![field("Title", s("title")), field("Text", s("content"))]),
            reach: "Only you can see it until you share it.".into(),
            verb: "Create the document".into(),
            doing: "Creating the document…".into(),
            done: format!("Created in Google Docs: {}", s("title")),
            not_done: "Nothing was created in Google Docs.".into(),
            ..Default::default()
        }
        .with_app("Google Docs", Some("drive"), Some("Open in Google Docs")),
        "sheet" => YesCard {
            line: format!("Create a spreadsheet in Google Sheets: {}", s("title")),
            fields: fields(vec![field("Title", s("title")), field("Rows", sheet_preview(&tabs_from(p)))]),
            reach: "Only you can see it until you share it.".into(),
            verb: "Create the sheet".into(),
            doing: "Creating the sheet…".into(),
            done: format!("Created in Google Sheets: {}", s("title")),
            not_done: "Nothing was created in Google Sheets.".into(),
            ..Default::default()
        }
        .with_app("Google Sheets", Some("drive"), Some("Open in Google Sheets")),
        "slides" | "deck_update" => {
            let titles: Vec<String> = p.get("slides").and_then(|v| v.as_array()).map(|a| a.iter().enumerate().map(|(i, sl)| format!("{}. {}", i + 1, sl.get("title").and_then(|t| t.as_str()).unwrap_or(""))).collect()).unwrap_or_default();
            let update = a.kind == "deck_update";
            YesCard {
                line: if update { format!("Update the deck in Google Slides: {}", s("title")) } else { format!("Create a deck in Google Slides: {}", s("title")) },
                fields: fields(vec![field("Title", s("title")), field("Slides", titles.join("\n"))]),
                reach: if update { "Anyone you shared the deck with sees the change.".into() } else { "Only you can see it until you share it.".into() },
                verb: if update { "Update the deck".into() } else { "Create the deck".into() },
                doing: if update { "Updating the deck…".into() } else { "Creating the deck…".into() },
                done: format!("{} in Google Slides: {}", if update { "Updated" } else { "Created" }, s("title")),
                not_done: "Nothing was changed in Google Slides.".into(),
                ..Default::default()
            }
            .with_app("Google Slides", Some("drive"), Some("Open in Google Slides"))
        }
        "message" => {
            let app = if s("app").is_empty() { "the chat".to_string() } else { s("app") };
            YesCard {
                line: format!("Copy a message to {} for {app}", s("to")),
                fields: fields(vec![field("To", s("to")), field("Message", s("text"))]),
                reach: "Nothing is sent. You paste it and send it yourself.".into(),
                verb: "Copy the message".into(),
                doing: "Copying…".into(),
                done: format!("Copied. Paste it in {app} and send."),
                not_done: "Nothing was copied.".into(),
                ..Default::default()
            }
            .with_app(&app, icon_for(&app).as_deref(), None)
        }
        CONNECTOR_KIND => {
            let app = s("connector");
            let title = s("title");
            let args = p.get("args").and_then(|v| v.as_object()).cloned().unwrap_or_default();
            let f: Vec<CardField> = args
                .iter()
                .filter_map(|(k, v)| field(&label_of(k), match v {
                    Value::String(t) => t.clone(),
                    Value::Null => String::new(),
                    other => other.to_string(),
                }))
                .collect();
            let given_verb = s("verb");
            let verb = if (2..=4).contains(&given_verb.split_whitespace().count()) { given_verb } else { verb_label(&title, &app) };
            YesCard {
                line: if s("say").is_empty() { format!("{title} in {app}") } else { s("say") },
                fields: f,
                reach: if s("reach").is_empty() { format!("It changes things in {app}. People who can see it there will see it.") } else { s("reach") },
                sends: p.get("sends").and_then(|v| v.as_bool()) == Some(true),
                doing: format!("Working in {app}…"),
                done: if s("done").is_empty() { format!("Done in {app}: {title}") } else { s("done") },
                not_done: format!("Nothing was changed in {app}."),
                verb,
                ..Default::default()
            }
            .with_app(&app, icon_for(&app).as_deref(), Some(&format!("Open in {app}")))
        }
        AGENT_MESSAGE_KIND => YesCard {
            line: format!("Tell {}: {}", s("name"), s("text")),
            fields: fields(vec![field("Agent", s("name")), field("Message", s("text"))]),
            reach: format!("{} acts on it right away. A yes can place an order or a payment.", s("name")),
            sends: true,
            verb: "Tell the agent".into(),
            doing: format!("Telling {}…", s("name")),
            done: format!("Told {}: {}", s("name"), s("text")),
            not_done: format!("Nothing was sent to {}.", s("name")),
            ..Default::default()
        }
        .with_app("Smart Jelly", Some("jelly"), None),
        // Typing stays as it was; only the send waits here (owner,
        // 2026-12-12: "yes to giving these actions the Ask Jelly yes card").
        SEND_KIND => {
            let app = if s("app").is_empty() { "your app".to_string() } else { s("app") };
            let to = s("to");
            let as_is = p.get("as_is").and_then(|v| v.as_bool()) == Some(true);
            let place = if to.is_empty() { app.clone() } else { format!("{app} to {to}") };
            YesCard {
                line: format!("Send in {place}"),
                fields: fields(vec![
                    field("To", to.clone()),
                    field("Message", s("text")),
                    field("Note", if as_is { "It sends the box as it is now, with any change made to it." } else { "" }),
                ]),
                reach: if to.is_empty() { "This sends right away. It cannot be unsent.".into() } else { format!("This sends to {to} right away. It cannot be unsent.") },
                sends: true,
                verb: "Send the message".into(),
                doing: "Sending the message…".into(),
                done: format!("Sent in {place}"),
                not_done: format!("Nothing was sent. It is still typed in {app}."),
                failed: format!("It was not sent. Check the message in {app}, then try again."),
                ..Default::default()
            }
            .with_app(&app, icon_for(&app).as_deref(), None)
        }
        MAKE_AGENT_KIND => YesCard {
            line: format!("Make a new agent: {}", s("name")),
            fields: fields(vec![field("Name", s("name")), field("Brief", s("brief"))]),
            reach: "It shows under Agents in the sidebar. It starts work only when it is given a job.".into(),
            verb: "Make the agent".into(),
            doing: "Making the agent…".into(),
            done: format!("Made the agent {}", s("name")),
            not_done: "No agent was made.".into(),
            failed: "The agent was not made. Try again in a moment.".into(),
            ..Default::default()
        }
        .with_app("Smart Jelly", Some("jelly"), None),
        // A coding job's change, pushed on the coding card's own button
        // (owner, 2026-12-13: the open app does all the main app does).
        CODE_PUSH_KIND => {
            let (folder, branch) = (s("folder"), s("branch"));
            let files = p.get("files").and_then(|v| v.as_u64()).unwrap_or(0);
            YesCard {
                line: format!("Push the change in {folder} to GitHub, on the branch {branch}"),
                fields: fields(vec![field("Project", folder.clone()), field("Branch", branch.clone()), field("Change", format!("{files} file{} changed", if files == 1 { "" } else { "s" }))]),
                reach: "It goes to GitHub on its own branch, with a pull request for you to review. Nothing is merged.".into(),
                verb: "Push the change".into(),
                doing: "Pushing the change…".into(),
                done: format!("Pushed {branch} to GitHub"),
                not_done: "Nothing was pushed.".into(),
                failed: "The push didn't go through. Nothing was merged. Try again in a moment.".into(),
                ..Default::default()
            }
            .with_app("GitHub", Some("github"), Some("Open the pull request"))
        }
        STOP_AGENT_KIND => {
            let name = s("name");
            YesCard {
                line: format!("Stop {name}"),
                fields: fields(vec![field("Agent", name.clone()), field("Doing", s("doing"))]),
                reach: format!("{name} stops what it is doing now. Nothing more is sent or paid."),
                verb: "Stop the agent".into(),
                doing: format!("Stopping {name}…"),
                done: format!("Stopped {name}"),
                not_done: format!("{name} keeps working."),
                failed: format!("{name} was not stopped. It may have finished already. Look in Agents."),
                ..Default::default()
            }
            .with_app("Smart Jelly", Some("jelly"), None)
        }
        _ => YesCard { line: a.title.clone(), fields: fields(vec![field("Details", a.preview.clone())]), verb: "Do it".into(), doing: "Working on it…".into(), done: "Done.".into(), not_done: "Nothing was done.".into(), ..Default::default() }.with_app("Smart Jelly", Some("jelly"), None),
    };
    // A kind that says its own failure keeps it.
    if c.failed.is_empty() {
        c.failed = failed(&c.app, &c.verb);
    }
    c
}

impl YesCard {
    fn with_app(mut self, app: &str, icon: Option<&str>, open: Option<&str>) -> Self {
        self.app = app.to_string();
        self.icon = icon.map(str::to_string);
        self.open = open.map(str::to_string);
        self
    }
}

/// A connected app's tool that changes something there, waiting on the card.
pub const CONNECTOR_KIND: &str = "connector";
/// A yes passed on to one of the person's agents (an order, a payment).
pub const AGENT_MESSAGE_KIND: &str = "agent_message";
/// The draft Jelly typed into another app, sent on the press.
pub const SEND_KIND: &str = "send_message";
/// A new agent, made on the press.
pub const MAKE_AGENT_KIND: &str = "make_agent";
/// An agent's running job, stopped on the press.
pub const STOP_AGENT_KIND: &str = "stop_agent";
/// A coding job's reviewed change, pushed to GitHub on the press.
pub const CODE_PUSH_KIND: &str = "code_push";

/// The push of a coding job's change, as a sealed proposal: `change` is the
/// fingerprint of the change the person reviewed, so a change that moved
/// since is never what goes (coding.rs `push_reviewed`). Shown in no chat:
/// the coding card's own Push button is the press.
pub fn propose_code_push(job_id: &str, folder: &str, branch: &str, files: usize, change: &str) -> PendingAction {
    let mut a = PendingAction {
        id: uuid::Uuid::new_v4().to_string(),
        session_id: None,
        kind: CODE_PUSH_KIND.into(),
        title: format!("GitHub · {folder} · {branch}"),
        preview: format!("{files} file(s) changed on {branch}"),
        payload: json!({ "job_id": job_id, "folder": folder, "branch": branch, "files": files, "change": change }),
        created_at: crate::jobs::now_ms(),
        state: "proposed".into(),
        result: None,
        link: None,
        unasked: false,
        card: YesCard::default(),
        seal: String::new(),
        talk: false,
    };
    seal_up(&mut a);
    keep(a.clone());
    a
}

/// The press on a proposal shown outside Ask Jelly (the coding card):
/// exactly what was sealed is carried out, once, as `approve_action` does.
pub fn approve_sealed(storage: &Storage, id: &str, seal: &str) -> Result<PendingAction, String> {
    match claim(id, seal)? {
        Claim::Run(a) => Ok(carry_out_claimed(storage, &a)),
        Claim::Already(a) => Ok(a),
    }
}

thread_local! {
    /// This thread runs a tool the person already said yes to (an agent's
    /// card, `memory_tools::for_agent`): it is carried out, not asked again.
    static YES_GIVEN: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Runs `f` as a tool the person already said yes to.
pub fn with_yes_given<R>(f: impl FnOnce() -> R) -> R {
    let before = YES_GIVEN.with(|y| y.replace(true));
    let out = f();
    YES_GIVEN.with(|y| y.set(before));
    out
}

/// A typed answer is being written and nobody has said yes yet: an act
/// that makes, stops or sends shows as a card instead of running.
pub fn wants_card() -> bool {
    in_typed_answer() && !YES_GIVEN.with(|y| y.get())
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
        card: YesCard::default(),
        seal: String::new(),
        talk: false,
    };
    let mut a = a;
    seal_up(&mut a);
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
pub fn replace_unasked(mut a: PendingAction) {
    seal_up(&mut a);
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
        seal_up(&mut a);
        all.push(a);
    }
}

/// What the model is told after proposing: the card is waiting, nothing is
/// done yet. Said so plainly, so the answer never claims otherwise. The
/// card names its own button, so the answer names the same one.
pub fn told(a: &PendingAction) -> String {
    let more = match a.kind.as_str() {
        SEND_KIND => " It is typed in the box and stays there unsent until they press it; never say it was sent.",
        MAKE_AGENT_KIND => " The agent does not exist until they press it, so do not message it yet: once it is made, it can be given the job.",
        _ => "",
    };
    format!(
        "PROPOSED, NOT DONE: a card under your answer now shows the user exactly this ({}), every field, with a button named \"{}\". Nothing has been created, changed or sent. \
In your answer, say in one short sentence that it is ready and that it happens when they press {}. Do not repeat the content, and never say it is done.{more}",
        a.card.line, a.card.verb, a.card.verb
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

/// A connected app's tool that changes something there, as a yes card
/// (`connectors::for_ask`). `ask` holds the model's own words for the
/// card: what it will do, the button, who sees it, and what it says once
/// done. Every argument the tool gets is a field on the card.
pub fn propose_connector(app: &str, tool: &str, title: &str, inner: &Value, ask: &Value) -> String {
    let s = |k: &str| crate::openai::plain_dashes(ask.get(k).and_then(|v| v.as_str()).unwrap_or("").trim());
    let a = propose(
        CONNECTOR_KIND,
        format!("{app} · {title}"),
        inner.as_object().map(|m| m.iter().map(|(k, v)| format!("{}: {}", label_of(k), v.as_str().map(str::to_string).unwrap_or_else(|| v.to_string()))).collect::<Vec<_>>().join("\n")).unwrap_or_default(),
        json!({
            "connector": app, "tool": tool, "title": title, "args": inner,
            "say": s("say"), "verb": s("button"), "reach": s("who_sees"), "done": s("done_line"),
            "sends": ask.get("sends_to_people").and_then(|v| v.as_bool()).unwrap_or(false),
        }),
    );
    told(&a)
}

/// A yes passed on to an agent (an order, a payment) as a card: the press
/// sends it (`memory_tools`, message_agent).
pub fn propose_agent_yes(name: &str, text: &str) -> String {
    let a = propose(AGENT_MESSAGE_KIND, format!("Tell {name} · {text}"), text.to_string(), json!({ "name": name, "text": text }));
    told(&a)
}

/// The draft Jelly just typed, waiting on a card to be sent: the app, the
/// chat it is in when Jelly knows it (`title`: the window Talk read), and
/// the words as they landed in the box. `Err` when no draft is waiting.
/// `as_is`: they said to send the box as it is now.
pub fn propose_send(storage: &Storage, title: &str, as_is: bool) -> Result<PendingAction, String> {
    let (app, text) = crate::screen_look::last_draft().ok_or("There is no draft of yours to send: type it first.")?;
    let to = crate::your_voice::Target::seen(storage, &app, title).thread;
    Ok(propose_send_of(&app, &to, &text, as_is))
}

fn propose_send_of(app: &str, to: &str, text: &str, as_is: bool) -> PendingAction {
    let who = if to.is_empty() { String::new() } else { format!(" to {to}") };
    propose(SEND_KIND, format!("{app} · Send{who}"), text.to_string(), json!({ "app": app, "to": to, "text": text, "as_is": as_is }))
}

/// A new agent as a card: made on the press (`agents::tool_make_agent`).
pub fn propose_make_agent(name: &str, brief: &str) -> PendingAction {
    let (name, brief) = (name.trim(), brief.trim());
    propose(MAKE_AGENT_KIND, format!("New agent · {name}"), brief.to_string(), json!({ "name": name, "brief": brief }))
}

/// Stopping an agent as a card: `doing` is what it is working on, when known.
pub fn propose_stop_agent(name: &str, doing: &str) -> PendingAction {
    propose(STOP_AGENT_KIND, format!("Stop · {name}"), doing.to_string(), json!({ "name": name, "doing": doing.trim() }))
}

/// A typed Ask Jelly answer is being written: its proposals show as cards
/// under it.
pub fn in_typed_answer() -> bool {
    CURRENT_SESSION.lock().unwrap().is_some()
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
    let mut names: Vec<String> = Vec::new();
    for who in to_raw.split([',', ';']).map(str::trim).filter(|w| !w.is_empty()) {
        match address_for(storage, who) {
            Some((e, shown, _)) => {
                to.push(e);
                names.push(shown);
            }
            None => return crate::google_sync::who_is_meant(storage, who),
        }
    }
    // Sent only when they asked for it to be sent; otherwise the card
    // saves a draft. Either way nothing goes out before the press.
    let send = args.get("send").and_then(|v| v.as_bool()) == Some(true);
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
        json!({ "to": to, "names": names, "subject": subject, "body": body, "send": send }),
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
        CONNECTOR_KIND => crate::connectors::run_approved(storage, &s("connector"), &s("tool"), p.get("args").cloned().unwrap_or_else(|| json!({}))).map(|text| {
            let link = first_link(&text);
            (text, link)
        }),
        AGENT_MESSAGE_KIND => {
            let said = crate::agents::tool_message_agent(storage, &s("name"), &s("text"), true, "");
            if said.starts_with("Not sent") || said.starts_with("Could not") || said.starts_with("No agent") {
                Err(said)
            } else {
                Ok((said, None))
            }
        }
        // Only the draft the card showed, still Jelly's last one, in that app.
        SEND_KIND => crate::screen_look::send_draft(&s("app"), &s("text"), p.get("as_is").and_then(|v| v.as_bool()) == Some(true)).map(|sent| (sent, None)),
        MAKE_AGENT_KIND => {
            let said = crate::agents::tool_make_agent(&s("name"), &s("brief"));
            if said.starts_with("Made the agent") { Ok((said, None)) } else { Err(said) }
        }
        STOP_AGENT_KIND => {
            let said = crate::agents::tool_stop_agent(&s("name"));
            if said.starts_with("Stopped") { Ok((said, None)) } else { Err(said) }
        }
        CODE_PUSH_KIND => {
            let ev = crate::coding::push_reviewed(&s("job_id"), &s("change"));
            let text = |k: &str| ev.get(k).and_then(|v| v.as_str()).map(str::to_string);
            match text("kind").as_deref() {
                Some("pushed") => Ok((format!("Pushed {} to GitHub.", s("branch")), text("url"))),
                _ => Err(text("text").unwrap_or_else(|| "The push didn't go through.".into())),
            }
        }
        other => Err(format!("Smart Jelly can't do {other:?}.")),
    }
}

/// The first web link in what a connected app answered: where the thing
/// it made now lives. Allowed in jobs.rs (`no_non_localhost_urls_in_source`):
/// read from the answer, never fetched.
const HTTPS: &str = "https://";

fn first_link(text: &str) -> Option<String> {
    text.split(|c: char| c.is_whitespace() || c == '"' || c == '\'' || c == '<' || c == '>' || c == '(' || c == ')' || c == ',')
        .find(|w| w.starts_with(HTTPS))
        .map(|w| w.trim_end_matches(['.', ';', ']', '}']).to_string())
}

// ---- the yes: the press, or in Talk a spoken yes -----------------------------------------

/// What a press finds.
#[derive(Debug)]
enum Claim {
    /// Taken for this one run: nobody else can run it now.
    Run(PendingAction),
    /// Already running, done or put away: shown as it is, never run again.
    Already(PendingAction),
}

/// Takes the proposal for one run, if what the person saw is still what
/// it holds. A second press, a press on another window's copy, or a
/// spoken yes after the press all find it running or done, so it runs
/// once. A failed one can be pressed again ("Try again").
fn claim(id: &str, seal: &str) -> Result<Claim, String> {
    let mut all = ACTIONS.lock().unwrap();
    let a = all.iter_mut().find(|a| a.id == id).ok_or("That card has expired. Ask Jelly again.")?;
    if a.state != "proposed" && a.state != "failed" {
        return Ok(Claim::Already(a.clone()));
    }
    if a.seal != seal {
        return Err("This changed since it was shown. Look at the card again, then press it.".into());
    }
    a.state = "running".into();
    Ok(Claim::Run(a.clone()))
}

/// Runs exactly what was claimed, and keeps how it went. An email is sent
/// only when its card said Send; otherwise it is saved as a draft.
fn carry_out_claimed(storage: &Storage, a: &PendingAction) -> PendingAction {
    if let Some(why) = over_plan(&a.kind) {
        set_outcome(&a.id, "limit", Some(why), None);
    } else {
        let choice = if a.kind == "email" { Some(if a.payload.get("send").and_then(|v| v.as_bool()) == Some(true) { "send" } else { "draft" }) } else { None };
        match run(storage, a, choice) {
            Ok((msg, link)) => {
                count_made(&a.kind);
                println!("[actions] {} done after the yes: {}", a.kind, a.title);
                set_outcome(&a.id, "done", Some(msg), link);
            }
            Err(e) => {
                // The reason stays in the log; the card says it plainly.
                println!("[actions] {} failed after the yes: {e}", a.kind);
                set_outcome(&a.id, "failed", Some(e), None);
            }
        }
    }
    ACTIONS.lock().unwrap().iter().find(|x| x.id == a.id).cloned().unwrap_or_else(|| a.clone())
}

/// How long a Talk card waits for a spoken yes.
const TALK_CARD_WAITS_MS: i64 = 15 * 60_000;

/// The one Talk card a spoken yes is for: exactly one waiting, or none.
/// `Err(n)`: how many wait when that is not exactly one.
fn the_one_waiting(all: &[PendingAction], now_ms: i64) -> Result<String, usize> {
    let waiting: Vec<&PendingAction> = all.iter().filter(|a| a.talk && a.state == "proposed" && now_ms - a.created_at <= TALK_CARD_WAITS_MS).collect();
    match waiting.as_slice() {
        [one] => Ok(one.id.clone()),
        other => Err(other.len()),
    }
}

/// The line of the card a spoken yes would carry out, for the check that
/// they said yes to it (`agent::act_gate`).
pub fn waiting_talk_line() -> Option<String> {
    waiting_talk_card().map(|a| a.card.line)
}

/// The card a spoken yes would carry out, as it is now.
pub fn waiting_talk_card() -> Option<PendingAction> {
    let all = ACTIONS.lock().unwrap();
    let id = the_one_waiting(&all, crate::jobs::now_ms()).ok()?;
    all.iter().find(|a| a.id == id).cloned()
}

/// The newest proposal of `kind` shown in the Talk panel: it waits there
/// for the press or a spoken yes instead of being carried out at once.
pub fn show_in_talk(kind: &str) -> Option<PendingAction> {
    let mut all = ACTIONS.lock().unwrap();
    let a = all.iter_mut().rev().find(|a| a.kind == kind && a.state == "proposed")?;
    a.talk = true;
    Some(a.clone())
}

/// The Talk conversation ended: its cards still waiting are put away, as
/// Not now. Returns them, for the panel to follow.
pub fn end_talk_cards() -> Vec<PendingAction> {
    let mut all = ACTIONS.lock().unwrap();
    all.iter_mut()
        .filter(|a| a.talk && a.state == "proposed")
        .map(|a| {
            a.state = "cancelled".into();
            a.clone()
        })
        .collect()
}

/// A spoken yes in Talk. It counts only while exactly one card waits, and
/// only for that card (board note, 2026-12-12). Returns the card as it
/// ended, or what to tell the person.
pub fn spoken_yes(storage: &Storage) -> Result<PendingAction, String> {
    let (id, seal) = {
        let all = ACTIONS.lock().unwrap();
        match the_one_waiting(&all, crate::jobs::now_ms()) {
            Ok(id) => {
                let seal = all.iter().find(|a| a.id == id).map(|a| a.seal.clone()).unwrap_or_default();
                (id, seal)
            }
            Err(0) => return Err("No card is waiting for a yes.".into()),
            Err(n) => return Err(format!("{n} cards are waiting, so a spoken yes would not say which. Ask them to press the button on the one they mean.")),
        }
    };
    match claim(&id, &seal)? {
        Claim::Run(a) => Ok(carry_out_claimed(storage, &a)),
        Claim::Already(a) => Ok(a),
    }
}

/// The person pressed the card's main button: exactly the proposal they
/// saw (`seal`) is carried out, once.
#[tauri::command]
pub async fn approve_action(app: AppHandle, id: String, seal: String) -> Result<PendingAction, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let out = match claim(&id, &seal)? {
            Claim::Already(a) => return Ok(a),
            Claim::Run(a) => {
                // Shown as in progress in every window that has the card.
                let _ = app.emit("action-changed", &a);
                carry_out_claimed(&app.state::<Storage>(), &a)
            }
        };
        mirror(&app, &out);
        let _ = app.emit("action-changed", &out);
        Ok(out)
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Talk's spoken yes, carried out with the card following in the panel.
pub fn spoken_yes_in(app: &AppHandle) -> String {
    let storage = app.state::<Storage>();
    match spoken_yes(&storage) {
        Ok(a) => {
            let _ = app.emit("action-changed", &a);
            match a.state.as_str() {
                "done" => format!("DONE: {}. Tell the user in one short sentence that it is done.", a.card.done),
                "failed" => format!("FAILED, nothing was changed: {} Say so in one short sentence; they can press Try again on the card.", a.card.failed),
                "limit" => format!("NOT DONE: {}", a.result.unwrap_or_default()),
                _ => "It is already being done or was put away. Say so in a few words.".into(),
            }
        }
        Err(why) => format!("NOT DONE: {why}"),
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
    seal_up(a);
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
    // Not now in one window puts the card away in the others too.
    let _ = app.emit("action-changed", &out);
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
            card: YesCard::default(),
            seal: String::new(),
            talk: false,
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
        let _turn = SESSION_TESTS.lock().unwrap_or_else(|e| e.into_inner());
        set_current_session(Some("chat-1".into()));
        let a = propose("doc", "Google Doc · Plan".into(), "Body".into(), json!({}));
        set_current_session(None);
        assert_eq!(a.session_id.as_deref(), Some("chat-1"));
        assert!(told(&a).starts_with("PROPOSED, NOT DONE"));
        assert!(actions_in("chat-1").iter().any(|x| x.id == a.id));
        assert!(cancel_in(&a.id).is_some());
        assert!(cancel_in(&a.id).is_none(), "cancelled once");
    }

    fn plain_card(c: &YesCard) {
        let mut all = vec![&c.app, &c.line, &c.reach, &c.verb, &c.doing, &c.done, &c.not_done, &c.failed];
        all.extend(c.fields.iter().flat_map(|f| [&f.label, &f.value]));
        for w in all {
            assert!(!w.contains('\u{2014}') && !w.contains('\u{2013}') && !w.contains("http") && !w.contains("server"), "{w}");
        }
        let n = c.verb.split_whitespace().count();
        assert!((2..=4).contains(&n), "the button is two to four words: {:?}", c.verb);
    }

    #[test]
    fn the_card_shows_every_field_who_sees_it_and_a_verb_button() {
        let mail = propose("email", String::new(), String::new(), json!({ "to": ["rohit@x.com"], "names": ["Rohit"], "subject": "2.0 launch moves to Tuesday", "body": "Hi Rohit, the launch moves.", "send": true }));
        assert_eq!(mail.card.app, "Gmail");
        assert_eq!(mail.card.icon.as_deref(), Some("gmail"));
        assert_eq!(mail.card.line, "Send an email to Rohit: 2.0 launch moves to Tuesday");
        assert_eq!(mail.card.verb, "Send the email");
        assert_eq!(mail.card.reach, "This sends to Rohit right away. It cannot be unsent.");
        assert!(mail.card.sends);
        assert_eq!(mail.card.fields.iter().map(|f| f.label.as_str()).collect::<Vec<_>>(), vec!["To", "Subject", "Message"]);
        assert_eq!(mail.card.fields[0].value, "Rohit (rohit@x.com)", "the address it really goes to is shown");
        assert_eq!(mail.card.failed, "Gmail did not send the email. Nothing was changed. Try again in a moment.");
        plain_card(&mail.card);
        // Not asked to send: the card saves a draft and says nothing is sent.
        let draft = propose("email", String::new(), String::new(), json!({ "to": ["rohit@x.com"], "subject": "Hi", "body": "x" }));
        assert_eq!(draft.card.verb, "Save the draft");
        assert!(draft.card.reach.contains("Nothing is sent") && !draft.card.sends);
        plain_card(&draft.card);
        // A connected app: every argument the tool gets is on the card.
        let linear = propose(CONNECTOR_KIND, String::new(), String::new(), json!({
            "connector": "Linear", "tool": "create_issue", "title": "Create issue",
            "args": { "title": "Fix the login page", "teamName": "Web", "description": "The Sign in button does nothing in Safari." },
            "say": "Create an issue in Linear: Fix the login page, in team Web", "verb": "Create the issue", "reach": "Everyone in team Web can see it.", "done": "Created in Linear: Fix the login page, in team Web",
        }));
        assert_eq!(linear.card.icon.as_deref(), Some("linear"));
        assert_eq!(linear.card.line, "Create an issue in Linear: Fix the login page, in team Web");
        assert_eq!(linear.card.verb, "Create the issue");
        assert_eq!(linear.card.fields.len(), 3, "{:?}", linear.card.fields);
        assert!(linear.card.fields.iter().any(|f| f.label == "Team name" && f.value == "Web"));
        assert_eq!(linear.card.not_done, "Nothing was changed in Linear.");
        assert_eq!(linear.card.failed, "Linear did not create the issue. Nothing was changed. Try again in a moment.");
        plain_card(&linear.card);
        // A button the model left out, or made too long, comes from the tool.
        let bare = propose(CONNECTOR_KIND, String::new(), String::new(), json!({ "connector": "Notion", "tool": "create_page", "title": "Create page", "args": {}, "verb": "Yes please go ahead and create it now" }));
        assert_eq!(bare.card.verb, "Create the page");
        assert_eq!(bare.card.icon.as_deref(), Some("notion"));
        plain_card(&bare.card);
        for (kind, p) in [
            ("event", json!({ "title": "Sync", "start": "2026-12-16T15:00:00+05:30", "end": "2026-12-16T15:30:00+05:30", "names": ["Pranav"], "attendees": ["p@x.com"], "video": true })),
            ("doc", json!({ "title": "Plan", "content": "Body" })),
            ("event_cancel", json!({ "events": [{ "title": "Sync", "start_ms": 1, "end_ms": 2, "names": [] }] })),
            (AGENT_MESSAGE_KIND, json!({ "name": "Scout", "text": "Yes, place it" })),
        ] {
            let a = propose(kind, String::new(), String::new(), p);
            assert!(!a.card.line.is_empty() && !a.card.done.is_empty(), "{kind}");
            plain_card(&a.card);
        }
        assert_eq!(first_link("Created WEB-142 (https://linear.app/x/issue/WEB-142)."), Some("https://linear.app/x/issue/WEB-142".into()));
        assert_eq!(first_link("Created."), None);
        assert_eq!(verb_label("Post note", "Notes"), "Post the note");
        assert_eq!(verb_label("send", "Slack"), "Send it");
    }

    #[test]
    fn the_press_runs_exactly_what_was_shown_and_only_once() {
        let a = propose("doc", "Google Doc · Plan".into(), "Body".into(), json!({ "title": "Plan", "content": "Body" }));
        // A seal from another version is refused, and nothing is claimed.
        assert!(claim(&a.id, "not-what-was-shown").is_err());
        assert_eq!(actions_in_all(&a.id).state, "proposed");
        // Changed after it was shown: the old seal no longer runs it.
        let shown = a.seal.clone();
        edit_in(&a.id, &json!({ "content": "Other words" })).unwrap();
        assert!(claim(&a.id, &shown).is_err(), "a changed proposal is not run on an old press");
        let now = actions_in_all(&a.id);
        assert_ne!(now.seal, shown);
        // The first press takes it; a second press, or a yes after it, finds it taken.
        assert!(matches!(claim(&a.id, &now.seal), Ok(Claim::Run(_))));
        assert!(matches!(claim(&a.id, &now.seal), Ok(Claim::Already(x)) if x.state == "running"));
        set_outcome(&a.id, "done", Some("Created.".into()), None);
        assert!(matches!(claim(&a.id, &now.seal), Ok(Claim::Already(x)) if x.state == "done"));
        // Put away with Not now: never run.
        let b = propose("doc", String::new(), String::new(), json!({ "title": "B", "content": "x" }));
        cancel_in(&b.id).unwrap();
        assert!(matches!(claim(&b.id, &b.seal), Ok(Claim::Already(x)) if x.state == "cancelled"));
        // A failed one can be pressed again.
        let c = propose("doc", String::new(), String::new(), json!({ "title": "C", "content": "x" }));
        set_outcome(&c.id, "failed", Some("e".into()), None);
        assert!(matches!(claim(&c.id, &c.seal), Ok(Claim::Run(_))));
        assert!(claim("no-such-card", "x").is_err());
    }

    fn actions_in_all(id: &str) -> PendingAction {
        ACTIONS.lock().unwrap().iter().find(|a| a.id == id).cloned().unwrap()
    }

    fn talk_card(id: &str, at: i64, state: &str, talk: bool) -> PendingAction {
        let mut a: PendingAction = serde_json::from_value(json!({ "id": id, "session_id": null, "kind": "event", "title": "", "preview": "", "payload": {}, "created_at": at, "state": state, "result": null, "link": null })).unwrap();
        a.talk = talk;
        a
    }

    #[test]
    fn a_spoken_yes_counts_only_while_exactly_one_card_waits_and_only_for_it() {
        let now = 10 * TALK_CARD_WAITS_MS;
        assert_eq!(the_one_waiting(&[], now), Err(0), "no card: nothing is done");
        let one = vec![talk_card("a", now - 1000, "proposed", true)];
        assert_eq!(the_one_waiting(&one, now), Ok("a".into()));
        let two = vec![talk_card("a", now - 1000, "proposed", true), talk_card("b", now - 500, "proposed", true)];
        assert_eq!(the_one_waiting(&two, now), Err(2), "two cards: a yes would not say which");
        // Cards that are not waiting, or not in Talk, do not count.
        let mixed = vec![
            talk_card("a", now - 1000, "proposed", true),
            talk_card("done", now - 900, "done", true),
            talk_card("typed", now - 800, "proposed", false),
            talk_card("old", now - TALK_CARD_WAITS_MS - 1, "proposed", true),
        ];
        assert_eq!(the_one_waiting(&mixed, now), Ok("a".into()));
        let none_left = vec![talk_card("a", now - 1000, "running", true), talk_card("x", now - 10, "cancelled", true)];
        assert_eq!(the_one_waiting(&none_left, now), Err(0), "a yes after the press runs nothing");
        // The voice is offered the tool, and asks the person's words first.
        let src = include_str!("agent.rs");
        assert!(src.contains("\"name\": \"yes_to_card\"") && src.contains("\"yes_to_card\" => format!(\"carry out what the card"));
    }

    /// Tests that set the chat an answer belongs to take turns: it is one
    /// value for the whole app.
    static SESSION_TESTS: Mutex<()> = Mutex::new(());

    #[test]
    fn sending_making_and_stopping_say_exactly_what_happens_on_the_card() {
        // Sending what Jelly typed, to a chat it knows.
        let send = propose_send_of("WhatsApp", "Rowan Harne", "Running ten minutes late, start without me.", false);
        let c = &send.card;
        assert_eq!(c.app, "WhatsApp");
        assert_eq!(c.line, "Send in WhatsApp to Rowan Harne");
        assert_eq!(c.fields, vec![CardField { label: "To".into(), value: "Rowan Harne".into() }, CardField { label: "Message".into(), value: "Running ten minutes late, start without me.".into() }]);
        assert_eq!(c.reach, "This sends to Rowan Harne right away. It cannot be unsent.");
        assert!(c.sends);
        assert_eq!(c.verb, "Send the message");
        assert_eq!(c.doing, "Sending the message…");
        assert_eq!(c.done, "Sent in WhatsApp to Rowan Harne");
        assert_eq!(c.not_done, "Nothing was sent. It is still typed in WhatsApp.");
        assert_eq!(c.failed, "It was not sent. Check the message in WhatsApp, then try again.");
        plain_card(c);
        assert!(told(&send).contains("never say it was sent"));
        // Where it goes is not known: the card does not guess.
        let blind = propose_send_of("Slack", "", "Shipped.", false);
        assert_eq!(blind.card.line, "Send in Slack");
        assert_eq!(blind.card.reach, "This sends right away. It cannot be unsent.");
        assert_eq!(blind.card.fields.len(), 1, "only the message: {:?}", blind.card.fields);
        plain_card(&blind.card);
        // The box as it is now, after they looked at it.
        let as_is = propose_send_of("Slack", "", "Shipped.", true);
        assert!(as_is.card.fields.iter().any(|f| f.label == "Note"));
        assert_ne!(as_is.seal, blind.seal, "a different send is a different seal");
        plain_card(&as_is.card);
        // Making an agent.
        let make = propose_make_agent(" Bakery reports ", "Reads the bakery's weekly report email and lists what changed. Never replies to anyone.");
        let c = &make.card;
        assert_eq!((c.app.as_str(), c.icon.as_deref()), ("Smart Jelly", Some("jelly")));
        assert_eq!(c.line, "Make a new agent: Bakery reports");
        assert_eq!(c.fields.iter().map(|f| f.label.as_str()).collect::<Vec<_>>(), vec!["Name", "Brief"]);
        assert_eq!(c.fields[1].value, "Reads the bakery's weekly report email and lists what changed. Never replies to anyone.");
        assert_eq!(c.reach, "It shows under Agents in the sidebar. It starts work only when it is given a job.");
        assert!(!c.sends);
        assert_eq!(c.verb, "Make the agent");
        assert_eq!(c.done, "Made the agent Bakery reports");
        assert_eq!(c.not_done, "No agent was made.");
        assert_eq!(c.failed, "The agent was not made. Try again in a moment.");
        plain_card(c);
        assert!(told(&make).contains("do not message it yet"));
        // Stopping one, with what it is doing.
        let stop = propose_stop_agent("Scout", "Reorder yesterday's lunch from the usual place");
        let c = &stop.card;
        assert_eq!(c.line, "Stop Scout");
        assert_eq!(c.fields, vec![CardField { label: "Agent".into(), value: "Scout".into() }, CardField { label: "Doing".into(), value: "Reorder yesterday's lunch from the usual place".into() }]);
        assert_eq!(c.reach, "Scout stops what it is doing now. Nothing more is sent or paid.");
        assert_eq!(c.verb, "Stop the agent");
        assert_eq!(c.doing, "Stopping Scout…");
        assert_eq!(c.done, "Stopped Scout");
        assert_eq!(c.not_done, "Scout keeps working.");
        assert_eq!(c.failed, "Scout was not stopped. It may have finished already. Look in Agents.");
        plain_card(c);
        // Idle: no Doing line.
        assert_eq!(propose_stop_agent("Scout", "").card.fields.len(), 1);
    }

    #[test]
    fn nothing_is_sent_made_or_stopped_before_the_press() {
        let cards = [
            propose_send_of("WhatsApp", "Rowan Harne", "unique draft 7f3a: see you at six", false),
            propose_make_agent("Scout", "Orders lunch."),
            propose_stop_agent("Scout", "Ordering lunch"),
        ];
        for a in &cards {
            // Proposed and waiting: nothing ran.
            let now = actions_in_all(&a.id);
            assert_eq!((now.state.as_str(), now.result.as_deref()), ("proposed", None), "{}", a.kind);
            // A press with another seal is refused and claims nothing.
            assert!(claim(&a.id, "not-what-was-shown").is_err());
            assert_eq!(actions_in_all(&a.id).state, "proposed");
            // These kinds cannot be edited into something else on the way.
            assert!(edit_in(&a.id, &json!({ "text": "other words", "name": "Other" })).is_err());
            assert_eq!(actions_in_all(&a.id).seal, a.seal);
        }
        // Not now: never runs, not on a press nor on a spoken yes.
        cancel_in(&cards[0].id).unwrap();
        assert!(matches!(claim(&cards[0].id, &cards[0].seal), Ok(Claim::Already(x)) if x.state == "cancelled"));
        // The send itself goes only for the very draft the card showed:
        // another draft, or none waiting, sends nothing.
        assert!(crate::screen_look::send_draft("WhatsApp", "unique draft 7f3a: see you at six", false).is_err());
        // The card's run keeps that rule.
        let storage = Storage::in_memory_for_tests();
        assert!(run(&storage, &cards[0], None).is_err(), "no draft of Jelly's is waiting, so nothing is pressed");
    }

    #[test]
    fn a_typed_answer_asks_on_a_card_and_a_yes_already_given_runs() {
        let _turn = SESSION_TESTS.lock().unwrap_or_else(|e| e.into_inner());
        set_current_session(None);
        assert!(!wants_card(), "outside a typed answer (an agent's own card, the phone) it is not asked twice");
        set_current_session(Some("chat-cards".into()));
        assert!(wants_card(), "in a typed answer: a card");
        assert!(!with_yes_given(wants_card), "a yes already given on an agent's card is not asked again");
        assert!(wants_card(), "only for that call");
        let a = propose_make_agent("Scout", "Orders lunch.");
        set_current_session(None);
        assert_eq!(a.session_id.as_deref(), Some("chat-cards"), "the card shows under that answer");
        // Every place these acts can run asks first.
        let tools = include_str!("memory_tools.rs");
        assert!(tools.contains("\"stop_agent\" if crate::actions::wants_card()") && tools.contains("\"make_agent\" if crate::actions::wants_card()"));
        assert!(tools.contains("None if crate::actions::wants_card() => match crate::actions::propose_send("));
        let talk = include_str!("agent.rs");
        assert!(talk.contains("talk_send_card(app, &storage, None,") && talk.contains("talk_send_card(app, &storage, Some(&said), false)"));
        assert!(talk.contains("talk_card(app, crate::actions::MAKE_AGENT_KIND)") && talk.contains("talk_card(app, crate::actions::STOP_AGENT_KIND)"));
    }
}
