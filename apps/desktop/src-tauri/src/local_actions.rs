//! The agents' use of the person's connected apps, for the build with no
//! account: their Google mail, calendar, contacts and Drive read through
//! Google on this computer, and Smart Jelly's own actions (an email saved
//! or sent, an event added, moved or cancelled, a doc made, a task added)
//! carried out only after the person's yes in the agent's chat. The main
//! app's agents have these through the server (agent_do.ts "google" and
//! "jelly"); here they run through the same relay key as the browser
//! (owner, 2026-12-11: "The open app should not lack with anything").

use crate::actions::PendingAction;
use crate::agents::{Agent, AgentTurn};
use crate::storage::Storage;
use crate::vector_store::VectorStore;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter, Manager};

pub(crate) const GOOGLE: &str = "google";
pub(crate) const JELLY: &str = "jelly";
/// The apps the person connected in Settings, Connected apps (connectors.rs):
/// each one's own tools, through this computer. A tool that changes
/// something there waits for the person's yes in the agent's chat, as
/// Jelly's own acts do (owner, 2026-12-12: "provide every app connection
/// which has automation/mcp/api option open").
pub(crate) const CONNECTOR: &str = "connector";

/// The Google apps an agent reads, and the scope's app each needs.
const GOOGLE_APPS: &[(&str, &str)] = &[("mail", "gmail"), ("calendar", "calendar"), ("contacts", "contacts"), ("drive", "drive")];

/// Jelly's tools that work in the person's Google account, with the
/// scope's app each needs: these want Google connected here and the
/// agent's Google switch on.
const GOOGLE_JELLY: &[(&str, &str)] = &[
    ("draft_email", "gmail"),
    ("create_calendar_event", "calendar"),
    ("change_calendar_event", "calendar"),
    ("create_document", "drive"),
    ("create_spreadsheet", "drive"),
    ("create_presentation", "drive"),
    ("revise_presentation", "drive"),
    ("contacts", "contacts"),
];

/// The acts that propose first: what will be made is built once, shown to
/// the person, and exactly that is carried out after their yes.
const PROPOSES: &[&str] = &["draft_email", "create_calendar_event", "change_calendar_event", "create_document", "create_spreadsheet", "create_presentation", "revise_presentation"];

/// How local_browser's question answers a tap on the step's button.
const SAID_YES: &str = "THE PERSON SAID YES to exactly this step";

/// A yes given after the run stopped to wait holds this long.
const PENDING_FOR: Duration = Duration::from_secs(24 * 60 * 60);
const TEXT_MAX: usize = 12_000;

fn ok(text: &str) -> Value {
    json!({ "ok": true, "text": text.chars().take(TEXT_MAX).collect::<String>() })
}

fn refused(why: &str) -> Value {
    json!({ "ok": false, "error": why })
}

fn s(args: &Value, k: &str) -> String {
    args.get(k).and_then(|v| v.as_str()).map(|v| v.trim().to_string()).unwrap_or_default()
}

fn short(t: &str, max: usize) -> String {
    let one = t.split_whitespace().collect::<Vec<_>>().join(" ");
    if one.chars().count() <= max {
        return one;
    }
    format!("{}...", one.chars().take(max).collect::<String>().trim_end())
}

/// One of these tools, for the run whose relay key is `key`. Blocking, on
/// the relay's thread; no lock is held across Google or the question.
pub(crate) fn call(app: &AppHandle, key: &str, agent_id: &str, tool: &str, args: &Value) -> Value {
    let storage = app.state::<Storage>();
    let Some(agent) = crate::local_agents::list(&storage).into_iter().find(|a| a.id == agent_id) else {
        return refused("This agent is not here any more.");
    };
    match tool {
        GOOGLE => read_google(app, &storage, &agent, args),
        CONNECTOR => connector(app, key, &storage, &agent, args),
        _ => jelly(app, key, &storage, &agent, args),
    }
}

// ---- may it use Google now ------------------------------------------------------------------

/// Why this agent may not use Google for `app` (a scope's app) now, in
/// words for it; None when it may.
fn google_blocked(switch_on: bool, available: bool, tokens: Option<&crate::google_auth::Tokens>, trouble: bool, app: &str) -> Option<String> {
    let Some(t) = tokens.filter(|t| available && !t.refresh_token.is_empty()) else {
        return Some("Google is not connected on this computer. Tell the person in one line that they can connect it in Settings, Connected apps, and carry on without it.".into());
    };
    if trouble {
        return Some(format!("Google was connected as {}, but that access has expired or was removed. Tell the person in one line that Google needs connecting again in Settings, Connected apps, and carry on without it.", t.email));
    }
    if !switch_on {
        return Some("Google is switched off for you. Tell the person in one line that they can switch it on in your Details, under May use, and carry on without it.".into());
    }
    if !t.has(app) {
        let name = match app {
            "gmail" => "Gmail",
            "calendar" => "Google Calendar",
            "contacts" => "Google Contacts",
            _ => "Google Drive",
        };
        return Some(format!("{name} was not allowed when Google was connected. Tell the person in one line that they can connect Google again in Settings, Connected apps, and allow it, and carry on without it."));
    }
    None
}

fn blocked(storage: &Storage, agent: &Agent, app: &str) -> Option<String> {
    let tokens = crate::google_auth::load();
    let available = crate::features::enabled(storage, "google_apps");
    let trouble = !storage.get_string_setting("google_trouble", "").is_empty();
    google_blocked(agent.may_google, available, tokens.as_ref(), trouble, app)
}

fn read_google(app: &AppHandle, storage: &Storage, agent: &Agent, args: &Value) -> Value {
    let which = s(args, "app").to_lowercase();
    let Some((_, scope)) = GOOGLE_APPS.iter().find(|(a, _)| *a == which) else {
        return refused("app is one of mail, calendar, contacts or drive.");
    };
    if let Some(why) = blocked(storage, agent, scope) {
        return refused(&why);
    }
    let vectors = app.state::<VectorStore>();
    let text = crate::google_sync::for_agent(storage, &vectors, &which, args);
    let what = match which.as_str() {
        "mail" => "Read your Gmail",
        "calendar" => "Read your calendar",
        "contacts" => "Read your contacts",
        _ => "Read your Google Drive",
    };
    crate::local_browser::step_note(app, &agent.id, what);
    crate::local_browser::trace_line(&agent.id, &format!("google {which} {}", short(&s(args, "query"), 120)));
    ok(&text)
}

// ---- Smart Jelly's own tools ----------------------------------------------------------------

fn google_scope_of(tool: &str) -> Option<&'static str> {
    GOOGLE_JELLY.iter().find(|(t, _)| *t == tool).map(|(_, a)| *a)
}

/// What this agent can use here, for `jelly` with no tool.
fn access(storage: &Storage, agent: &Agent) -> String {
    let google = match blocked(storage, agent, "gmail") {
        None => format!("Google: connected as {}, read with the google tool.", crate::google_auth::load().map(|t| t.email).unwrap_or_default()),
        Some(why) => format!("Google: {why}"),
    };
    format!("{google}\n{}\n{}", crate::memory_tools::agent_access_line(), crate::connectors::access_line(storage, &agent.id))
}

fn jelly(app: &AppHandle, key: &str, storage: &Storage, agent: &Agent, args: &Value) -> Value {
    let tool = s(args, "tool");
    let inner = args.get("args").filter(|v| v.is_object()).cloned().unwrap_or_else(|| json!({}));
    let reads = crate::memory_tools::AGENT_READS.contains(&tool.as_str());
    let acts = crate::memory_tools::AGENT_ACTS.contains(&tool.as_str());
    if !reads && !acts {
        let head = if tool.is_empty() { String::new() } else { format!("There is no tool called {tool:?} here. ") };
        return ok(&format!("{head}What you can use with jelly {{tool, args}}:\n{}", access(storage, agent)));
    }
    if let Some(scope) = google_scope_of(&tool) {
        if let Some(why) = blocked(storage, agent, scope) {
            return refused(&why);
        }
    } else if !agent.may_memory {
        return refused("Your memory switch is off, so Smart Jelly's own tools are not yours to use. Work from the chat.");
    }
    let vectors = app.state::<VectorStore>();
    if reads {
        let text = crate::procedural::as_agent(Some(agent.id.as_str()), || crate::memory_tools::for_agent(storage, &vectors, &tool, &inner, false, false, crate::jobs::now_ms()));
        crate::local_browser::step_note(app, &agent.id, "Looked in Smart Jelly");
        crate::local_browser::trace_line(&agent.id, &format!("jelly {tool}"));
        return ok(&text);
    }
    act(app, key, storage, &vectors, agent, &tool, &inner)
}

/// The question the person is asked, and the step its button names.
#[derive(Debug, Clone, PartialEq)]
struct Ask {
    question: String,
    label: String,
    step: String,
    doing: String,
}

fn ask_of(question: String, label: &str, step: String, doing: &str) -> Ask {
    Ask { question, label: label.into(), step, doing: doing.into() }
}

/// For something proposed (actions.rs kinds), shown in full above the question.
fn proposal_words(kind: &str, send: bool, title: &str) -> Ask {
    let t = short(title, 140);
    match (kind, send) {
        ("email", true) => ask_of(format!("Send this email? {t}"), "Send the email", format!("Send {t} from your Gmail. It goes to the people it is addressed to."), "Sending the email"),
        ("email", false) => ask_of(format!("Save this email as a draft? {t}"), "Save the draft", format!("Save {t} as a draft in your Gmail. Nothing is sent."), "Saving the draft"),
        ("event", _) => ask_of(format!("Add this to your calendar? {t}"), "Add the event", format!("Add {t} to your Google Calendar. Anyone invited gets an email."), "Adding the event"),
        ("event_move", _) => ask_of(format!("Move this event? {t}"), "Move the event", format!("Move {t} on your Google Calendar. Anyone invited gets an email."), "Moving the event"),
        ("event_cancel", _) => ask_of(format!("Cancel this event? {t}"), "Cancel the event", format!("Cancel {t} on your Google Calendar. Anyone invited gets an email."), "Cancelling the event"),
        ("doc", _) => ask_of(format!("Make this Google Doc? {t}"), "Make the doc", format!("Make {t} in your Google Drive. It is not shared."), "Making the doc"),
        ("sheet", _) => ask_of(format!("Make this Google Sheet? {t}"), "Make the sheet", format!("Make {t} in your Google Drive. It is not shared."), "Making the sheet"),
        ("slides", _) => ask_of(format!("Make this deck? {t}"), "Make the deck", format!("Make {t} in your Google Drive. It is not shared."), "Making the deck"),
        ("deck_update", _) => ask_of(format!("Change this deck? {t}"), "Change the deck", format!("Change {t} in your Google Drive."), "Changing the deck"),
        // A button named with its verb, never a plain "Go ahead" (board
        // "Ask Jelly yes card", owner 2026-12-12).
        _ => ask_of(format!("Do this? {t}"), "Do it now", t.clone(), "Working on it"),
    }
}

/// For the acts that change something in Smart Jelly or type for them.
/// `task`: the open loop close_open_loop names, as its words.
fn act_words(tool: &str, args: &Value, task: Option<String>) -> Ask {
    let a = |k: &str| short(&s(args, k), 300);
    let app = || if a("app").is_empty() { "the app in front of you".to_string() } else { a("app") };
    let here = "Nothing leaves this computer.";
    match tool {
        "correct_memory" => ask_of(format!("Correct what Smart Jelly remembers about {}: {} is {}?", a("person"), a("fact_type"), a("new_value")), "Correct the memory", format!("Change what Smart Jelly remembers about {}. {here}", a("person")), "Correcting the memory"),
        "add_open_loop" => ask_of(format!("Add this to your Tasks: {}?", a("text")), "Add the task", format!("Add it to Tasks in Smart Jelly. {here}"), "Adding the task"),
        "close_open_loop" => {
            let what = task.unwrap_or_else(|| a("id"));
            if s(args, "how") == "dismissed" {
                ask_of(format!("Dismiss this task: {what}?"), "Dismiss the task", format!("Dismiss it in Tasks in Smart Jelly. {here}"), "Dismissing the task")
            } else {
                ask_of(format!("Mark this task done: {what}?"), "Mark it done", format!("Mark it done in Tasks in Smart Jelly. {here}"), "Marking it done")
            }
        }
        "write_note" => ask_of(format!("Save a note in Notepad: {}?", if a("title").is_empty() { short(&s(args, "body"), 80) } else { a("title") }), "Save the note", format!("Save it in Notepad in Smart Jelly. {here}"), "Saving the note"),
        "message_agent" => ask_of(format!("Give {} this message: {}?", a("name"), a("text")), "Message the agent", format!("Send {} this message in Smart Jelly. {here}", a("name")), "Messaging the agent"),
        "make_agent" => ask_of(format!("Make a new agent called {}: {}?", a("name"), a("brief")), "Make the agent", format!("Make the agent {} in Smart Jelly. {here}", a("name")), "Making the agent"),
        "stop_agent" => ask_of(format!("Stop {}?", a("name")), "Stop the agent", format!("Stop what {} is doing. Nothing is paid.", a("name")), "Stopping the agent"),
        "type_into_app" => {
            if args.get("send").and_then(|v| v.as_bool()) == Some(true) {
                ask_of(format!("Type this into {} and send it: {}?", app(), a("text")), "Type and send", format!("Type it into {} and send it. It goes to whoever that box sends to.", app()), "Typing and sending")
            } else {
                ask_of(format!("Type this into {}, without sending: {}?", app(), a("text")), "Type it in", format!("Type it into {}. Nothing is sent.", app()), "Typing it in")
            }
        }
        "type_saved_note" => ask_of(format!("Type your saved note \"{}\" into {}?", a("note"), app()), "Type the note", format!("Type it into {}. Nothing is sent.", app()), "Typing the note"),
        _ => {
            let what = tool.replace('_', " ");
            ask_of(format!("Do this in Smart Jelly: {what}?"), &crate::actions::verb_label(&what, "Smart Jelly"), format!("Do {what} in Smart Jelly."), "Working on it")
        }
    }
}

// ---- the person's connected apps -----------------------------------------------------------

/// The question for a connected app's tool that changes something there.
/// The button is the tool's own verb ("Create the page"), not a plain "Go
/// ahead" (board "Ask Jelly yes card", owner 2026-12-12).
fn connector_words(app: &str, title: &str, args: &Value) -> Ask {
    let what = args_preview(args, 200);
    let with = if what.is_empty() { String::new() } else { format!(" {what}") };
    ask_of(
        format!("Use {title} in {app}?{with}"),
        &crate::actions::verb_label(title, app),
        format!("{title} in {app}, with what is shown above. It can change things in {app} or reach other people there."),
        &format!("Working in {app}"),
    )
}

/// A tool's arguments as a person reads them: one "name: value" a line.
fn args_preview(args: &Value, max: usize) -> String {
    let Some(m) = args.as_object() else { return String::new() };
    let lines: Vec<String> = m
        .iter()
        .map(|(k, v)| {
            let v = match v {
                Value::String(t) => t.clone(),
                other => other.to_string(),
            };
            format!("{}: {}", k.replace('_', " "), short(&v, max))
        })
        .collect();
    lines.join("\n")
}

fn connector(app: &AppHandle, key: &str, storage: &Storage, agent: &Agent, args: &Value) -> Value {
    let (name, tool) = (s(args, "connector"), s(args, "tool"));
    if name.is_empty() || tool.is_empty() {
        return ok(&crate::connectors::access_line(storage, &agent.id));
    }
    let inner = args.get("args").filter(|v| v.is_object()).cloned().unwrap_or_else(|| json!({}));
    let call = |approved: bool| json!({ "op": "call", "connector": name, "tool": tool, "args": inner, "agent": agent.id, "approved": approved });
    let print = fingerprint(&format!("{CONNECTOR}|{}|{tool}", name.to_lowercase()), &inner);
    if take_yes(&agent.id, &print, last_said(storage, &agent.id).as_deref()).is_some() {
        return connector_done(app, key, storage, agent, &call(true), &name, &tool);
    }
    // No lock is held here: the list is read, then the service is called.
    let said = crate::connectors::for_agent(storage, &call(false));
    if let Some(rest) = said.strip_prefix("NEEDS_SIGN_IN ") {
        let app_name = rest.split('\t').next().unwrap_or(&name).to_string();
        return refused(&format!("{app_name} needs connecting again. Tell the person in one line that they can press Connect next to {app_name} in Settings, Connected apps, and carry on without it."));
    }
    let Some(title) = said.strip_prefix("NEEDS_YES ").map(|t| t.trim().to_string()) else {
        crate::local_browser::step_note(app, &agent.id, &format!("Used {name}"));
        crate::local_browser::trace_line(&agent.id, &format!("connector {name} {tool}"));
        return ok(&said);
    };
    let words = connector_words(&name, &title, &inner);
    let preview = args_preview(&inner, 600);
    show(app, storage, &agent.id, &format!("{name}: {title}"), if preview.is_empty() { "Nothing else is sent with it." } else { preview.as_str() });
    pending().lock().unwrap_or_else(|e| e.into_inner()).insert(agent.id.clone(), Pending { print: print.clone(), label: words.label.clone(), proposal: None, at: Instant::now() });
    crate::local_browser::trace_line(&agent.id, &format!("connector {name} {tool}: asked for a yes"));
    let asked = crate::local_browser::from_relay(
        app,
        &json!({ "key": key, "tool": "browser_ask_person", "args": { "question": words.question, "next": { "label": words.label, "step": words.step, "doing": words.doing } } }),
    );
    let answer = asked.get("text").and_then(|t| t.as_str()).unwrap_or("").to_string();
    if asked.get("ok").and_then(|o| o.as_bool()) != Some(true) {
        pending().lock().unwrap_or_else(|e| e.into_inner()).remove(&agent.id);
        return refused(asked.get("error").and_then(|e| e.as_str()).unwrap_or("The person could not be asked."));
    }
    if answer.starts_with(SAID_YES) {
        pending().lock().unwrap_or_else(|e| e.into_inner()).remove(&agent.id);
        return connector_done(app, key, storage, agent, &call(true), &name, &tool);
    }
    if answer.starts_with("No answer yet") {
        return ok(&format!("Nothing was done: it waits for the person's yes. When they said yes, call connector again with the same connector, tool and args, and it is done without asking again. {answer}"));
    }
    pending().lock().unwrap_or_else(|e| e.into_inner()).remove(&agent.id);
    ok(&format!("The person did not say yes, so nothing was done. {answer}"))
}

/// The tool run after the person's yes.
fn connector_done(app: &AppHandle, key: &str, storage: &Storage, agent: &Agent, call: &Value, name: &str, tool: &str) -> Value {
    crate::local_browser::mark_acted(key);
    let text = crate::connectors::for_agent(storage, call);
    if text.starts_with("NEEDS_SIGN_IN ") {
        crate::local_browser::step_note(app, &agent.id, &format!("Could not use {name}"));
        return refused(&format!("{name} needs connecting again, so nothing was done. Tell the person in one line that they can press Connect next to {name} in Settings, Connected apps."));
    }
    crate::local_browser::step_note(app, &agent.id, &format!("Done in {name}"));
    crate::local_browser::trace_line(&agent.id, &format!("connector {name} {tool}: done after a yes"));
    ok(&text)
}

// ---- a yes given after the run stopped to wait -----------------------------------------------

struct Pending {
    print: String,
    label: String,
    proposal: Option<PendingAction>,
    at: Instant,
}

fn pending() -> &'static Mutex<HashMap<String, Pending>> {
    static P: OnceLock<Mutex<HashMap<String, Pending>>> = OnceLock::new();
    P.get_or_init(|| Mutex::new(HashMap::new()))
}

/// The same call, whatever order its arguments came in.
fn fingerprint(tool: &str, args: &Value) -> String {
    fn sorted(v: &Value) -> Value {
        match v {
            Value::Object(m) => {
                let mut keys: Vec<&String> = m.keys().collect();
                keys.sort();
                let mut out = serde_json::Map::new();
                for k in keys {
                    out.insert(k.clone(), sorted(&m[k]));
                }
                Value::Object(out)
            }
            Value::Array(a) => Value::Array(a.iter().map(sorted).collect()),
            Value::String(t) => Value::String(t.trim().to_string()),
            other => other.clone(),
        }
    }
    format!("{tool}|{}", sorted(args))
}

/// Whether the person's last words in the chat are the yes to `label`.
fn is_yes_to(label: &str, last_said: Option<&str>) -> bool {
    last_said.is_some_and(|t| t.trim() == crate::final_step::yes_value(label))
}

/// The proposal this agent asked about, when the person's last message is
/// their yes to exactly this call. Taken: a yes is used once.
fn take_yes(agent_id: &str, print: &str, last_said: Option<&str>) -> Option<Option<PendingAction>> {
    let mut all = pending().lock().unwrap_or_else(|e| e.into_inner());
    let p = all.get(agent_id)?;
    if p.print != print || p.at.elapsed() > PENDING_FOR || !is_yes_to(&p.label, last_said) {
        return None;
    }
    all.remove(agent_id).map(|p| p.proposal)
}

fn last_said(storage: &Storage, agent_id: &str) -> Option<String> {
    crate::agents::kept_turns(storage, agent_id).into_iter().rev().find(|t| t.role == "user").map(|t| t.text)
}

// ---- asking, then doing ---------------------------------------------------------------------

/// The acts done at once, with no card (memory_tools.rs INSIDE).
const INSIDE: &[&str] = crate::memory_tools::INSIDE;

fn act(app: &AppHandle, key: &str, storage: &Storage, vectors: &VectorStore, agent: &Agent, tool: &str, args: &Value) -> Value {
    let print = fingerprint(tool, args);
    let send = tool == "draft_email" && args.get("send").and_then(|v| v.as_bool()) == Some(true);
    if INSIDE.contains(&tool) {
        crate::local_browser::trace_line(&agent.id, &format!("jelly {tool}: done, it stays inside Smart Jelly"));
        return carry_out(app, key, storage, vectors, agent, tool, args, None, send);
    }
    if let Some(proposal) = take_yes(&agent.id, &print, last_said(storage, &agent.id).as_deref()) {
        return carry_out(app, key, storage, vectors, agent, tool, args, proposal, send);
    }
    let now = crate::jobs::now_ms();
    let (proposal, words) = if PROPOSES.contains(&tool) {
        match crate::actions::proposed_by(|| crate::memory_tools::handle(storage, vectors, tool, args, now)) {
            Ok(p) => {
                let words = proposal_words(&p.kind, send, &p.title);
                (Some(p), words)
            }
            // Nothing to propose: the tool's own words say what is missing.
            Err(said) => return ok(&said),
        }
    } else {
        let task = (tool == "close_open_loop").then(|| storage.get_task(&s(args, "id")).map(|t| t.description)).flatten();
        (None, act_words(tool, args, task))
    };
    // What will go out, in full, above the question.
    if let Some(p) = &proposal {
        show(app, storage, &agent.id, &p.title, &p.preview);
    }
    pending().lock().unwrap_or_else(|e| e.into_inner()).insert(agent.id.clone(), Pending { print: print.clone(), label: words.label.clone(), proposal: proposal.clone(), at: Instant::now() });
    crate::local_browser::trace_line(&agent.id, &format!("jelly {tool}: asked for a yes"));
    let asked = crate::local_browser::from_relay(
        app,
        &json!({ "key": key, "tool": "browser_ask_person", "args": { "question": words.question, "next": { "label": words.label, "step": words.step, "doing": words.doing } } }),
    );
    let said = asked.get("text").and_then(|t| t.as_str()).unwrap_or("").to_string();
    if asked.get("ok").and_then(|o| o.as_bool()) != Some(true) {
        pending().lock().unwrap_or_else(|e| e.into_inner()).remove(&agent.id);
        return refused(asked.get("error").and_then(|e| e.as_str()).unwrap_or("The person could not be asked."));
    }
    if said.starts_with(SAID_YES) {
        let p = pending().lock().unwrap_or_else(|e| e.into_inner()).remove(&agent.id).filter(|p| p.print == print).map(|p| p.proposal).unwrap_or(proposal);
        return carry_out(app, key, storage, vectors, agent, tool, args, p, send);
    }
    if said.starts_with("No answer yet") {
        return ok(&format!("Nothing was done: it waits for the person's yes. When they said yes, call jelly again with the same tool and args, and it is done without asking again. {said}"));
    }
    pending().lock().unwrap_or_else(|e| e.into_inner()).remove(&agent.id);
    ok(&format!("The person did not say yes, so nothing was done. {said}"))
}

/// A report card in the agent's chat with what will be sent or made.
fn show(app: &AppHandle, storage: &Storage, agent_id: &str, title: &str, preview: &str) {
    let turn = AgentTurn {
        id: uuid::Uuid::new_v4().to_string(),
        role: "agent".into(),
        text: "This is ready and waits for your yes.".into(),
        chips: None,
        card: Some(json!({ "kind": "report", "title": title, "text": crate::openai::plain_dashes(preview) })),
        image: None,
        step: None,
        mark: None,
        ack: None,
        at: chrono::Utc::now().to_rfc3339(),
    };
    crate::agents::merge_turns(storage, agent_id, vec![turn]);
    let _ = app.emit("agent-turns-changed", agent_id);
}

#[allow(clippy::too_many_arguments)]
fn carry_out(app: &AppHandle, key: &str, storage: &Storage, vectors: &VectorStore, agent: &Agent, tool: &str, args: &Value, proposal: Option<PendingAction>, send: bool) -> Value {
    crate::local_browser::mark_acted(key);
    let text = match &proposal {
        Some(p) => crate::actions::run_for_agent(storage, p, send),
        // The yes is the approval for_agent waits on.
        None => crate::procedural::as_agent(Some(agent.id.as_str()), || crate::memory_tools::for_agent(storage, vectors, tool, args, true, false, crate::jobs::now_ms())),
    };
    let failed = text.starts_with("FAILED");
    let what = match &proposal {
        Some(p) => short(&p.title, 100),
        None => tool.replace('_', " "),
    };
    crate::local_browser::step_note(app, &agent.id, &if failed { format!("Could not do: {what}") } else { format!("Done: {what}") });
    crate::local_browser::trace_line(&agent.id, &format!("jelly {tool}: {}", short(&text, 200)));
    ok(&text)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tokens(scope: &str) -> crate::google_auth::Tokens {
        crate::google_auth::Tokens { refresh_token: "r".into(), scope: scope.into(), email: "me@example.com".into(), ..Default::default() }
    }

    fn plain(words: &str) {
        assert!(!words.contains('\u{2014}') && !words.contains('\u{2013}') && !words.contains("http") && !words.contains("server"), "{words}");
    }

    #[test]
    fn google_is_used_only_when_connected_allowed_and_switched_on() {
        let all = tokens("https://www.googleapis.com/auth/gmail.readonly https://www.googleapis.com/auth/calendar.events");
        assert_eq!(google_blocked(true, true, Some(&all), false, "gmail"), None);
        assert_eq!(google_blocked(true, true, Some(&all), false, "calendar"), None);
        let not = google_blocked(true, true, None, false, "gmail").unwrap();
        assert!(not.contains("not connected"), "{not}");
        // Connected before, but not usable in this build: the same words.
        assert_eq!(google_blocked(true, false, Some(&all), false, "gmail").unwrap(), not);
        assert_eq!(google_blocked(true, true, Some(&crate::google_auth::Tokens::default()), false, "gmail").unwrap(), not);
        assert!(google_blocked(true, true, Some(&all), true, "gmail").unwrap().contains("expired"));
        assert!(google_blocked(false, true, Some(&all), false, "gmail").unwrap().contains("switched off for you"));
        assert!(google_blocked(true, true, Some(&all), false, "drive").unwrap().starts_with("Google Drive was not allowed"));
        for w in [not, google_blocked(false, true, Some(&all), false, "gmail").unwrap()] {
            plain(&w);
        }
    }

    #[test]
    fn the_google_tools_here_are_jellys_own_agent_tools() {
        for (t, app) in GOOGLE_JELLY {
            assert!(crate::memory_tools::AGENT_ACTS.contains(t) || crate::memory_tools::AGENT_READS.contains(t), "{t}");
            assert!(["gmail", "calendar", "contacts", "drive"].contains(app));
        }
        for t in PROPOSES {
            assert!(crate::memory_tools::AGENT_ACTS.contains(t) && google_scope_of(t).is_some(), "{t}");
        }
        // Every other act has its own question.
        for t in crate::memory_tools::AGENT_ACTS.iter().filter(|t| !PROPOSES.contains(*t)) {
            assert_ne!(act_words(t, &json!({ "name": "Scout", "text": "hi" }), None).label, "Go ahead", "{t}");
        }
    }

    #[test]
    fn each_question_names_its_step_with_a_short_verb_button() {
        let mut all: Vec<Ask> = ["email", "event", "event_move", "event_cancel", "doc", "sheet", "slides", "deck_update"].iter().map(|k| proposal_words(k, false, "Email to Asha · Launch notes")).collect();
        all.push(proposal_words("email", true, "Email to Asha · Launch notes"));
        all.extend(crate::memory_tools::AGENT_ACTS.iter().filter(|t| !PROPOSES.contains(*t)).map(|t| act_words(t, &json!({ "name": "Scout", "text": "Find flights", "send": true }), Some("Reply to Asha".into()))));
        for a in &all {
            let n = a.label.split_whitespace().count();
            assert!((2..=4).contains(&n), "{a:?}");
            assert!(!a.question.is_empty() && !a.step.is_empty() && !a.doing.is_empty(), "{a:?}");
            assert!(crate::final_step::of_card(&json!({ "kind": "question", "next": { "label": a.label, "step": a.step } })).is_some(), "{a:?}");
            for w in [&a.question, &a.label, &a.step, &a.doing] {
                plain(w);
            }
        }
        // A draft says nothing is sent; sending says where it goes.
        assert!(proposal_words("email", false, "x").step.contains("Nothing is sent"));
        assert!(proposal_words("email", true, "x").step.contains("goes to"));
        // What stays inside Smart Jelly is done without a card; what goes
        // out, or types into another app, still asks.
        for t in INSIDE {
            assert!(crate::memory_tools::AGENT_ACTS.contains(t) && !PROPOSES.contains(t), "{t}");
            assert!(act_words(t, &json!({ "name": "Scout", "text": "hi", "person": "Asha" }), None).step.contains("Nothing leaves this computer") || *t == "stop_agent", "{t} would leave the computer");
        }
        for t in ["draft_email", "create_calendar_event", "create_document", "type_into_app", "type_saved_note"] {
            assert!(!INSIDE.contains(&t), "{t} goes out and must ask");
        }
        assert!(act_words("type_into_app", &json!({ "text": "hi" }), None).step.contains("Nothing is sent"));
        assert!(act_words("type_into_app", &json!({ "text": "hi", "send": true }), None).label == "Type and send");
        assert!(act_words("close_open_loop", &json!({ "id": "t1" }), Some("Reply to Asha".into())).question.contains("Reply to Asha"));
    }

    #[test]
    fn a_later_yes_stands_for_exactly_the_call_it_was_asked_for() {
        let a = fingerprint("draft_email", &json!({ "to": "Asha", "body": "Hi ", "send": true }));
        let b = fingerprint("draft_email", &json!({ "send": true, "body": "Hi", "to": "Asha" }));
        assert_eq!(a, b, "argument order does not matter");
        assert_ne!(a, fingerprint("draft_email", &json!({ "to": "Asha", "body": "Hi", "send": false })));
        let agent = "agent-yes-test";
        let yes = crate::final_step::yes_value("Send the email");
        pending().lock().unwrap().insert(agent.into(), Pending { print: a.clone(), label: "Send the email".into(), proposal: None, at: Instant::now() });
        assert!(take_yes(agent, &a, Some("No, wait")).is_none(), "another answer is not a yes");
        assert!(take_yes(agent, &a, None).is_none());
        assert!(take_yes(agent, "draft_email|{}", Some(&yes)).is_none(), "a yes is for that call only");
        assert!(take_yes(agent, &a, Some(&yes)).is_some());
        assert!(take_yes(agent, &a, Some(&yes)).is_none(), "used once");
        if let Some(old) = Instant::now().checked_sub(PENDING_FOR + Duration::from_secs(1)) {
            pending().lock().unwrap().insert(agent.into(), Pending { print: a.clone(), label: "Send the email".into(), proposal: None, at: old });
            assert!(take_yes(agent, &a, Some(&yes)).is_none(), "an old yes has gone stale");
        }
    }

    /// A connected app's tool that changes something is asked about like
    /// Jelly's own acts: a short verb button, plain words, the step named,
    /// and a yes that stands for exactly that call.
    #[test]
    fn a_connected_apps_change_is_asked_plainly_and_its_yes_is_for_that_call() {
        let a = connector_words("Notion", "Create page", &json!({ "title": "Launch notes", "parent_id": 12 }));
        assert_eq!(a.label, "Create the page", "the button is named with the verb");
        assert_eq!(connector_words("Linear", "Update issue status", &json!({})).label, "Update issue status");
        assert_ne!(connector_words("Linear", "Create a new issue in a project", &json!({})).label, "Go ahead");
        assert!(a.question.starts_with("Use Create page in Notion?") && a.question.contains("title: Launch notes") && a.question.contains("parent id: 12"), "{a:?}");
        assert!(crate::final_step::of_card(&json!({ "kind": "question", "next": { "label": a.label, "step": a.step } })).is_some());
        for w in [&a.question, &a.label, &a.step, &a.doing] {
            plain(w);
        }
        assert_eq!(args_preview(&json!("not an object"), 10), "");
        let one = fingerprint(&format!("{CONNECTOR}|notion|create_page"), &json!({ "title": "A" }));
        assert_ne!(one, fingerprint(&format!("{CONNECTOR}|linear|create_page"), &json!({ "title": "A" })), "a yes for one app is not a yes for another");
        assert_ne!(one, fingerprint("create_page", &json!({ "title": "A" })));
        assert!(crate::agent_tools::NAMES.contains(&CONNECTOR));
    }

    #[test]
    fn the_browsers_question_says_yes_as_this_reads_it() {
        let src = include_str!("local_browser.rs");
        assert!(src.contains(&format!("\"{SAID_YES}: {{}}")), "local_browser's ask answers a yes with {SAID_YES:?}");
        assert!(src.contains("\"No answer yet."));
    }
}
