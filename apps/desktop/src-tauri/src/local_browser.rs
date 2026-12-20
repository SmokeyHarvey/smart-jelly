//! The agents' browser with no Smart Jelly account (the open build).
//!
//! In the main app the server drives each agent's Chrome. Here the
//! person's own AI app drives it, through Jelly's relay: it reads the page
//! as text, clicks and types, and asks the person before the last step.
//! How a page is read and how each action is done are the server's
//! (line_browser.ts), carried over so both apps see pages the same way
//! (owner, 2026-12-09: "I do want you to copy the important things ... we
//! have an improved server version").
//!
//! It is the same Chrome, profile and sign-ins as the agents' browser
//! (`agent_browser.rs`): each agent works in a tab of its own, which its
//! Computer tab shows and the person can take over. Only a run Jelly
//! started may use it, with the key Jelly gave it (`lease`): another app
//! connected to the relay cannot.
//!
//! It never opens a page on this computer or its network, as OpenMausBot's
//! browser gate does not: a page cannot send the agent to a router or to
//! an app that only listens here.

use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde::Deserialize;
use serde_json::{json, Value};
use tauri::{AppHandle, Emitter, Manager};

use crate::agent_browser::{find_js, OwnCdp};
use crate::agents::{AgentTurn, Chip};
use crate::storage::Storage;

/// The most of a page's text one look brings back (line_browser.ts).
const SNAPSHOT_CHARS: usize = 6_000;
/// The most of one page `browser_read_all` brings back.
const READ_ALL_MAX: usize = 30_000;
/// A page lists this many elements at most: fields first, then buttons,
/// then links, those on screen before those below.
const ELEMENTS_MAX: usize = 110;
/// How long the page's content must stay unchanged to count as settled.
const QUIET_MS: u64 = 300;
/// How long a question waits for the person before the run ends; their
/// answer then starts the agent again with the page still open.
const ASK_WAIT: Duration = Duration::from_secs(15 * 60);
/// How long the agent waits while the person has the browser.
const HOLD_WAIT: Duration = Duration::from_secs(30 * 60);
/// How often a waiting question that watches the page looks at it.
const WATCH_EVERY: Duration = Duration::from_secs(4);
/// The judge of a watched page (owner's rule: meaning is the model's
/// call, never a keyword list).
const WATCH_SYSTEM: &str = "You say whether a web page now shows one thing. Answer JSON only: {\"shown\": true or false, \"line\": \"the page's own words that show it, under 20 words\"}. shown is true only when the page itself states it (an order confirmed, an order number, a payment received, a sign-in done), never because it might be, and never from a button, a code or a form that still waits.";
/// The answer a waiting question gets when they hand the browser back.
const HANDED_BACK: &str = "I'm done: I did it in the browser and handed it back. Look at the page and carry on.";
const HTTPS: &str = "https://";
const SITE_NOTES_KEY: &str = "browser_site_notes";
const SITE_NOTES_MAX: usize = 12;

/// The browser tools as the relay lists them, for the run's allow list.
pub(crate) const TOOLS: &[&str] = &[
    "browser_open",
    "browser_look",
    "browser_screenshot",
    "browser_click",
    "browser_type",
    "browser_select",
    "browser_keys",
    "browser_scroll",
    "browser_back",
    "browser_read_all",
    "browser_click_at",
    "browser_type_at",
    "browser_fill_login",
    "browser_ask_person",
    "browser_learn",
    UPLOAD,
    SECURE_FORM,
    SAVE_SPREADSHEET,
];

/// A file from this computer into the page's file box, through the
/// browser itself, so the Mac's own file window never opens (live
/// 2026-12-19: an agent clicked Instagram's "Select From Computer", a
/// window it could not see opened, and it asked the person to drag the
/// reel in). The main app's agents have upload {id, item} on the server.
pub(crate) const UPLOAD: &str = "browser_upload";

/// A private detail typed by the person into a secure form in the chat and
/// filled straight into the page, as the main app's secure form is
/// (agents.rs `agent_form_submit`; owner, 2026-12-13: the open app does
/// all the things the main app does).
pub(crate) const SECURE_FORM: &str = "browser_secure_form";

/// The step that saves a table as a .csv file (owner, 2026-12-11: "give
/// ... agents a 'save as spreadsheet' step, which would save or write a
/// .csv file, which the user can later open in any application").
pub(crate) const SAVE_SPREADSHEET: &str = "save_spreadsheet";
/// Rows and cells one spreadsheet may hold.
const SHEET_ROWS_MAX: usize = 5_000;
const SHEET_CELL_MAX: usize = 4_000;

/// What every run with the browser is told, after its own instructions.
/// The server's browser rules (agent_brain.ts, line_browser.ts), in the
/// words of these tools.
pub(crate) const RULES: &str = crate::named_prompt!("local_browser.rules", "YOU HAVE A WEB BROWSER on this computer: the smart-jelly browser tools. It is the agents' own Chrome, with the sites the person signed in to for their agents, not their everyday browser. You work in one tab; the person can watch it and take it over in your Computer tab.

How to use it. browser_open a web address, then act on what browser_look shows: the page's text and a numbered list of its elements. browser_click, browser_type, browser_select, browser_keys, browser_scroll and browser_back each answer with what changed and the page as it is now, so you seldom need browser_look in between. browser_read_all gives a long page's whole text at once: use it to read an article, a draft, a thread or a list instead of scrolling. An element listed as textbox is an editable box (a message editor, a comment box): type into it like any field. An element listed as iframe is a button from another site inside the page (a Continue with Google widget, a payment button): click it like any button. The list can miss a box or a button that a site builds inside its own components: when the page shows one you need and the list has nothing for it, browser_screenshot, then browser_click_at or browser_type_at at its place on that picture.

Check every step that should change the page before the next one: after a click that should open something, the page must show it; after typing, the box must hold your text; after Send, the thread must show your message. When the answer says the page did not change, never do the same thing again: a link that did nothing can be opened with browser_open at its address, a menu may need its own button, a page may need a scroll. Three tries on one thing that change nothing: move on and say so at the end.

Pick the source before you look. What Smart Jelly holds (memory, people, their connected mail and calendar) comes from the smart-jelly reading tools; the browser is for what lives on a website and for doing things there. Never open Gmail, Google Calendar or Google Contacts in the browser to read them. Use a web address only when the person, the to-do, memory or a page you read gives it; copy it exactly and never guess one.

Signing in. When a site asks for a password, call browser_fill_login with the ids of the username box and the password box: their saved login is typed for you and you never see it. Never type a password yourself and never ask for one in words. When there is no saved login, or the site wants a Google, Apple or Facebook sign-in, ask the person with browser_ask_person to sign in themselves with Sign in beside the site under Signed in in your Computer tab (a site not listed: its address in the box there). That opens a real Chrome window where the site's own checks pass, and the login reaches your browser by itself; then open the page again. Never ask them to sign in inside your tab with Take control: X and other sites block sign-ins there as unusual. A site that signs in with an email or a phone number and a one-time code you do yourself: type the email or number (from the chat or memory), press the button that sends the code, then ask for the code with browser_ask_person (the question says code) and type it; for a code split across separate digit boxes, click the first box and use browser_keys. When a site says the login is limited, locked or shows unusual activity, stop on that site at once and tell the person what it said. A page that wants to know a person is there (verify you are human, I'm not a robot, a puzzle): ask the person the same way, to sign in to that site with Sign in in your Computer tab, since the check passes in that window and your browser then carries it; then open the page again.

FILES INTO A PAGE. To attach a photo, a video or a document (a post's media, an application's attachment), never click the page's Choose file, Select from computer or Upload button: it opens a window outside your browser that you cannot see. Call browser_upload with the file's full path on this computer (a folder's path takes its newest file), and with the id of that button or of the file box when the page has several; the page takes the file as if the person chose it. A file named in the chat, in your Library or in a folder you were told about is yours to attach: never ask the person to drag it in.

THE LAST STEP. When everything is prepared and one final step is left that submits, sends, posts, publishes, books or cannot be undone (the last Submit, Send, Post or Publish button), and the person has not already said yes to exactly that, do not press it: call browser_ask_person with question and next, and wait for the answer. question is one or two short sentences on what you did and that you stopped before the last button. next is {label, step, check, doing}: label is the button they tap, two to four words that start with the verb (Submit the listing), never a bare yes; step is one line on exactly what you will press and where, then whether it pays, posts in public, sends to someone or is free; check is what the page must show afterwards for it to have worked; doing is the step while it runs. choices holds one or two other things they may want, never a yes. When the step cannot work yet because something is missing (a file, a choice only they can make), ask without next and say what is needed first. Their yes is for that one step only: do exactly it, look at the page, and say it worked only when the page shows what check names. You go on without stopping only where their own words tell you to do this kind of step without asking. Paying never counts as that.

Private details. When a box needs something only the person should type (a card number, expiry or security code, an ID, passport, tax or account number, a password a site asks for again in the middle of a step, a code sent to them), call browser_secure_form with the box's id, a short title, the box's label and its field kind: they type it in a secure form in your chat and it goes straight into the page. You never see it, and the box reads as a secret field afterwards. Never type such a detail yourself and never ask for it in words.

Paying. Card details go in only through browser_secure_form with field card. Before any order or booking with a price, browser_ask_person with the exact total and what it buys, and place it only after their yes. Once card details are in, no click goes through until they said yes to the step that pays.

WAITING ON THEM. When only the person can finish a step (pay by scanning a code with their phone, approve in their banking app, pass a check), ask once with browser_ask_person and give watch: one line on what this page will show once it is done (the order confirmed, an order number, a paid receipt). You then carry on by yourself the moment the page shows it; the person never has to tell you they are done, so never ask them to. When the page has not changed by the time the wait runs out, say so and ask what happened.

A yes they gave stands: when they approved something and it did not happen yet, do it as approved without asking again, unless the thing itself changed. Typed in a box is not sent: never say sent, posted or submitted on a click alone, only when the page shows it. A conversation that already shows your earlier message to that person was messaged before: do not send it twice.

Stuck is yours to solve. When a step fails, read what the failure says, look at the page again as a picture, and try another way before you ask. Ask the person only for what only they can give: a decision, an approval, a sign-in, a code, a file that exists nowhere you can reach. Never ask them to do a step for you.

When you work out how a site's form, sign-in or checkout behaves, browser_learn it in one line, so every agent knows it next time.");

// ---- which runs may use it -----------------------------------------------------------------

struct Lease {
    agent_id: String,
    goal: String,
    /// Whether it did anything beyond reading pages.
    acted: bool,
    /// The run's own stop, for Stop in the agent's Computer tab.
    stop: Arc<AtomicBool>,
}

fn leases() -> &'static Mutex<HashMap<String, Lease>> {
    static L: OnceLock<Mutex<HashMap<String, Lease>>> = OnceLock::new();
    L.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Whether this run may have the browser: no account (the open build or
/// no sign-in), and Jelly's relay reaches the run, whichever way the person
/// thinks: every AI app takes it, and their own key works through it
/// (own_engine.rs, key_agent.rs).
pub(crate) fn available(setup: &crate::own_engine::TaskSetup) -> bool {
    crate::own_ai::server_off() && setup.has_relay()
}

/// The same before a run is set up: for the words an agent says about itself.
pub(crate) fn possible() -> bool {
    crate::own_ai::server_off() && crate::own_engine::has_relay_now() && crate::own_engine::task_setup().is_ok()
}

/// A run's key to the browser, in the agent's tab.
pub(crate) fn lease(agent_id: &str, goal: &str, stop: Arc<AtomicBool>) -> String {
    let key = uuid::Uuid::new_v4().simple().to_string();
    leases().lock().unwrap_or_else(|e| e.into_inner()).insert(key.clone(), Lease { agent_id: agent_id.to_string(), goal: goal.chars().take(300).collect(), acted: false, stop });
    key
}

/// Stop in the agent's Computer tab: every run in its browser ends. True
/// when one was running.
pub(crate) fn stop_agent(agent_id: &str) -> bool {
    let mut any = false;
    for l in leases().lock().unwrap_or_else(|e| e.into_inner()).values().filter(|l| l.agent_id == agent_id) {
        l.stop.store(true, Ordering::SeqCst);
        any = true;
    }
    waiting().lock().unwrap_or_else(|e| e.into_inner()).remove(agent_id);
    forms().lock().unwrap_or_else(|e| e.into_inner()).remove(agent_id);
    holds().lock().unwrap_or_else(|e| e.into_inner()).remove(agent_id);
    any
}

/// The run ended: a question or a hold still open is let go, the
/// Computer tab says it ended, and the tab closes a while later unless
/// another run uses it. True when the run did more than read pages.
pub(crate) fn end(app: &AppHandle, key: &str, stopped: bool) -> bool {
    crate::agent_tools::end(key);
    card_in().lock().unwrap_or_else(|e| e.into_inner()).remove(key);
    after_yes().lock().unwrap_or_else(|e| e.into_inner()).remove(key);
    let Some(l) = leases().lock().unwrap_or_else(|e| e.into_inner()).remove(key) else { return false };
    let still_used = leases().lock().unwrap_or_else(|e| e.into_inner()).values().any(|o| o.agent_id == l.agent_id);
    if still_used {
        return l.acted;
    }
    waiting().lock().unwrap_or_else(|e| e.into_inner()).remove(&l.agent_id);
    forms().lock().unwrap_or_else(|e| e.into_inner()).remove(&l.agent_id);
    holds().lock().unwrap_or_else(|e| e.into_inner()).remove(&l.agent_id);
    let had_job = with_job(&l.agent_id, |j| {
        if j.id == key {
            j.state = if stopped { "stopped" } else { "done" };
            j.awaiting = None;
        }
    });
    if had_job {
        save_job(&app.state::<Storage>(), &l.agent_id);
        emit_job(app, &l.agent_id);
        crate::agent_browser::close_later(&l.agent_id);
    }
    l.acted
}

fn agent_of(key: &str) -> Option<(String, String)> {
    leases().lock().unwrap_or_else(|e| e.into_inner()).get(key).map(|l| (l.agent_id.clone(), l.goal.clone()))
}

/// The run did more than read: its last words then never say nothing was
/// sent (local_actions.rs sends and books after a yes, too).
pub(crate) fn mark_acted(key: &str) {
    if let Some(l) = leases().lock().unwrap_or_else(|e| e.into_inner()).get_mut(key) {
        l.acted = true;
    }
}

fn live(key: &str) -> bool {
    leases().lock().unwrap_or_else(|e| e.into_inner()).contains_key(key)
}

// ---- the job the Computer tab shows ------------------------------------------------------

struct Job {
    id: String,
    goal: String,
    site: String,
    state: &'static str,
    steps: Vec<(String, String, Option<&'static str>)>,
    started_at: i64,
    awaiting: Option<&'static str>,
    /// Every tool it used, reads too, with the page it was on: what its
    /// skill is written from (local_skills.rs). Not shown.
    trace: Vec<String>,
}

/// Lines of a job's trace kept, as the server keeps for its skill writer.
const TRACE_MAX: usize = 160;
/// Finished jobs kept on disk per agent (owner, 2026-12-10: yes to "each
/// job's activity is kept on disk, so you can look back at a finished job").
const JOBS_KEPT: usize = 20;

fn jobs_key(agent_id: &str) -> String {
    format!("browser_jobs_{agent_id}")
}

fn jobs() -> &'static Mutex<HashMap<String, Job>> {
    static J: OnceLock<Mutex<HashMap<String, Job>>> = OnceLock::new();
    J.get_or_init(|| Mutex::new(HashMap::new()))
}

fn with_job(agent_id: &str, f: impl FnOnce(&mut Job)) -> bool {
    let mut all = jobs().lock().unwrap_or_else(|e| e.into_inner());
    match all.get_mut(agent_id) {
        Some(j) => {
            f(j);
            true
        }
        None => false,
    }
}

/// The run's job, made on its first use of the browser.
fn begin_job(agent_id: &str, key: &str, goal: &str) {
    let mut all = jobs().lock().unwrap_or_else(|e| e.into_inner());
    if all.get(agent_id).is_some_and(|j| j.id == key) {
        return;
    }
    all.insert(agent_id.to_string(), Job { id: key.to_string(), goal: goal.to_string(), site: String::new(), state: "running", steps: Vec::new(), started_at: crate::jobs::now_ms(), awaiting: None, trace: Vec::new() });
}

/// One line of the job's trace.
fn trace(agent_id: &str, line: &str) {
    let line = crate::openai::plain_dashes(line.trim()).chars().take(400).collect::<String>();
    if line.is_empty() {
        return;
    }
    with_job(agent_id, |j| {
        let n = j.trace.len() + 1;
        j.trace.push(format!("{n}. {line}"));
        let over = j.trace.len().saturating_sub(TRACE_MAX);
        j.trace.drain(..over);
    });
}

/// The job as kept on disk: what the panel shows, and its trace.
fn save_job(storage: &Storage, agent_id: &str) {
    let Some(rec) = jobs().lock().unwrap_or_else(|e| e.into_inner()).get(agent_id).map(|j| {
        let mut v = job_json(j, agent_id);
        v["trace"] = json!(j.trace);
        v
    }) else {
        return;
    };
    let key = jobs_key(agent_id);
    let mut kept: Vec<Value> = serde_json::from_str(&storage.get_string_setting(&key, "[]")).unwrap_or_default();
    kept.retain(|k| k.get("id") != rec.get("id"));
    kept.push(rec);
    let over = kept.len().saturating_sub(JOBS_KEPT);
    kept.drain(..over);
    storage.set_string_setting(&key, &serde_json::to_string(&kept).unwrap_or_else(|_| "[]".into()));
}

/// The agent's finished jobs on disk, newest last, as the panel shows them.
fn kept_jobs(storage: &Storage, agent_id: &str) -> Vec<Value> {
    serde_json::from_str(&storage.get_string_setting(&jobs_key(agent_id), "[]")).unwrap_or_default()
}

/// A run's job when it ended, for its skill: how it ended and its trace.
pub(crate) struct Ran {
    pub state: String,
    pub trace: Vec<String>,
}

pub(crate) fn ran(agent_id: &str, key: &str) -> Option<Ran> {
    let all = jobs().lock().unwrap_or_else(|e| e.into_inner());
    let j = all.get(agent_id).filter(|j| j.id == key)?;
    Some(Ran { state: j.state.to_string(), trace: j.trace.clone() })
}

/// A line in the Computer tab's Activity, for the agents' other tools (agent_tools.rs).
pub(crate) fn step_note(app: &AppHandle, agent_id: &str, what: &str) {
    note_step(app, agent_id, what, None);
}

/// A line in the run's record, which its skill is written from.
pub(crate) fn trace_line(agent_id: &str, line: &str) {
    trace(agent_id, line);
}

fn note_step(app: &AppHandle, agent_id: &str, what: &str, mark: Option<&'static str>) {
    let what = crate::openai::plain_dashes(what.trim()).chars().take(160).collect::<String>();
    if what.is_empty() {
        return;
    }
    let had = with_job(agent_id, |j| {
        j.steps.push((chrono::Utc::now().to_rfc3339(), what, mark));
        let over = j.steps.len().saturating_sub(40);
        j.steps.drain(..over);
    });
    if had {
        save_job(&app.state::<Storage>(), agent_id);
    }
    emit_job(app, agent_id);
}

fn job_json(j: &Job, agent_id: &str) -> Value {
    let steps: Vec<Value> = j.steps.iter().map(|(at, what, mark)| {
        let mut s = json!({ "at": at, "what": what });
        if let Some(m) = mark {
            s["mark"] = json!(m);
        }
        s
    }).collect();
    json!({
        "id": j.id, "goal": j.goal, "site": j.site, "state": j.state, "step": j.steps.len(), "steps": steps,
        "started_at": j.started_at, "outcome": Value::Null, "awaiting": j.awaiting, "agent_id": agent_id,
    })
}

/// The agent's browser job for its panel: the one running or just ended,
/// else its last one from disk, so the Activity survives a restart.
pub(crate) fn job(storage: &Storage, agent_id: &str) -> Option<Value> {
    if let Some(j) = jobs().lock().unwrap_or_else(|e| e.into_inner()).get(agent_id) {
        return Some(job_json(j, agent_id));
    }
    let mut last = kept_jobs(storage, agent_id).pop()?;
    last.as_object_mut()?.remove("trace");
    // The app closed while it ran: it did not finish.
    if last.get("state").and_then(|s| s.as_str()).is_some_and(|s| s != "done" && s != "stopped") {
        last["state"] = json!("stopped");
        last["awaiting"] = Value::Null;
    }
    Some(last)
}

/// The agent's latest browser job with its trace: the one in hand, else
/// its last one from disk. For the run's line in its job log
/// (local_job_log.rs).
pub(crate) fn last_job_record(storage: &Storage, agent_id: &str) -> Option<Value> {
    if let Some(v) = jobs().lock().unwrap_or_else(|e| e.into_inner()).get(agent_id).map(|j| {
        let mut v = job_json(j, agent_id);
        v["trace"] = json!(j.trace);
        v
    }) {
        return Some(v);
    }
    kept_jobs(storage, agent_id).pop()
}

fn emit_job(app: &AppHandle, agent_id: &str) {
    let task = jobs().lock().unwrap_or_else(|e| e.into_inner()).get(agent_id).map(|j| job_json(j, agent_id));
    let _ = app.emit("agent-changed", json!({ "id": agent_id, "task": task }));
}

// ---- the person takes the browser --------------------------------------------------------

struct Hold {
    /// Set when they hand it back, with what they said.
    back: Option<String>,
}

fn holds() -> &'static Mutex<HashMap<String, Hold>> {
    static H: OnceLock<Mutex<HashMap<String, Hold>>> = OnceLock::new();
    H.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Take control: the agent's next browser step waits until they hand it
/// back. The tab's id, for the live view, when it has one.
pub(crate) fn take_control(app: &AppHandle, agent_id: &str) -> Option<String> {
    let target = crate::agent_browser::tab_target(agent_id)?;
    holds().lock().unwrap_or_else(|e| e.into_inner()).insert(agent_id.to_string(), Hold { back: None });
    if with_job(agent_id, |j| {
        j.state = "waiting_control";
        j.awaiting = Some("control");
    }) {
        emit_job(app, agent_id);
    }
    Some(target)
}

pub(crate) fn hand_back(app: &AppHandle, agent_id: &str, said: Option<String>) {
    let said = said.unwrap_or_default();
    if let Some(h) = holds().lock().unwrap_or_else(|e| e.into_inner()).get_mut(agent_id) {
        h.back = Some(said.clone());
    }
    // A run that asked them to do something in the browser waits on its
    // question; handing back is their answer. It sat there after they signed
    // in (owner, 2026-12-10: "I have signed up now but it is stuck").
    let words = if said.trim().is_empty() { HANDED_BACK.to_string() } else { format!("{HANDED_BACK} They said: {}", said.trim()) };
    answer(agent_id, &words);
    if with_job(agent_id, |j| {
        j.state = "running";
        j.awaiting = None;
    }) {
        emit_job(app, agent_id);
    }
}

/// Waits while the person has the browser. What they said when they
/// handed it back, when they did; Err when the run ended meanwhile.
fn wait_while_held(key: &str, agent_id: &str) -> Result<Option<String>, String> {
    let started = Instant::now();
    loop {
        let back = match holds().lock().unwrap_or_else(|e| e.into_inner()).get(agent_id) {
            None => return Ok(None),
            Some(h) => h.back.clone(),
        };
        if let Some(said) = back {
            holds().lock().unwrap_or_else(|e| e.into_inner()).remove(agent_id);
            return Ok(Some(said));
        }
        if !live(key) || started.elapsed() > HOLD_WAIT {
            return Err("The person still has the browser. Stop here and say in one line what you were doing.".into());
        }
        std::thread::sleep(Duration::from_millis(500));
    }
}

// ---- questions to the person -------------------------------------------------------------

fn waiting() -> &'static Mutex<HashMap<String, mpsc::Sender<String>>> {
    static W: OnceLock<Mutex<HashMap<String, mpsc::Sender<String>>>> = OnceLock::new();
    W.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Whether a run of this agent waits for the person's answer now: a
/// question, or a secure form.
pub(crate) fn is_waiting(agent_id: &str) -> bool {
    waiting().lock().unwrap_or_else(|e| e.into_inner()).contains_key(agent_id) || forms().lock().unwrap_or_else(|e| e.into_inner()).contains_key(agent_id)
}

/// The person's message, to the run that asked. True when one took it. A
/// secure form waiting instead hears that they wrote this and did not fill it.
pub(crate) fn answer(agent_id: &str, text: &str) -> bool {
    if let Some(tx) = waiting().lock().unwrap_or_else(|e| e.into_inner()).remove(agent_id) {
        return tx.send(text.trim().to_string()).is_ok();
    }
    match forms().lock().unwrap_or_else(|e| e.into_inner()).remove(agent_id) {
        Some(f) => f.tx.send(FormReply::Said(text.trim().to_string())).is_ok(),
        None => false,
    }
}

// ---- private details: a secure form in the chat ------------------------------------------

/// What the person did with a secure form: typed the detail, or wrote in
/// the chat instead.
enum FormReply {
    Value(String),
    Said(String),
}

struct OpenForm {
    form_id: String,
    tx: mpsc::Sender<FormReply>,
}

/// The secure form each agent's run waits on.
fn forms() -> &'static Mutex<HashMap<String, OpenForm>> {
    static F: OnceLock<Mutex<HashMap<String, OpenForm>>> = OnceLock::new();
    F.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Runs (by key) whose page holds card details now: no click goes
/// through until the person's yes to the step that pays.
fn card_in() -> &'static Mutex<std::collections::HashSet<String>> {
    static C: OnceLock<Mutex<std::collections::HashSet<String>>> = OnceLock::new();
    C.get_or_init(|| Mutex::new(std::collections::HashSet::new()))
}

const FORM_KINDS: &[&str] = &["phone", "code", "password", "email", "text"];
const FORM_CLOSED: &str = "This form is closed. Ask the agent again in the chat.";
const CARD_IN: &str = "Card details are in this page. Before any click that could pay, ask the person with browser_ask_person: say the exact total and what it buys, with next naming the button. Click only after their yes.";

/// The secure form as the chat shows it (AgentCards.tsx `FormCard`), and
/// whether it is for card details. None without a title and a label.
fn form_turn(form_id: &str, args: &Value, site: &str) -> Option<(AgentTurn, bool)> {
    let title = one_line(args.get("title"), 120);
    let label = one_line(args.get("label"), 80);
    if title.is_empty() || label.is_empty() {
        return None;
    }
    let kind = text_arg(args, "field").trim().to_lowercase();
    let card = kind == "card";
    // A card number reads as plain text in the form; anything unknown too.
    let field = if FORM_KINDS.contains(&kind.as_str()) { kind } else { "text".to_string() };
    let site = if site.is_empty() { "the page".to_string() } else { site.to_string() };
    let turn = AgentTurn {
        id: uuid::Uuid::new_v4().to_string(),
        role: "agent".into(),
        text: title.clone(),
        chips: None,
        card: Some(json!({ "kind": "secure_form", "form_id": form_id, "title": title, "label": label, "field": field, "site": site, "state": "open" })),
        image: None,
        step: None,
        mark: None,
        ack: None,
        at: chrono::Utc::now().to_rfc3339(),
    };
    Some((turn, card))
}

/// The person typed the detail in the secure form (agents.rs
/// `agent_form_submit`): to the run waiting on that form. The value is
/// never kept or written down.
pub(crate) fn form_submit(agent_id: &str, form_id: &str, value: String) -> Result<(), String> {
    let mut all = forms().lock().unwrap_or_else(|e| e.into_inner());
    if all.get(agent_id).is_none_or(|f| f.form_id != form_id) {
        return Err(FORM_CLOSED.into());
    }
    let f = all.remove(agent_id).ok_or(FORM_CLOSED)?;
    f.tx.send(FormReply::Value(value)).map_err(|_| FORM_CLOSED.to_string())
}

/// Shows a secure form in the agent's chat and waits; what the person
/// types goes into the page's box without the agent or the AI seeing it.
/// Blocking, on the relay's thread, as a question is.
fn secure_form(app: &AppHandle, key: &str, agent_id: &str, args: &Value) -> Value {
    let Some(id) = num(args, "id").map(|n| n as i64) else {
        return refused("Give the box's number (id) from the latest look.");
    };
    let site = jobs().lock().unwrap_or_else(|e| e.into_inner()).get(agent_id).map(|j| j.site.clone()).unwrap_or_default();
    let form_id = uuid::Uuid::new_v4().simple().to_string();
    let Some((turn, card)) = form_turn(&form_id, args, &site) else {
        return refused("Give the form a short title and the box's label.");
    };
    let label = one_line(args.get("label"), 80);
    let (tx, rx) = mpsc::channel::<FormReply>();
    forms().lock().unwrap_or_else(|e| e.into_inner()).insert(agent_id.to_string(), OpenForm { form_id, tx });
    let storage = app.state::<Storage>();
    crate::agents::merge_turns(&storage, agent_id, vec![turn.clone()]);
    let name = crate::local_agents::list(&storage).into_iter().find(|a| a.id == agent_id).map(|a| a.name).unwrap_or_else(|| crate::local_agents::CHIEF_NAME.to_string());
    crate::agents::notice_local(app, agent_id, &name, &turn);
    let _ = app.emit("agent-turns-changed", agent_id);
    with_job(agent_id, |j| {
        j.state = "waiting_choice";
        j.awaiting = Some("choice");
    });
    trace(agent_id, &format!("Asked the person to type {label} in a secure form"));
    note_step(app, agent_id, &format!("Asked you to fill in {label}"), Some("now"));
    let started = Instant::now();
    let got = loop {
        match rx.recv_timeout(Duration::from_secs(1)) {
            Ok(r) => break Some(r),
            Err(mpsc::RecvTimeoutError::Timeout) if live(key) && started.elapsed() < ASK_WAIT => continue,
            _ => break None,
        }
    };
    forms().lock().unwrap_or_else(|e| e.into_inner()).remove(agent_id);
    with_job(agent_id, |j| {
        j.state = "running";
        j.awaiting = None;
    });
    match got {
        None => {
            trace(agent_id, "The secure form was not filled; the run stopped to wait.");
            ok_text("Not filled in yet. Stop now: end your work with one short line saying what you are waiting for. When they answer, you are started again with this chat, and the page stays open.")
        }
        Some(FormReply::Said(text)) => {
            trace(agent_id, &format!("The person did not fill the secure form and wrote: {text}"));
            ok_text(&format!("THE PERSON DID NOT FILL IT IN. They wrote: {text}"))
        }
        Some(FormReply::Value(value)) => {
            mark_acted(key);
            let filled = crate::rt::block_on(fill_private(agent_id.to_string(), id, value));
            match filled {
                Ok(looks_card) => {
                    if card || looks_card {
                        card_in().lock().unwrap_or_else(|e| e.into_inner()).insert(key.to_string());
                    }
                    trace(agent_id, &format!("The person filled {label} from the secure form"));
                    note_step(app, agent_id, &format!("You filled in {label}"), Some("ok"));
                    ok_text("The person filled it in themselves; you do not see it. Look at the page and go on.")
                }
                Err(e) => refused(&format!("{e} Ask them again with browser_secure_form.")),
            }
        }
    }
}

/// The detail into the box, by the box's number, and the box marked
/// secret so no later look or picture shows it. True when the box is for
/// card details.
async fn fill_private(agent_id: String, id: i64, value: String) -> Result<bool, String> {
    let ws = crate::agent_browser::ensure_chrome().await?;
    let (scope, _) = crate::agent_browser::tab_for(&ws, &agent_id).await.map_err(|e| format!("{e}."))?;
    let mut page = Page::attach(&ws, &scope).await?;
    let done = fill_in(&mut page, id, &value).await;
    page.close().await;
    done
}

async fn fill_in(page: &mut Page, id: i64, value: &str) -> Result<bool, String> {
    page.type_text(id, value).await?;
    let el = find_js(id);
    let card = page.eval(&format!("(() => {{ const el = {el}; if (!el) return false; try {{ el.setAttribute('data-jelly-secret', '1'); }} catch (e) {{}} const a = (el.getAttribute('autocomplete') || '').toLowerCase(); return a.startsWith('cc-') || /(card|cvv|cvc|expir|security code)/i.test([el.name, el.id, el.placeholder, el.getAttribute('aria-label')].filter(Boolean).join(' ')); }})()")).await?;
    Ok(card == Value::Bool(true))
}

/// A step that could pay: a click, or Enter, which submits a form.
fn could_pay(tool: &str, args: &Value) -> bool {
    match tool {
        "browser_click" | "browser_click_at" => true,
        "browser_keys" => matches!(text_arg(args, "key").trim().to_lowercase().as_str(), "enter" | "return"),
        "browser_type" => args.get("enter").and_then(|e| e.as_bool()) == Some(true),
        _ => false,
    }
}

/// Whether this step waits: card details are in this run's page and the
/// person has not said yes to the step that pays.
fn held_for_paying(key: &str, tool: &str, args: &Value) -> bool {
    could_pay(tool, args) && card_in().lock().unwrap_or_else(|e| e.into_inner()).contains(key)
}

// ---- pictures of the page at the steps that matter -----------------------------------------

/// Pictures kept per agent; the oldest go first.
const SHOTS_KEPT: usize = 60;

/// Runs (by key) whose next step does what the person said yes to: the
/// page after it is shown in the chat, with the button's words.
fn after_yes() -> &'static Mutex<HashMap<String, String>> {
    static A: OnceLock<Mutex<HashMap<String, String>>> = OnceLock::new();
    A.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Ids and keys are letters, digits and dashes only, so a path is never
/// built from anything else.
fn plain_id(s: &str) -> bool {
    !s.is_empty() && s.len() <= 64 && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
}

fn shots_dir(agent_id: &str) -> Option<std::path::PathBuf> {
    plain_id(agent_id).then(|| crate::app_paths::db_dir().join("agent-shots").join(agent_id))
}

fn shot_name(task: &str, step: u32) -> String {
    format!("{task}-{step}.jpg")
}

/// A picture of the agent's tab as it is now, kept on this computer, with
/// card and password boxes and the boxes filled from a secure form drawn
/// as dots. Its step number, or None when the agent has no tab open.
async fn take_shot(agent_id: &str, key: &str) -> Option<u32> {
    let dir = shots_dir(agent_id).filter(|_| plain_id(key))?;
    crate::agent_browser::tab_target(agent_id)?;
    let ws = crate::agent_browser::ensure_chrome().await.ok()?;
    let (scope, _) = crate::agent_browser::tab_for(&ws, agent_id).await.ok()?;
    let mut page = Page::attach(&ws, &scope).await.ok()?;
    let data = page.screenshot().await;
    page.close().await;
    use base64::Engine as _;
    let bytes = base64::engine::general_purpose::STANDARD.decode(data.ok()?.as_bytes()).ok()?;
    keep_shot(&dir, key, &bytes)
}

/// The picture into the agent's folder under the next free step number;
/// the oldest beyond `SHOTS_KEPT` are removed.
fn keep_shot(dir: &std::path::Path, key: &str, bytes: &[u8]) -> Option<u32> {
    std::fs::create_dir_all(dir).ok()?;
    let mut step = 1;
    while dir.join(shot_name(key, step)).exists() {
        step += 1;
    }
    std::fs::write(dir.join(shot_name(key, step)), bytes).ok()?;
    let mut all: Vec<(std::time::SystemTime, std::path::PathBuf)> = std::fs::read_dir(dir).ok()?.flatten().filter_map(|e| Some((e.metadata().ok()?.modified().ok()?, e.path()))).collect();
    if all.len() > SHOTS_KEPT {
        all.sort();
        for (_, p) in &all[..all.len() - SHOTS_KEPT] {
            let _ = std::fs::remove_file(p);
        }
    }
    Some(step)
}

/// A kept picture as a data address for the chat (agents.rs `agent_shot`).
pub(crate) fn shot(agent_id: &str, task: &str, step: u32) -> Option<String> {
    shot_in(&shots_dir(agent_id)?, task, step)
}

fn shot_in(dir: &std::path::Path, task: &str, step: u32) -> Option<String> {
    if !plain_id(task) {
        return None;
    }
    use base64::Engine as _;
    let bytes = std::fs::read(dir.join(shot_name(task, step))).ok()?;
    Some(format!("data:image/jpeg;base64,{}", base64::engine::general_purpose::STANDARD.encode(bytes)))
}

/// After the step the person said yes to: the page as it is now, in the
/// chat as a step with its picture.
fn show_after_yes(app: &AppHandle, key: &str, agent_id: &str) {
    let Some(label) = after_yes().lock().unwrap_or_else(|e| e.into_inner()).remove(key) else { return };
    let Some(step) = crate::rt::block_on(take_shot(agent_id, key)) else { return };
    let turn = AgentTurn {
        id: uuid::Uuid::new_v4().to_string(),
        role: "agent".into(),
        text: format!("The page after your yes to {label}"),
        chips: None,
        card: None,
        image: Some(json!({ "task_id": key, "step": step })),
        step: Some(true),
        mark: None,
        ack: None,
        at: chrono::Utc::now().to_rfc3339(),
    };
    crate::agents::merge_turns(&app.state::<Storage>(), agent_id, vec![turn]);
    let _ = app.emit("agent-turns-changed", agent_id);
}

/// A table saved as a .csv file in Downloads › Smart Jelly, said in the
/// agent's chat. No browser needed.
fn save_spreadsheet(app: &AppHandle, agent_id: &str, args: &Value) -> Value {
    let title = one_line(args.get("title"), 80);
    let cells = |v: Option<&Value>| -> Vec<String> { v.and_then(|r| r.as_array()).map(|a| a.iter().map(cell_text).collect()).unwrap_or_default() };
    let columns = cells(args.get("columns"));
    let rows: Vec<Vec<String>> = args.get("rows").and_then(|r| r.as_array()).map(|a| a.iter().take(SHEET_ROWS_MAX).map(|r| cells(Some(r))).collect()).unwrap_or_default();
    if columns.is_empty() || rows.is_empty() {
        return refused("Give the column names and at least one row.");
    }
    let name = format!("{}.csv", if title.is_empty() { "Spreadsheet" } else { title.as_str() });
    let path = match crate::agents::save_to_downloads(&name, to_csv(&columns, &rows).as_bytes()) {
        Ok(p) => p,
        Err(e) => return refused(&format!("The spreadsheet could not be saved: {e}.")),
    };
    let file = path.file_name().map(|f| f.to_string_lossy().into_owned()).unwrap_or(name);
    // Also in the agent's Library, newest first (local_library.rs).
    crate::local_library::record(&app.state::<Storage>(), agent_id, &path, crate::local_library::SHEET, &title, None);
    crate::local_library::changed(app, agent_id);
    let n = rows.len();
    let plural = if n == 1 { "" } else { "s" };
    println!("[agent-browser] saved a spreadsheet: {n} row{plural}");
    trace(agent_id, &format!("saved spreadsheet {file} ({n} row{plural})"));
    let turn = AgentTurn {
        id: uuid::Uuid::new_v4().to_string(),
        role: "agent".into(),
        text: format!("Saved {file} ({n} row{plural}) in Downloads, in the Smart Jelly folder."),
        chips: None,
        card: None,
        image: None,
        step: Some(true),
        mark: None,
        ack: None,
        at: chrono::Utc::now().to_rfc3339(),
    };
    crate::agents::merge_turns(&app.state::<Storage>(), agent_id, vec![turn]);
    let _ = app.emit("agent-turns-changed", agent_id);
    json!({ "ok": true, "text": format!("Saved {file} with {n} row{plural} at {}. Tell the person it is in their Downloads, in the Smart Jelly folder, and opens in Excel, Numbers or Google Sheets.", path.display()) })
}

/// One cell's words: text as written, numbers and yes/no as they read.
fn cell_text(v: &Value) -> String {
    let s = match v {
        Value::Null => String::new(),
        Value::String(t) => t.clone(),
        other => other.to_string(),
    };
    s.chars().take(SHEET_CELL_MAX).collect()
}

/// The rows as CSV that Excel reads right: UTF-8 marked, so names in any
/// script show; every cell quoted when it must be; and a cell that would
/// run as a formula (=, +, or @ and - with a call in it) kept as text,
/// since the words come from websites.
fn to_csv(columns: &[String], rows: &[Vec<String>]) -> String {
    fn field(s: &str) -> String {
        // = and + always start a formula; @ and - only run one with a call
        // in it, so a handle (@name) or a dash before words stays as written
        // (owner, 2026-12-11: every X handle came out as '@name).
        let call = s.contains(['(', '!', '|']);
        let risky = s.starts_with(['=', '+', '\t', '\r']) || (s.starts_with(['@', '-']) && call && s.parse::<f64>().is_err());
        let s = if risky { format!("'{s}") } else { s.to_string() };
        if s.contains([',', '"', '\n', '\r']) || s.starts_with(' ') || s.ends_with(' ') {
            format!("\"{}\"", s.replace('"', "\"\""))
        } else {
            s
        }
    }
    let line = |r: &[String]| r.iter().map(|c| field(c)).collect::<Vec<_>>().join(",");
    let mut out = String::from("\u{feff}");
    out.push_str(&line(columns));
    for r in rows {
        out.push_str("\r\n");
        out.push_str(&line(r));
    }
    out.push_str("\r\n");
    out
}

fn one_line(v: Option<&Value>, max: usize) -> String {
    let s = v.and_then(|x| x.as_str()).unwrap_or("");
    let one = crate::openai::plain_dashes(s).split_whitespace().collect::<Vec<_>>().join(" ");
    one.chars().take(max).collect::<String>().trim().to_string()
}

/// The question as the agent's chat shows it: a question card whose first
/// button is the last step, when it named one (final_step.rs).
fn question_turn(args: &Value) -> Option<(AgentTurn, Option<crate::final_step::FinalStep>)> {
    let question = one_line(args.get("question"), 600);
    if question.is_empty() {
        return None;
    }
    let next = args.get("next").filter(|n| n.is_object()).and_then(|n| crate::final_step::of_card(&json!({ "kind": "question", "next": n })));
    let mut chips: Vec<Chip> = Vec::new();
    if let Some(n) = &next {
        chips.push(Chip { label: n.label.clone(), value: crate::final_step::yes_value(&n.label) });
    }
    for c in args.get("choices").and_then(|c| c.as_array()).into_iter().flatten().take(4) {
        let c = one_line(Some(c), 60);
        if !c.is_empty() && !chips.iter().any(|x| x.label == c) {
            chips.push(Chip { label: c.clone(), value: c });
        }
    }
    let mut card = json!({ "kind": "question", "title": question });
    // A watched question (WAITING ON THEM): the card says the agent
    // carries on by itself; a last step is never watched, their yes is.
    let watch = watch_of(args, next.is_some());
    if let Some(w) = &watch {
        card["watch"] = json!(w);
        card["sub"] = json!(format!("Watching the page. I carry on by myself once it shows: {w}"));
    }
    if let Some(n) = &next {
        card["sub"] = json!(format!("Next: {}", n.step));
        card["next"] = json!({ "label": n.label, "step": n.step, "check": one_line(args.pointer("/next/check"), 220), "doing": n.doing });
    }
    let turn = AgentTurn {
        id: uuid::Uuid::new_v4().to_string(),
        role: "agent".into(),
        text: question,
        chips: (!chips.is_empty()).then_some(chips),
        card: Some(card),
        image: None,
        step: None,
        mark: None,
        ack: None,
        at: chrono::Utc::now().to_rfc3339(),
    };
    Some((turn, next))
}

/// What a question watches the page for, from `watch`: one line, never
/// with a last step (their yes is what that waits for).
fn watch_of(args: &Value, has_next: bool) -> Option<String> {
    let w = one_line(args.get("watch"), 200);
    let w = w.trim_end_matches('.').trim().to_string();
    (!w.is_empty() && !has_next).then_some(w)
}

/// The page's title and text, read for a watched question.
async fn page_words(agent_id: &str, key: &str) -> Option<(String, String)> {
    if !plain_id(key) {
        return None;
    }
    crate::agent_browser::tab_target(agent_id)?;
    let ws = crate::agent_browser::ensure_chrome().await.ok()?;
    let (scope, _) = crate::agent_browser::tab_for(&ws, agent_id).await.ok()?;
    let mut page = Page::attach(&ws, &scope).await.ok()?;
    let snap = page.snapshot().await;
    page.close().await;
    let s = snap.ok()?;
    Some((s.title, s.text))
}

/// Whether the page now shows what a waiting question watches for. The
/// page is read; when its words changed since the last look, the model
/// says whether they show it, and its line comes back. Blocking.
fn page_shows(agent_id: &str, key: &str, watch: &str, seen: &mut Option<String>) -> Option<String> {
    let (title, text) = crate::rt::block_on(page_words(agent_id, key))?;
    let now = format!("{title}\n{text}");
    if seen.as_deref() == Some(now.as_str()) {
        return None;
    }
    *seen = Some(now);
    let words: String = text.chars().take(6_000).collect();
    let prompt = format!("WAITING FOR THE PAGE TO SHOW: {watch}\n\nPAGE TITLE: {title}\n\nPAGE TEXT:\n{words}");
    let raw = match crate::own_engine::complete(WATCH_SYSTEM, &prompt, "judge", true) {
        Ok(raw) => raw,
        Err(e) => {
            trace(agent_id, &format!("the page could not be judged: {e:?}"));
            return None;
        }
    };
    watch_verdict(&raw)
}

/// The judge's answer: the page's line when it shows the thing.
/// What the agent is told when a watched question ran out with the page
/// unchanged: the page is no longer watched once the run stops, so the
/// person is asked what happened rather than promised more watching.
fn watch_ran_out(watch: &str) -> String {
    format!("Fifteen minutes passed and the page has not changed: nothing on it shows {watch}. Nobody is watching it now. Stop now: end your work with one short line that says the page has not changed and asks what happened. When they answer, you are started again with this chat, and the page stays open.")
}

fn watch_verdict(raw: &str) -> Option<String> {
    let v: Value = serde_json::from_str(&crate::own_engine::first_json(raw)?).ok()?;
    if v.get("shown").and_then(|s| s.as_bool()) != Some(true) {
        return None;
    }
    let line = one_line(v.get("line"), 160);
    Some(if line.is_empty() { "it is done".to_string() } else { line })
}

/// The question's card folds to what the page showed, in the chat.
fn page_answered(app: &AppHandle, agent_id: &str, turn: &AgentTurn, line: &str) {
    let mut t = turn.clone();
    if let Some(card) = t.card.as_mut() {
        card["answered"] = json!(line);
        card["answered_by"] = json!("page");
    }
    crate::agents::merge_turns(&app.state::<Storage>(), agent_id, vec![t]);
    let _ = app.emit("agent-turns-changed", agent_id);
}

/// Asks in the agent's chat and waits for the answer, the way a job waits
/// on the server. Blocking, on the relay's thread.
fn ask(app: &AppHandle, key: &str, agent_id: &str, args: &Value) -> Value {
    let Some((mut turn, next)) = question_turn(args) else {
        return refused("Say the question in question.");
    };
    // Before the last step (a checkout, a submit), the chat shows the page
    // as it is, as the main app's does.
    if next.is_some() {
        turn.image = crate::rt::block_on(take_shot(agent_id, key)).map(|step| json!({ "task_id": key, "step": step }));
    }
    let (tx, rx) = mpsc::channel::<String>();
    waiting().lock().unwrap_or_else(|e| e.into_inner()).insert(agent_id.to_string(), tx);
    let storage = app.state::<Storage>();
    crate::agents::merge_turns(&storage, agent_id, vec![turn.clone()]);
    let name = crate::local_agents::list(&storage).into_iter().find(|a| a.id == agent_id).map(|a| a.name).unwrap_or_else(|| crate::local_agents::CHIEF_NAME.to_string());
    crate::agents::notice_local(app, agent_id, &name, &turn);
    let _ = app.emit("agent-turns-changed", agent_id);
    with_job(agent_id, |j| {
        j.state = "waiting_choice";
        j.awaiting = Some("choice");
    });
    trace(agent_id, &format!("Asked the person: {}", turn.text));
    note_step(app, agent_id, &format!("Asked you: {}", turn.text), Some("now"));
    let started = Instant::now();
    let watch = watch_of(args, next.is_some());
    let mut looked = Instant::now();
    let mut seen: Option<String> = None;
    let mut by_page: Option<String> = None;
    let got = loop {
        match rx.recv_timeout(Duration::from_secs(1)) {
            Ok(text) => break Some(text),
            Err(mpsc::RecvTimeoutError::Timeout) if live(key) && started.elapsed() < ASK_WAIT => {
                // The page answers a watched question by itself (owner,
                // 2026-12-18: the order was confirmed on screen while the
                // agent still asked "tell me once you've paid").
                if let Some(w) = &watch {
                    if looked.elapsed() >= WATCH_EVERY {
                        looked = Instant::now();
                        if let Some(line) = page_shows(agent_id, key, w, &mut seen) {
                            by_page = Some(line);
                            break None;
                        }
                    }
                }
                continue;
            }
            _ => break None,
        }
    };
    waiting().lock().unwrap_or_else(|e| e.into_inner()).remove(agent_id);
    if let Some(line) = by_page {
        with_job(agent_id, |j| {
            j.state = "running";
            j.awaiting = None;
        });
        trace(agent_id, &format!("The page answered: {line}"));
        note_step(app, agent_id, &format!("The page shows: {line}"), Some("ok"));
        page_answered(app, agent_id, &turn, &line);
        return ok_text(&format!("The page now shows what you were waiting for: {line}. The person did not need to answer. Look at the page and carry on."));
    }
    let Some(text) = got else {
        // A watched page that never changed (live 2026-12-19: the agent
        // promised to keep telling while no run was left to watch).
        if let Some(w) = watch.filter(|_| live(key)) {
            trace(agent_id, "The page did not change; the run stopped to ask.");
            return ok_text(&watch_ran_out(&w));
        }
        trace(agent_id, "No answer came; the run stopped to wait.");
        return ok_text("No answer yet. Stop now: end your work with one short line saying what you are waiting for. When they answer, you are started again with this chat, and the page stays open.");
    };
    with_job(agent_id, |j| {
        j.state = "running";
        j.awaiting = None;
    });
    trace(agent_id, &format!("The person answered: {text}"));
    note_step(app, agent_id, &format!("You answered: {text}"), Some("ok"));
    if let Some(n) = next.filter(|n| text == crate::final_step::yes_value(&n.label)) {
        // In a video edit, this yes is the one Edits' export waits for.
        crate::local_edits::said_yes(key);
        // Their yes to the step: a click that pays may go through now, and
        // the page after it is shown in the chat.
        card_in().lock().unwrap_or_else(|e| e.into_inner()).remove(key);
        after_yes().lock().unwrap_or_else(|e| e.into_inner()).insert(key.to_string(), n.label.clone());
        let check = one_line(args.pointer("/next/check"), 220);
        let check = if check.is_empty() { String::new() } else { format!(" Then look at the page and check that {check}; say it worked only when the page shows that.") };
        return ok_text(&format!("THE PERSON SAID YES to exactly this step: {}. Do it now.{check}", n.step));
    }
    ok_text(&format!("THE PERSON ANSWERED: {text}"))
}

// ---- what agents learned about sites -----------------------------------------------------

fn site_notes(storage: &Storage) -> HashMap<String, Vec<String>> {
    serde_json::from_str(&storage.get_string_setting(SITE_NOTES_KEY, "{}")).unwrap_or_default()
}

fn learn(storage: &Storage, agent_id: &str, args: &Value) -> Value {
    let text = one_line(args.get("text"), 300);
    let site = site_key(&one_line(args.get("site"), 200));
    if text.is_empty() || site.is_empty() {
        return refused("Give the site and the one line to keep.");
    }
    let mut all = site_notes(storage);
    let lines = all.entry(site.clone()).or_default();
    if !lines.iter().any(|l| l == &text) {
        lines.push(text.clone());
    }
    let over = lines.len().saturating_sub(SITE_NOTES_MAX);
    lines.drain(..over);
    storage.set_string_setting(SITE_NOTES_KEY, &serde_json::to_string(&all).unwrap_or_else(|_| "{}".into()));
    // Also what the agents learned, which Jelly's library writes down, as
    // the main app's agents' shared knowledge is (agents.rs).
    let name = crate::local_agents::kept(storage).into_iter().find(|a| a.id == agent_id).map(|a| a.name).unwrap_or_else(|| "An agent".to_string());
    crate::agents::add_learned_by_agent(storage, &name, &site, &text);
    ok_text(&format!("Kept. Every agent sees it the next time it opens {site}."))
}

/// Every line agents learned about sites, as (site, line), for what an
/// older version kept before it was also written to the library.
pub(crate) fn site_notes_all(storage: &Storage) -> Vec<(String, String)> {
    site_notes(storage).into_iter().flat_map(|(site, lines)| lines.into_iter().map(move |l| (site.clone(), l))).collect()
}

/// Sign out in "Logins it keeps": the site's cookies and its stored data
/// leave the agents' browser on this computer and the sign-in window's
/// profile, so the next job there asks the person to sign in again.
pub(crate) async fn sign_out_site(site: &str) -> Result<usize, String> {
    let host = site_key(site);
    if host.is_empty() || !host.chars().all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-') {
        return Err("That is not a site.".into());
    }
    let mut hosts = vec![host.clone()];
    if host == "x.com" {
        hosts.push("twitter.com".into());
    }
    let origins: Vec<String> = hosts.iter().flat_map(|h| [format!("{HTTPS}{h}"), format!("{HTTPS}www.{h}")]).collect();
    crate::agent_browser::clear_site_here(&hosts, &origins).await
}

/// A site as notes are kept under it: the host without "www.".
fn site_key(s: &str) -> String {
    let host = host_of(s).unwrap_or_else(|| s.trim().to_lowercase());
    host.trim_start_matches("www.").to_string()
}

fn notes_for(storage: &Storage, host: &str) -> String {
    let key = site_key(host);
    match site_notes(storage).get(&key) {
        Some(lines) if !lines.is_empty() => format!("\n\nWHAT AGENTS LEARNED ABOUT {key} BEFORE:\n{}", lines.iter().map(|l| format!("- {l}")).collect::<Vec<_>>().join("\n")),
        _ => String::new(),
    }
}

// ---- where it may go ---------------------------------------------------------------------

/// A web address as typed: a bare host means https.
fn normalize(raw: &str) -> Result<String, String> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Err("Give the address to open.".into());
    }
    if raw == "about:blank" {
        return Ok(raw.into());
    }
    // Another kind of address (javascript:, mailto:, data:) is not a host
    // to put https in front of; a host with a port (example.com:8080) is.
    if let Some((head, rest)) = raw.split_once(':') {
        let port = rest.split(['/', '?', '#']).next().unwrap_or("");
        let scheme_like = !head.is_empty() && !head.contains('.') && head.chars().all(|c| c.is_ascii_alphanumeric() || "+-".contains(c));
        if scheme_like && !rest.starts_with("//") && !(port.chars().all(|c| c.is_ascii_digit()) && !port.is_empty()) {
            return Err("Only web pages (http and https) open here.".into());
        }
    }
    let url = if raw.contains("://") { raw.to_string() } else { format!("{HTTPS}{raw}") };
    let scheme = url.split("://").next().unwrap_or("").to_lowercase();
    if scheme != "http" && scheme != "https" {
        return Err("Only web pages (http and https) open here.".into());
    }
    Ok(url)
}

/// The host of an address, lower case, without port or sign-in part.
fn host_of(url: &str) -> Option<String> {
    let rest = url.split_once("://").map(|(_, r)| r).unwrap_or(url);
    let auth = rest.split(['/', '?', '#']).next()?;
    let auth = auth.rsplit('@').next()?;
    let host = if let Some(v6) = auth.strip_prefix('[') { v6.split(']').next()?.to_string() } else { auth.split(':').next()?.to_string() };
    let host = host.trim().trim_end_matches('.').to_lowercase();
    (!host.is_empty()).then_some(host)
}

/// An address on this computer or its network, or one never routed.
fn private_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v) => v.is_private() || v.is_loopback() || v.is_link_local() || v.is_unspecified() || v.is_broadcast() || v.is_multicast() || v.octets()[0] == 0 || (v.octets()[0] == 100 && (64..128).contains(&v.octets()[1])),
        IpAddr::V6(v) => {
            if let Some(v4) = v.to_ipv4_mapped() {
                return private_ip(IpAddr::V4(v4));
            }
            let first = v.segments()[0];
            v.is_loopback() || v.is_unspecified() || v.is_multicast() || (first & 0xfe00) == 0xfc00 || (first & 0xffc0) == 0xfe80
        }
    }
}

fn local_name(host: &str) -> bool {
    host == "localhost" || [".localhost", ".local", ".internal", ".lan", ".home.arpa"].iter().any(|s| host.ends_with(s))
}

const NOT_HERE: &str = "That address is on this computer or its network. The agents' browser only opens pages on the internet.";

/// Whether the browser may open this address: never this computer or
/// its network, by name or by what the name resolves to.
async fn allowed(url: &str) -> Result<(), String> {
    if url == "about:blank" {
        return Ok(());
    }
    let host = host_of(url).ok_or("That is not a web address.")?;
    if let Ok(ip) = host.parse::<IpAddr>() {
        return if private_ip(ip) { Err(NOT_HERE.into()) } else { Ok(()) };
    }
    if local_name(&host) {
        return Err(NOT_HERE.into());
    }
    let resolved = tokio::task::spawn_blocking(move || std::net::ToSocketAddrs::to_socket_addrs(&(host.as_str(), 443)).map(|a| a.map(|s| s.ip()).collect::<Vec<_>>()))
        .await
        .map_err(|e| e.to_string())?;
    match resolved {
        Ok(ips) if ips.iter().any(|ip| private_ip(*ip)) => Err(NOT_HERE.into()),
        // A name that does not resolve fails to load by itself.
        _ => Ok(()),
    }
}

// ---- the page, as the server reads it (line_browser.ts) ----------------------------------

/// The name of a button that is only a picture: the picture's own words,
/// else what the page calls the button, else where it leads.
const ICON_NAME_JS: &str = r##"(el) => {
  const t = (v) => String(v || '').replace(/\s+/g, ' ').trim();
  for (const n of el.querySelectorAll('[aria-label],[title],img[alt],svg title')) {
    const v = t(String(n.tagName).toLowerCase() === 'title' ? n.textContent : n.getAttribute('aria-label') || n.getAttribute('title') || n.getAttribute('alt'));
    if (v) return v.slice(0, 80);
  }
  const own = [el.getAttribute('data-testid'), el.getAttribute('data-test'), el.getAttribute('name'), el.id, el.getAttribute('value')].map(t).find(Boolean);
  if (own) return ('picture button "' + own + '"').slice(0, 80);
  try {
    const a = el.closest('a[href]');
    const f = el.closest('form[action]');
    const u = a ? a.getAttribute('href') : f ? f.getAttribute('action') : '';
    if (u) {
      const p = new URL(u, location.href);
      return ('picture button to ' + (p.hostname === location.hostname ? '' : p.hostname) + p.pathname).slice(0, 80);
    }
  } catch {}
  return '';
}"##;

/// Runs inside the page: numbers every visible element a person could use
/// and returns the page as text. Values of secret inputs are never read.
const SNAPSHOT_JS: &str = r##"(() => {
  const iconName = __ICON_NAME__;
  const SECRET = /(card|cc-|cvv|cvc|expir|exp-|security code|pan\b|password)/i;
  const isSecret = (el) => {
    if (el.tagName === 'INPUT' && (el.type === 'password' || el.type === 'tel' && SECRET.test(el.name + ' ' + el.id + ' ' + el.placeholder + ' ' + (el.getAttribute('aria-label') || '') + ' ' + (el.autocomplete || '')))) return true;
    const a = (el.getAttribute('autocomplete') || '').toLowerCase();
    if (a.startsWith('cc-')) return true;
    return SECRET.test([el.name, el.id, el.placeholder, el.getAttribute('aria-label'), el.getAttribute('data-testid')].filter(Boolean).join(' '));
  };
  const SEL = 'a[href],button,input,select,textarea,iframe,[contenteditable=""],[contenteditable="true"],[contenteditable="plaintext-only"],[role=textbox],[role=searchbox],[role=combobox],[role=checkbox],[role=radio],[role=switch],[role=button],[role=link],[role=tab],[role=option],[role=menuitem],[onclick],[tabindex]:not([tabindex="-1"])';
  const clean = (x) => String(x || '').replace(/\s+/g, ' ').trim();
  const isEditable = (el) => el.isContentEditable && !['INPUT', 'TEXTAREA'].includes(el.tagName);
  const isField = (el) => isEditable(el) || ['INPUT', 'TEXTAREA', 'SELECT'].includes(el.tagName) || ['textbox', 'searchbox', 'combobox'].includes(el.getAttribute('role') || '');
  const found = [];
  const frameDocs = [];
  const walk = (root, ox, oy, hosts, depth) => {
    if (depth > 8) return;
    let all = [];
    try { all = root.querySelectorAll('*'); } catch { return; }
    for (const el of all) {
      let readable = null;
      if (el.tagName === 'IFRAME') {
        try { readable = el.contentDocument && el.contentDocument.documentElement ? el.contentDocument : null; } catch { readable = null; }
      }
      if (!readable && el.matches(SEL)) found.push({ el, ox, oy, hosts });
      if (el.shadowRoot) walk(el.shadowRoot, ox, oy, hosts.concat([el]), depth + 1);
      if (readable) {
        const r = el.getBoundingClientRect();
        frameDocs.push(readable);
        walk(readable, ox + r.left + el.clientLeft, oy + r.top + el.clientTop, hosts, depth + 1);
      }
    }
  };
  walk(document, 0, 0, [], 0);
  const visible = (el, oy) => {
    const r = el.getBoundingClientRect();
    if (r.width < 2 || r.height < 2) return false;
    const s = (el.ownerDocument.defaultView || window).getComputedStyle(el);
    if (s.visibility === 'hidden' || s.display === 'none' || s.opacity === '0') return false;
    return r.bottom + oy > 0 && r.top + oy < innerHeight * 3;
  };
  const fieldHosts = new Set();
  const seen = new Set();
  const cands = [];
  for (const f of found) {
    if (seen.has(f.el) || !visible(f.el, f.oy)) continue;
    seen.add(f.el);
    cands.push(f);
    if (isField(f.el)) for (const h of f.hosts) fieldHosts.add(h);
  }
  const kept = cands.filter((f) => !fieldHosts.has(f.el));
  const labelOf = (el) => {
    if (clean(el.getAttribute('aria-label'))) return clean(el.getAttribute('aria-label'));
    const by = el.getAttribute('aria-labelledby');
    const root = el.getRootNode();
    if (by && root && root.getElementById) {
      const t = clean(by.split(/\s+/).map((id) => { const n = root.getElementById(id); return n ? n.textContent : ''; }).join(' '));
      if (t) return t;
    }
    if (el.labels && el.labels.length) {
      const t = clean(Array.from(el.labels).map((l) => l.innerText || l.textContent).join(' '));
      if (t) return t;
    }
    let h = root && root.host;
    for (let i = 0; h && i < 4; i++) {
      for (const k of ['label', 'aria-label', 'placeholder', 'name']) { const v = clean(h.getAttribute && h.getAttribute(k)); if (v) return v; }
      const r = h.getRootNode();
      h = r && r.host;
    }
    return '';
  };
  const rank = (f) => {
    const el = f.el;
    const t = el.tagName;
    const btn = t === 'BUTTON' || el.getAttribute('role') === 'button';
    const onScreen = el.getBoundingClientRect().top + f.oy < innerHeight ? 0 : 1;
    return (isField(el) ? 0 : btn ? 1 : 2) * 2 + onScreen;
  };
  const chosen = kept.length <= __ELEMENTS_MAX__ ? kept : kept.map((f, i) => ({ f, i, r: rank(f) })).sort((a, b) => a.r - b.r || a.i - b.i).slice(0, __ELEMENTS_MAX__).sort((a, b) => a.i - b.i).map((x) => x.f);
  const reg = [];
  const out = [];
  let n = 0;
  for (const { el } of chosen) {
    n += 1;
    reg[n] = el;
    try { el.setAttribute('data-jelly-id', String(n)); } catch {}
    const secret = isSecret(el) || el.getAttribute('data-jelly-secret') === '1';
    const editable = isEditable(el);
    const role = el.getAttribute('role') || '';
    const tag = editable || (role === 'textbox' && !['INPUT', 'TEXTAREA'].includes(el.tagName)) ? 'textbox' : el.tagName.includes('-') && role ? role : el.tagName.toLowerCase() + (el.tagName === 'INPUT' ? '[' + (el.type || 'text') + ']' : '');
    const isInput = ['INPUT', 'TEXTAREA', 'SELECT'].includes(el.tagName);
    let text = clean(isInput ? labelOf(el) || (['submit', 'button', 'reset'].includes(el.type) ? el.value : '') || el.getAttribute('title') : el.innerText || el.getAttribute('aria-label') || labelOf(el) || el.getAttribute('title') || el.alt).slice(0, 80);
    if (!text && !isInput && !editable && el.tagName !== 'IFRAME') text = iconName(el);
    if (editable) text = clean(labelOf(el) || el.getAttribute('aria-placeholder') || el.getAttribute('data-placeholder') || el.getAttribute('placeholder') || 'editable box').slice(0, 80);
    if (el.tagName === 'IFRAME') {
      let host = '';
      try { host = new URL(el.src, location.href).hostname; } catch {}
      const r = el.getBoundingClientRect();
      if (r.width > 600 || r.height > 200 || r.width < 40 || r.height < 20) continue;
      text = clean(el.getAttribute('title') || el.getAttribute('aria-label') || el.name).slice(0, 80);
      if (!text && host) text = 'a button from ' + host;
      if (!text) continue;
      if (host) text += ' (frame from ' + host + ')';
    }
    const item = { id: n, tag, text, secret };
    if (el.tagName === 'A' && el.href) item.href = String(el.href).slice(0, 120);
    if (el.placeholder) item.placeholder = String(el.placeholder).slice(0, 60);
    if (editable) {
      const ph = el.getAttribute('aria-placeholder') || el.getAttribute('data-placeholder') || el.getAttribute('placeholder');
      if (ph) item.placeholder = String(ph).slice(0, 60);
      const typed = clean(el.innerText);
      if (typed && !secret) item.value = typed.slice(0, 60);
    }
    if (isInput && !secret && el.value) item.value = String(el.value).slice(0, 60);
    if (secret && el.value) item.value = '[card]';
    if (el.tagName === 'SELECT') {
      const picked = el.selectedIndex >= 0 && el.options[el.selectedIndex] ? clean(el.options[el.selectedIndex].text) : '';
      item.text = picked.slice(0, 80);
      item.options = Array.from(el.options).map((o) => clean(o.text).slice(0, 40)).filter(Boolean).slice(0, 25);
    }
    out.push(item);
    if (out.length >= __ELEMENTS_MAX__) break;
  }
  window.__jellyEls = reg;
  let text = (document.body ? document.body.innerText : '');
  if (text.length > __SNAPSHOT_CHARS__) {
    const parts = []; let n = 0, seen = 0;
    const walk = document.createTreeWalker(document.body, NodeFilter.SHOW_TEXT);
    let node;
    while ((node = walk.nextNode()) && n < __SNAPSHOT_CHARS__ && seen++ < 40000) {
      const v = node.nodeValue; if (!v || !v.trim()) continue;
      const p = node.parentElement; if (!p) continue;
      const r = p.getBoundingClientRect();
      if (r.width === 0 || r.height === 0 || r.bottom < -innerHeight * 0.3 || r.top > innerHeight * 2.5) continue;
      parts.push(v.trim()); n += v.length;
    }
    const near = parts.join('\n');
    if (near.length > 300) text = '(a long page: this is the part on screen and just below; browser_read_all gives the whole text)\n' + near;
  }
  for (const d of frameDocs) { if (text.length > __SNAPSHOT_CHARS__) break; try { const t = d.body ? d.body.innerText : ''; if (t && t.trim()) text += '\n' + t; } catch {} }
  text = text.replace(/[ \t]+/g, ' ').replace(/\n{3,}/g, '\n\n').trim().slice(0, __SNAPSHOT_CHARS__);
  return JSON.stringify({ url: location.href, title: document.title, text, elements: out, viewport: { w: innerWidth, h: innerHeight } });
})()"##;

/// Before a picture: secret inputs become password fields (dots).
const MASK_JS: &str = r##"(() => {
  const els = Array.from(document.querySelectorAll('input')).filter((el) => {
    const a = (el.getAttribute('autocomplete') || '').toLowerCase();
    return el.type === 'password' || el.getAttribute('data-jelly-secret') === '1' || a.startsWith('cc-') || a === 'one-time-code' || /(card|cvv|cvc|expir|otp|one[- ]time)/i.test([el.name, el.id, el.placeholder, el.getAttribute('aria-label')].filter(Boolean).join(' '));
  });
  const undo = [];
  for (const el of els) { if (el.type !== 'password') { undo.push([el, el.type]); try { el.type = 'password'; } catch {} } }
  window.__jellyUnmask = () => { for (const [el, t] of undo) { try { el.type = t; } catch {} } };
  return els.length;
})()"##;

/// Page helpers for the actions: whether one node sits inside another
/// (through components and frames), what is under a point, an element's
/// place on the screen, the field that has the keyboard, and a field or
/// button in a few words.
const DEEP_JS: &str = r##"
  const __within = (a, b) => { for (let n = a, i = 0; n && i < 500; i++) { if (n === b) return true; const p = n.parentNode; n = !p ? null : p.nodeType === 11 ? p.host : p.nodeType === 9 ? (p.defaultView && p.defaultView.frameElement) : p; } return false; };
  const __hit = (x, y) => { let h = document.elementFromPoint(x, y), dx = 0, dy = 0; for (let i = 0; h && i < 16; i++) { if (h.shadowRoot) { const d = h.shadowRoot.elementFromPoint(x - dx, y - dy); if (d && d !== h) { h = d; continue; } } if (h.tagName === 'IFRAME') { let cd = null; try { cd = h.contentDocument; } catch {} if (cd) { const fr = h.getBoundingClientRect(); dx += fr.left + h.clientLeft; dy += fr.top + h.clientTop; const d = cd.elementFromPoint(x - dx, y - dy); if (d) { h = d; continue; } } } break; } return h; };
  const __place = (el) => { const r = el.getBoundingClientRect(); let ox = 0, oy = 0, w = el.ownerDocument.defaultView; for (let i = 0; w && w !== window && w.frameElement && i < 8; i++) { const f = w.frameElement, fr = f.getBoundingClientRect(); ox += fr.left + f.clientLeft; oy += fr.top + f.clientTop; w = w.parent; } return { left: r.left + ox, top: r.top + oy, width: r.width, height: r.height }; };
  const __active = () => { let a = document.activeElement; for (let i = 0; a && i < 16; i++) { if (a.shadowRoot && a.shadowRoot.activeElement) { a = a.shadowRoot.activeElement; continue; } if (a.tagName === 'IFRAME') { let cd = null; try { cd = a.contentDocument; } catch {} if (cd && cd.activeElement && cd.activeElement !== cd.body) { a = cd.activeElement; continue; } } break; } return a; };
  const __typable = (a) => Boolean(a) && (a.isContentEditable || a.tagName === 'TEXTAREA' || a.tagName === 'INPUT' && !['button', 'submit', 'reset', 'checkbox', 'radio', 'file', 'image', 'range', 'color'].includes(a.type));
  const __name = (el) => {
    if (!el) return 'nothing';
    const t = (x) => String(x || '').replace(/\s+/g, ' ').trim().slice(0, 60);
    const root = el.getRootNode();
    const host = root && root.host ? t(root.host.getAttribute('label') || root.host.getAttribute('aria-label') || root.host.getAttribute('name')) : '';
    const box = __typable(el);
    const sealed = el.tagName.includes('-') && !el.shadowRoot;
    const control = el.tagName === 'BUTTON' || el.getAttribute('role') === 'button' || el.tagName === 'A';
    const kind = box ? 'the text box' : el.tagName === 'BUTTON' || el.getAttribute('role') === 'button' ? 'the button' : el.tagName === 'A' ? 'the link' : el.tagName === 'IFRAME' ? 'the frame' : sealed ? 'a sealed part of the page <' + el.tagName.toLowerCase() + '>' : 'plain page, no control';
    const words = kind === 'plain page, no control' ? t(el.getAttribute('aria-label')) : t(el.getAttribute('aria-label') || host || (el.labels && el.labels[0] && el.labels[0].innerText) || el.getAttribute('placeholder') || el.getAttribute('aria-placeholder') || (control && el.innerText) || el.getAttribute('title'));
    return kind + (words ? ' "' + words + '"' : '');
  };
"##;

fn snapshot_js() -> &'static str {
    static S: OnceLock<String> = OnceLock::new();
    S.get_or_init(|| SNAPSHOT_JS.replace("__ICON_NAME__", ICON_NAME_JS).replace("__ELEMENTS_MAX__", &ELEMENTS_MAX.to_string()).replace("__SNAPSHOT_CHARS__", &SNAPSHOT_CHARS.to_string()))
}

#[derive(Deserialize, Default, Clone)]
struct Snap {
    #[serde(default)]
    url: String,
    #[serde(default)]
    title: String,
    #[serde(default)]
    text: String,
    #[serde(default)]
    elements: Vec<El>,
}

#[derive(Deserialize, Default, Clone)]
struct El {
    id: i64,
    #[serde(default)]
    tag: String,
    #[serde(default)]
    text: String,
    #[serde(default)]
    secret: bool,
    href: Option<String>,
    placeholder: Option<String>,
    value: Option<String>,
    options: Option<Vec<String>>,
}

/// Any run of 13 to 19 digits that passes Luhn becomes "[card]" before
/// text leaves the page, wherever it came from.
fn scrub_cards(text: &str) -> String {
    static RE: OnceLock<regex::Regex> = OnceLock::new();
    let re = RE.get_or_init(|| regex::Regex::new(r"\b\d(?:[ -]?\d){12,18}\b").unwrap());
    re.replace_all(text, |c: &regex::Captures| {
        let m = &c[0];
        let digits: String = m.chars().filter(|ch| ch.is_ascii_digit()).collect();
        if luhn(&digits) { "[card]".to_string() } else { m.to_string() }
    })
    .into_owned()
}

fn luhn(digits: &str) -> bool {
    if !(13..=19).contains(&digits.len()) || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return false;
    }
    let mut sum = 0u32;
    for (i, b) in digits.bytes().rev().enumerate() {
        let mut d = (b - b'0') as u32;
        if i % 2 == 1 {
            d *= 2;
            if d > 9 {
                d -= 9;
            }
        }
        sum += d;
    }
    sum % 10 == 0
}

/// A page that wants to know a person is there.
fn is_human_check(s: &Snap) -> bool {
    static RE_FRAME: OnceLock<regex::Regex> = OnceLock::new();
    static RE_TEXT: OnceLock<regex::Regex> = OnceLock::new();
    let frame = RE_FRAME.get_or_init(|| regex::Regex::new(r"(?i)recaptcha|hcaptcha|turnstile|challenges\.cloudflare|arkose|funcaptcha").unwrap());
    let words = RE_TEXT.get_or_init(|| regex::Regex::new(r"(?i)prove your humanity|i'?m not a robot|verify (that )?you(?:'re| are) (a )?human|are you a robot|complete the security check|unusual traffic from your (computer|network)|press (and|&) hold").unwrap());
    if s.elements.iter().any(|e| e.tag == "iframe" && frame.is_match(&e.text)) {
        return true;
    }
    words.is_match(&s.text.chars().take(3_000).collect::<String>())
}

/// The page as the agent reads it (line_browser.ts `renderSnapshot`).
fn render(s: &Snap) -> String {
    let els: Vec<String> = s.elements.iter().map(|e| {
        let mut bits = vec![format!("[{}] {}", e.id, e.tag)];
        if !e.text.is_empty() {
            bits.push(json!(e.text).to_string());
        }
        if let Some(p) = &e.placeholder {
            bits.push(format!("placeholder={}", json!(p)));
        }
        if let Some(v) = &e.value {
            bits.push(format!("value={}", json!(v)));
        }
        if let Some(o) = e.options.as_ref().filter(|o| !o.is_empty()) {
            bits.push(format!("options={}", json!(o)));
        }
        if e.secret {
            bits.push("(card/secret field)".into());
        }
        if let Some(h) = &e.href {
            bits.push(format!("-> {h}"));
        }
        bits.join(" ")
    }).collect();
    format!("URL: {}\nTITLE: {}\n\nPAGE TEXT:\n{}\n\nELEMENTS:\n{}", s.url, s.title, s.text, els.join("\n"))
}

/// The last page each agent saw: what an element's number names, and
/// whether an action changed anything.
fn seen() -> &'static Mutex<HashMap<String, (String, Vec<(i64, String)>)>> {
    static S: OnceLock<Mutex<HashMap<String, (String, Vec<(i64, String)>)>>> = OnceLock::new();
    S.get_or_init(|| Mutex::new(HashMap::new()))
}

fn fingerprint(s: &Snap) -> String {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    s.text.hash(&mut h);
    for e in &s.elements {
        (&e.tag, &e.text, &e.value).hash(&mut h);
    }
    format!("{}|{}|{:x}", s.url, s.title, h.finish())
}

fn name_of(agent_id: &str, id: i64) -> String {
    seen().lock().unwrap_or_else(|e| e.into_inner()).get(agent_id).and_then(|(_, els)| els.iter().find(|(n, _)| *n == id).map(|(_, t)| t.clone())).filter(|t| !t.is_empty()).map(|t| format!("\"{t}\"")).unwrap_or_else(|| format!("element {id}"))
}

/// One CDP session to the agent's tab, or the popup it opened.
/// The file to put into a page: a full path under the person's home or
/// in the agents' Library; a folder's path means its newest file. Said
/// plainly when it is not there.
fn upload_path(given: &str) -> Result<std::path::PathBuf, String> {
    let home = dirs::home_dir().unwrap_or_default();
    upload_path_in(given, &[home, crate::accounts::data_dir().join("agent-library")])
}

fn upload_path_in(given: &str, roots: &[std::path::PathBuf]) -> Result<std::path::PathBuf, String> {
    let given = given.trim().trim_end_matches('/');
    if given.is_empty() {
        return Err("Give the file's full path.".into());
    }
    let p = std::path::PathBuf::from(given);
    if !p.is_absolute() {
        return Err("Give the file's full path, from the top of the disk.".into());
    }
    let p = std::fs::canonicalize(&p).map_err(|_| format!("There is no file at {given}."))?;
    if !roots.iter().any(|r| std::fs::canonicalize(r).map(|r| p.starts_with(&r)).unwrap_or(false)) {
        return Err("Only the person's own files can go into a page: a file under their home folder or in your Library.".into());
    }
    if p.components().any(|c| c.as_os_str().to_string_lossy().starts_with('.')) {
        return Err(format!("{given} is a hidden file, not one to attach."));
    }
    if p.is_dir() {
        // Its newest file.
        let newest = std::fs::read_dir(&p)
            .map_err(|e| format!("The folder could not be read: {e}"))?
            .flatten()
            .filter(|e| e.path().is_file() && !e.file_name().to_string_lossy().starts_with('.'))
            .filter_map(|e| e.metadata().ok().and_then(|m| m.modified().ok()).map(|at| (at, e.path())))
            .max_by_key(|(at, _)| *at)
            .map(|(_, path)| path);
        return newest.ok_or_else(|| format!("The folder {given} holds no file to attach."));
    }
    Ok(p)
}

struct Page {
    cdp: OwnCdp,
    session: String,
    target: String,
}

impl Page {
    async fn attach(ws: &str, scope: &str) -> Result<Page, String> {
        let mut cdp = OwnCdp::open(ws).await.map_err(|_| "The agents' browser is not answering. Try again in a moment.".to_string())?;
        let targets = cdp.call("Target.getTargets", json!({}), None).await?;
        let list = targets.get("targetInfos").and_then(|t| t.as_array()).cloned().unwrap_or_default();
        let target = crate::agent_browser::preferred_page(&list, scope).unwrap_or_else(|| scope.to_string());
        let r = cdp.call("Target.attachToTarget", json!({ "targetId": target, "flatten": true }), None).await?;
        let session = r.get("sessionId").and_then(|s| s.as_str()).unwrap_or("").to_string();
        if session.is_empty() {
            return Err("The agents' browser did not open the tab.".into());
        }
        // In front, so it paints: the Computer tab's view shows nothing of
        // a tab behind another one.
        let _ = cdp.call("Page.bringToFront", json!({}), Some(&session)).await;
        // A click on a page's Choose file button opens no window: files go
        // in through `upload`, which the agent is told to use instead.
        let _ = cdp.call("Page.setInterceptFileChooserDialog", json!({ "enabled": true }), Some(&session)).await;
        Ok(Page { cdp, session, target })
    }

    /// A file into the page's file box: the one behind element `near`
    /// (the upload button, or the box itself) when given, else the
    /// page's first. The browser sets it as a chosen file.
    async fn upload(&mut self, near: Option<i64>, path: &std::path::Path) -> Result<(), String> {
        let el = near.map(crate::agent_browser::find_js).unwrap_or_else(|| "null".into());
        let js = format!("(() => {{ {DEEP_JS} const isFile = (e) => !!e && e.tagName === 'INPUT' && e.type === 'file'; let el = {el}; if (!isFile(el)) {{ let found = null; for (let p = el; !found && p; p = p.parentElement) found = p.querySelector ? p.querySelector('input[type=\"file\"]') : null; el = found || document.querySelector('input[type=\"file\"]'); }} return isFile(el) ? el : null; }})()");
        let r = self.cdp.call("Runtime.evaluate", json!({ "expression": js, "returnByValue": false }), Some(&self.session)).await?;
        let Some(object_id) = r.pointer("/result/objectId").and_then(|o| o.as_str()).map(str::to_string) else {
            return Err("This page has no file box open. Open the part of the page that attaches files first (the post's Add or Create step), then upload again.".into());
        };
        self.cdp.call("DOM.setFileInputFiles", json!({ "files": [path.to_string_lossy()], "objectId": object_id }), Some(&self.session)).await?;
        let _ = self.cdp.call("Runtime.releaseObject", json!({ "objectId": object_id }), Some(&self.session)).await;
        Ok(())
    }

    async fn eval(&mut self, expression: &str) -> Result<Value, String> {
        let r = self.cdp.call("Runtime.evaluate", json!({ "expression": expression, "returnByValue": true, "awaitPromise": true }), Some(&self.session)).await?;
        if let Some(ex) = r.get("exceptionDetails") {
            let why = ex.pointer("/exception/description").or_else(|| ex.get("text")).and_then(|t| t.as_str()).unwrap_or("the page refused the script");
            return Err(why.lines().next().unwrap_or("").chars().take(200).collect());
        }
        Ok(r.pointer("/result/value").cloned().unwrap_or(Value::Null))
    }

    async fn send(&mut self, method: &str, params: Value) -> Result<Value, String> {
        self.cdp.call(method, params, Some(&self.session)).await
    }

    /// Waits until the page is still: loaded, and its content unchanged for
    /// a moment, up to a cap. A click that navigates tears the script down
    /// mid-wait: then it waits for the new page to load.
    async fn settle(&mut self, ms: u64) {
        let cap = (ms + 800).max(1_500);
        let js = format!("new Promise((done) => {{ const t0 = Date.now(); let last = Date.now(); const mo = new MutationObserver(() => {{ last = Date.now(); }}); try {{ mo.observe(document, {{ subtree: true, childList: true, characterData: true }}); }} catch (e) {{}} const tick = () => {{ const now = Date.now(); if ((document.readyState === 'complete' && now - last >= {QUIET_MS}) || now - t0 >= {cap}) {{ mo.disconnect(); done(true); }} else setTimeout(tick, 50); }}; setTimeout(tick, 80); }})");
        if matches!(self.eval(&js).await, Ok(Value::Bool(true))) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(ms.min(800))).await;
        for _ in 0..10 {
            if self.eval("document.readyState").await.ok().and_then(|v| v.as_str().map(str::to_string)).as_deref().unwrap_or("complete") == "complete" {
                return;
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
    }

    async fn snapshot(&mut self) -> Result<Snap, String> {
        let raw = self.eval(snapshot_js()).await?;
        let mut s: Snap = serde_json::from_str(raw.as_str().unwrap_or("{}")).map_err(|_| "The page could not be read.".to_string())?;
        // The address and title too: a page can carry a number in either
        // (found by the live check; the server scrubs only the text).
        s.url = scrub_cards(&s.url);
        s.title = scrub_cards(&s.title);
        s.text = scrub_cards(&s.text);
        for e in &mut s.elements {
            e.href = e.href.as_deref().map(scrub_cards);
            e.text = scrub_cards(&e.text);
            if let Some(v) = &e.value {
                e.value = Some(if e.secret { "[card]".into() } else { scrub_cards(v) });
            }
        }
        Ok(s)
    }

    async fn focus(&mut self, id: i64) -> Result<(), String> {
        let ok = self.eval(&format!("(() => {{ const el = {}; if (!el) return false; el.scrollIntoView({{ block: 'center' }}); el.focus(); return true; }})()", find_js(id))).await?;
        if ok != Value::Bool(true) {
            return Err(format!("There is no element {id} on this page. Look again."));
        }
        Ok(())
    }

    async fn mouse(&mut self, x: f64, y: f64) -> Result<(), String> {
        self.send("Input.dispatchMouseEvent", json!({ "type": "mouseMoved", "x": x, "y": y })).await?;
        self.send("Input.dispatchMouseEvent", json!({ "type": "mousePressed", "x": x, "y": y, "button": "left", "clickCount": 1 })).await?;
        self.send("Input.dispatchMouseEvent", json!({ "type": "mouseReleased", "x": x, "y": y, "button": "left", "clickCount": 1 })).await?;
        Ok(())
    }

    /// A real mouse click at the element's place, as a person's would be:
    /// sites that watch for trusted pointer events ignore a script click.
    /// The script click is the fallback when something covers the point.
    async fn click(&mut self, id: i64) -> Result<(), String> {
        self.focus(id).await?;
        let el = find_js(id);
        let js = format!("(() => {{ {DEEP_JS} const el = {el}; if (!el) return null; const r = __place(el); if (r.width < 1 || r.height < 1) return null; const x = Math.max(0, Math.min(innerWidth - 1, r.left + r.width / 2)), y = Math.max(0, Math.min(innerHeight - 1, r.top + r.height / 2)); if (el.tagName === 'IFRAME') return /recaptcha|hcaptcha|turnstile|challenges\\.cloudflare/i.test((el.src || '') + ' ' + (el.title || '')) ? {{ x: Math.max(0, r.left + Math.min(28, r.width / 2)), y }} : {{ x, y }}; const hit = __hit(x, y); return hit && (__within(hit, el) || __within(el, hit)) ? {{ x, y }} : null; }})()");
        let at = self.eval(&js).await?;
        match (at.get("x").and_then(|v| v.as_f64()), at.get("y").and_then(|v| v.as_f64())) {
            (Some(x), Some(y)) => self.mouse(x, y).await?,
            _ => {
                self.eval(&format!("(() => {{ const el = {el}; el.click(); return true; }})()")).await?;
            }
        }
        self.settle(1_200).await;
        Ok(())
    }

    /// Real key presses into whatever holds the keyboard, one at a time.
    async fn keys(&mut self, text: &str) -> Result<(), String> {
        for ch in text.chars() {
            let s = ch.to_string();
            let mut down = json!({ "type": "keyDown", "key": s, "text": s, "unmodifiedText": s });
            let mut up = json!({ "type": "keyUp", "key": s });
            if let Some(d) = ch.to_digit(10) {
                for v in [&mut down, &mut up] {
                    v["code"] = json!(format!("Digit{ch}"));
                    v["windowsVirtualKeyCode"] = json!(48 + d);
                }
            }
            self.send("Input.dispatchKeyEvent", down).await?;
            self.send("Input.dispatchKeyEvent", up).await?;
            tokio::time::sleep(Duration::from_millis(90)).await;
        }
        Ok(())
    }

    /// One named key: Enter, Tab, Escape, Backspace or an arrow.
    async fn press(&mut self, key: &str) -> Result<(), String> {
        let (k, code, vk) = match key.trim().to_lowercase().as_str() {
            "enter" | "return" => ("Enter", "Enter", 13),
            "tab" => ("Tab", "Tab", 9),
            "escape" | "esc" => ("Escape", "Escape", 27),
            "backspace" => ("Backspace", "Backspace", 8),
            "arrowdown" | "down" => ("ArrowDown", "ArrowDown", 40),
            "arrowup" | "up" => ("ArrowUp", "ArrowUp", 38),
            "arrowleft" | "left" => ("ArrowLeft", "ArrowLeft", 37),
            "arrowright" | "right" => ("ArrowRight", "ArrowRight", 39),
            _ => return Err("The keys are Enter, Tab, Escape, Backspace and the arrows.".into()),
        };
        let mut down = json!({ "type": "rawKeyDown", "key": k, "code": code, "windowsVirtualKeyCode": vk });
        if k == "Enter" {
            down["type"] = json!("keyDown");
            down["text"] = json!("\r");
        }
        self.send("Input.dispatchKeyEvent", down).await?;
        self.send("Input.dispatchKeyEvent", json!({ "type": "keyUp", "key": k, "code": code, "windowsVirtualKeyCode": vk })).await?;
        Ok(())
    }

    async fn type_text(&mut self, id: i64, text: &str) -> Result<(), String> {
        self.focus(id).await?;
        let el = find_js(id);
        // A code split across one-character boxes goes in a key at a time,
        // so the site moves on to the next box by itself.
        let single = self.eval(&format!("(() => {{ const el = {el}; return !!el && el.tagName === 'INPUT' && el.maxLength === 1; }})()")).await.ok() == Some(Value::Bool(true));
        if single && text.chars().count() > 1 {
            self.keys(text).await?;
            self.settle(400).await;
            return Ok(());
        }
        // A rich text box takes the keyboard only from a real click.
        let rich = self.eval(&format!("(() => {{ const el = {el}; return !!el && el.isContentEditable === true; }})()")).await.ok() == Some(Value::Bool(true));
        if rich {
            let _ = self.click(id).await;
        }
        self.eval(&format!("(() => {{ const el = {el}; if ('value' in el && !el.isContentEditable) {{ el.value = ''; el.dispatchEvent(new Event('input', {{ bubbles: true }})); }} else if (el.isContentEditable) {{ el.focus(); el.ownerDocument.execCommand('selectAll', false, null); }} return true; }})()")).await?;
        self.send("Input.insertText", json!({ "text": text })).await?;
        self.eval(&format!("(() => {{ const el = {el}; el.dispatchEvent(new Event('change', {{ bubbles: true }})); return true; }})()")).await?;
        self.settle(400).await;
        Ok(())
    }

    async fn point(&mut self, x: f64, y: f64) -> (f64, f64) {
        let vp = self.eval("({ w: innerWidth, h: innerHeight })").await.unwrap_or_default();
        let w = vp.get("w").and_then(|v| v.as_f64()).unwrap_or(1440.0);
        let h = vp.get("h").and_then(|v| v.as_f64()).unwrap_or(900.0);
        (x.round().clamp(0.0, w - 1.0), y.round().clamp(0.0, h - 1.0))
    }

    async fn under(&mut self, x: f64, y: f64) -> String {
        let v = self.eval(&format!("(() => {{ {DEEP_JS} return __name(__hit({x}, {y})); }})()")).await.ok();
        scrub_cards(v.as_ref().and_then(|v| v.as_str()).unwrap_or("the page"))
    }

    async fn click_at(&mut self, x: f64, y: f64) -> Result<String, String> {
        let (x, y) = self.point(x, y).await;
        let what = self.under(x, y).await;
        self.mouse(x, y).await?;
        self.settle(1_200).await;
        Ok(what)
    }

    async fn type_at(&mut self, x: f64, y: f64, text: &str) -> Result<String, String> {
        let (x, y) = self.point(x, y).await;
        let under = self.under(x, y).await;
        self.mouse(x, y).await?;
        tokio::time::sleep(Duration::from_millis(300)).await;
        let took = self.eval(&format!("(() => {{ {DEEP_JS} const a = __active(); if (__typable(a)) {{ if (a.isContentEditable) a.ownerDocument.execCommand('selectAll', false, null); else if (a.select) a.select(); return {{ name: __name(a), sealed: false }}; }} if (a && a !== document.body && a !== document.documentElement && (a.tagName === 'IFRAME' || a.tagName.includes('-') && !a.shadowRoot)) return {{ name: __name(a), sealed: true }}; return null; }})()")).await?;
        let Some(name) = took.get("name").and_then(|n| n.as_str()).map(scrub_cards) else {
            return Err(format!("No text box took the typing at ({x}, {y}); the click landed on {under}."));
        };
        let sealed = took.get("sealed").and_then(|s| s.as_bool()).unwrap_or(false);
        if sealed {
            self.send("Input.dispatchKeyEvent", json!({ "type": "rawKeyDown", "key": "a", "code": "KeyA", "windowsVirtualKeyCode": 65, "modifiers": 4, "commands": ["selectAll"] })).await?;
            self.send("Input.dispatchKeyEvent", json!({ "type": "keyUp", "key": "a", "code": "KeyA", "windowsVirtualKeyCode": 65, "modifiers": 4 })).await?;
        }
        self.send("Input.insertText", json!({ "text": text })).await?;
        if sealed {
            self.settle(400).await;
            return Ok(format!("a box inside {name}, which cannot be read back; check it with browser_screenshot"));
        }
        let holds = self.eval(&format!("(() => {{ {DEEP_JS} const a = __active(); if (!a) return ''; a.dispatchEvent(new Event('change', {{ bubbles: true }})); if (a.type === 'password') return '[hidden]'; return String(a.isContentEditable ? a.innerText : a.value || '').replace(/\\s+/g, ' ').trim().slice(0, 80); }})()")).await.ok();
        self.settle(400).await;
        Ok(format!("{name}, which now holds {}", json!(scrub_cards(holds.as_ref().and_then(|h| h.as_str()).unwrap_or("")))))
    }

    async fn select(&mut self, id: i64, option: &str) -> Result<String, String> {
        let want = json!(option).to_string();
        let el = find_js(id);
        let out = self.eval(&format!("(() => {{ const el = {el}; if (!el || el.tagName !== 'SELECT') return 'ERR element {id} is not a dropdown'; const norm = (x) => String(x || '').replace(/\\s+/g, ' ').trim().toLowerCase(); const w = norm({want}); const opts = Array.from(el.options); const hit = opts.find((o) => norm(o.text) === w) || opts.find((o) => norm(o.value) === w) || opts.find((o) => norm(o.text).startsWith(w)) || opts.find((o) => norm(o.text).includes(w)); if (!hit) return 'ERR no option ' + {want} + '; the options are: ' + opts.map((o) => o.text.trim()).join(' | '); const setter = Object.getOwnPropertyDescriptor(HTMLSelectElement.prototype, 'value').set; setter.call(el, hit.value); el.dispatchEvent(new Event('input', {{ bubbles: true }})); el.dispatchEvent(new Event('change', {{ bubbles: true }})); return hit.text.trim(); }})()")).await?;
        let out = out.as_str().unwrap_or("").to_string();
        if let Some(why) = out.strip_prefix("ERR ") {
            return Err(why.to_string());
        }
        self.settle(500).await;
        Ok(out)
    }

    /// Scrolls what the content is in: the scrolling box under the middle
    /// of the page (a preview, a modal, a mail thread), else the biggest
    /// one on screen, else the page.
    async fn scroll(&mut self, down: bool) -> Result<(), String> {
        let sign = if down { "" } else { "-" };
        self.eval(&format!("(() => {{ const dy = {sign}Math.round(innerHeight * 0.8); const can = (el) => {{ if (!el || el === document.body || el === document.documentElement) return false; const s = getComputedStyle(el); return /(auto|scroll|overlay)/.test(s.overflowY) && el.scrollHeight > el.clientHeight + 4; }}; let box = document.elementFromPoint(innerWidth / 2, innerHeight / 2); while (box && !can(box)) box = box.parentElement; if (!box) {{ let area = 0; for (const e of document.querySelectorAll('body *')) {{ if (!can(e)) continue; const r = e.getBoundingClientRect(); const a = Math.max(0, Math.min(r.right, innerWidth) - Math.max(r.left, 0)) * Math.max(0, Math.min(r.bottom, innerHeight) - Math.max(r.top, 0)); if (a > area) {{ area = a; box = e; }} }} if (area < innerWidth * innerHeight * 0.2) box = null; }} if (box) {{ const before = box.scrollTop; box.scrollBy(0, dy); if (Math.abs(box.scrollTop - before) > 2) return 'box'; }} const was = scrollY; window.scrollBy(0, dy); return Math.abs(scrollY - was) > 2 ? 'page' : 'none'; }})()")).await?;
        self.settle(500).await;
        Ok(())
    }

    async fn read_all(&mut self) -> Result<String, String> {
        let v = self.eval("(() => { let t = document.body ? document.body.innerText : ''; for (const f of document.querySelectorAll('iframe')) { try { const b = f.contentDocument && f.contentDocument.body; if (b) t += '\\n' + b.innerText; } catch {} } return t; })()").await?;
        static SPACES: OnceLock<regex::Regex> = OnceLock::new();
        static GAPS: OnceLock<regex::Regex> = OnceLock::new();
        let t = v.as_str().unwrap_or("");
        let t = SPACES.get_or_init(|| regex::Regex::new(r"[ \t]+").unwrap()).replace_all(t, " ");
        let t = GAPS.get_or_init(|| regex::Regex::new(r"\n{3,}").unwrap()).replace_all(&t, "\n\n");
        Ok(scrub_cards(&t.trim().chars().take(READ_ALL_MAX).collect::<String>()))
    }

    async fn screenshot(&mut self) -> Result<String, String> {
        let _ = self.eval(MASK_JS).await;
        let shot = self.send("Page.captureScreenshot", json!({ "format": "jpeg", "quality": 60 })).await;
        let _ = self.eval("(() => { if (window.__jellyUnmask) window.__jellyUnmask(); return true; })()").await;
        shot?.get("data").and_then(|d| d.as_str()).map(str::to_string).ok_or_else(|| "The picture could not be taken.".to_string())
    }

    async fn goto(&mut self, url: &str) -> Result<(), String> {
        let r = self.send("Page.navigate", json!({ "url": url })).await?;
        if let Some(e) = r.get("errorText").and_then(|e| e.as_str()).filter(|e| !e.is_empty()) {
            return Err(format!("The page did not open ({}).", e.trim_start_matches("net::")));
        }
        self.settle(2_000).await;
        Ok(())
    }

    async fn close(mut self) {
        let _ = self.cdp.call("Target.detachFromTarget", json!({ "sessionId": self.session }), None).await;
    }
}

// ---- one call from the relay ------------------------------------------------------------

fn ok_text(text: &str) -> Value {
    json!({ "ok": true, "text": text })
}

fn refused(why: &str) -> Value {
    json!({ "ok": false, "error": why })
}

fn num(args: &Value, key: &str) -> Option<f64> {
    args.get(key).and_then(|v| v.as_f64().or_else(|| v.as_str().and_then(|s| s.trim().parse().ok())))
}

fn text_arg(args: &Value, key: &str) -> String {
    args.get(key).and_then(|v| v.as_str()).unwrap_or("").to_string()
}

/// A browser request from the relay, for the run whose key it carries.
/// Blocking: called on the socket's own thread.
pub(crate) fn from_relay(app: &AppHandle, req: &Value) -> Value {
    let key = req.get("key").and_then(|k| k.as_str()).unwrap_or("");
    let Some((agent_id, goal)) = agent_of(key) else {
        return refused("The browser is only for work Smart Jelly started on this computer.");
    };
    let tool = req.get("tool").and_then(|t| t.as_str()).unwrap_or("");
    let args = req.get("args").cloned().unwrap_or_else(|| json!({}));
    if crate::agent_tools::NAMES.contains(&tool) {
        begin_job(&agent_id, key, &goal);
        return crate::agent_tools::call(app, key, &agent_id, tool, &args);
    }
    if !TOOLS.contains(&tool) {
        return refused(&format!("There is no browser tool called {tool:?}."));
    }
    begin_job(&agent_id, key, &goal);
    match tool {
        "browser_ask_person" => return ask(app, key, &agent_id, &args),
        SAVE_SPREADSHEET => {
            mark_acted(key);
            return save_spreadsheet(app, &agent_id, &args);
        }
        "browser_learn" => {
            let out = learn(&app.state::<Storage>(), &agent_id, &args);
            // Jelly's library writes down what the agents learned.
            crate::library::refresh_soon(app);
            return out;
        }
        SECURE_FORM => return secure_form(app, key, &agent_id, &args),
        _ => {}
    }
    // Card details are in: paying waits for the person's yes.
    if held_for_paying(key, tool, &args) {
        trace(&agent_id, "A click was held back: card details are in and the person has not said yes to paying");
        return refused(CARD_IN);
    }
    let handed = match wait_while_held(key, &agent_id) {
        Ok(h) => h,
        Err(why) => return refused(&why),
    };
    let acts = !matches!(tool, "browser_look" | "browser_screenshot" | "browser_read_all");
    if acts {
        mark_acted(key);
    }
    let mut out = crate::rt::block_on(act(app, &agent_id, tool, &args));
    if matches!(tool, "browser_click" | "browser_click_at" | "browser_keys" | "browser_type" | "browser_type_at" | "browser_select") && out.get("ok").and_then(|o| o.as_bool()) == Some(true) {
        show_after_yes(app, key, &agent_id);
    }
    crate::agent_tools::after_browser_step(key, &mut out);
    if let Some(said) = handed {
        let said = said.trim();
        let note = if said.is_empty() { "The person took control of the browser and handed it back. Look at the page before you go on.".to_string() } else { format!("The person took control of the browser and handed it back, saying: {said}. Look at the page before you go on.") };
        let text = out.get("text").and_then(|t| t.as_str()).unwrap_or("").to_string();
        out["text"] = json!(format!("{note}\n\n{text}"));
    }
    out
}

async fn act(app: &AppHandle, agent_id: &str, tool: &str, args: &Value) -> Value {
    let ws = match crate::agent_browser::ensure_chrome().await {
        Ok(ws) => ws,
        Err(e) => return refused(&e),
    };
    let scope = match crate::agent_browser::tab_for(&ws, agent_id).await {
        Ok((t, _)) => t,
        Err(e) => return refused(&format!("{e}. Try again when another agent is done.")),
    };
    let mut page = match Page::attach(&ws, &scope).await {
        Ok(p) => p,
        Err(e) => return refused(&e),
    };
    let done = step(app, agent_id, &ws, &mut page, tool, args).await;
    page.close().await;
    match done {
        Ok(v) => v,
        Err(e) => refused(&e),
    }
}

/// One tool on the page, and the page as it is afterwards.
async fn step(app: &AppHandle, agent_id: &str, ws: &str, page: &mut Page, tool: &str, args: &Value) -> Result<Value, String> {
    let id = num(args, "id").map(|n| n as i64);
    let need_id = || id.ok_or_else(|| "Give the element's number (id) from the latest look.".to_string());
    let (effect, what): (String, Option<String>) = match tool {
        "browser_open" => {
            let url = normalize(&text_arg(args, "url"))?;
            allowed(&url).await?;
            page.goto(&url).await?;
            let host = host_of(&url).unwrap_or_default();
            with_job(agent_id, |j| j.site = host.trim_start_matches("www.").to_string());
            (format!("Opened {url}."), Some(format!("Opened {}", host.trim_start_matches("www."))))
        }
        "browser_look" => (String::new(), None),
        "browser_screenshot" => {
            let data = page.screenshot().await?;
            trace(agent_id, "took a picture of the page");
            return Ok(json!({ "ok": true, "text": "The page as it shows now. Card and password fields are drawn as dots.", "image": data, "mime": "image/jpeg" }));
        }
        "browser_click" => {
            let id = need_id()?;
            let name = name_of(agent_id, id);
            page.click(id).await?;
            (format!("Clicked {name}."), Some(format!("Clicked {name}")))
        }
        "browser_type" => {
            let id = need_id()?;
            let text = text_arg(args, "text");
            let name = name_of(agent_id, id);
            page.type_text(id, &text).await?;
            if args.get("enter").and_then(|e| e.as_bool()) == Some(true) {
                page.press("Enter").await?;
                page.settle(1_200).await;
            }
            (format!("Typed into {name}."), Some(format!("Typed into {name}")))
        }
        "browser_select" => {
            let id = need_id()?;
            let chosen = page.select(id, &text_arg(args, "option")).await?;
            (format!("Chose \"{chosen}\"."), Some(format!("Chose {chosen}")))
        }
        "browser_keys" => {
            let key = text_arg(args, "key");
            let text = text_arg(args, "text");
            if !text.is_empty() {
                page.keys(&text).await?;
            }
            if !key.trim().is_empty() {
                page.press(&key).await?;
            }
            if text.is_empty() && key.trim().is_empty() {
                return Err("Give text to type key by key, or a key to press.".into());
            }
            page.settle(800).await;
            (if key.trim().is_empty() { "Typed it key by key.".to_string() } else { format!("Pressed {}.", key.trim()) }, Some(if key.trim().is_empty() { "Typed a code".into() } else { format!("Pressed {}", key.trim()) }))
        }
        "browser_scroll" => {
            let down = text_arg(args, "dir") != "up";
            page.scroll(down).await?;
            (format!("Scrolled {}.", if down { "down" } else { "up" }), None)
        }
        UPLOAD => {
            let path = upload_path(&text_arg(args, "path"))?;
            let name = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
            page.upload(id, &path).await?;
            page.settle(2_000).await;
            trace(agent_id, &format!("put {name} into the page's file box"));
            (format!("Put {name} into the page's file box; the page has it now, as if the person chose it."), Some(format!("Attached {name}")))
        }
        "browser_back" => {
            page.eval("(() => { history.back(); return true; })()").await?;
            page.settle(1_500).await;
            ("Went back.".into(), Some("Went back".into()))
        }
        "browser_read_all" => {
            let text = page.read_all().await?;
            let url = page.eval("location.href").await.ok().and_then(|v| v.as_str().map(str::to_string)).unwrap_or_default();
            trace(agent_id, &format!("at {}: read the whole page", scrub_cards(&url)));
            note_step(app, agent_id, "Read the page", None);
            return Ok(ok_text(&format!("URL: {url}\n\nTHE WHOLE PAGE:\n{text}")));
        }
        "browser_click_at" => {
            let (Some(x), Some(y)) = (num(args, "x"), num(args, "y")) else { return Err("Give x and y on the latest picture.".into()) };
            let what = page.click_at(x, y).await?;
            (format!("Clicked at ({x}, {y}), on {what}."), Some(format!("Clicked {what}")))
        }
        "browser_type_at" => {
            let (Some(x), Some(y)) = (num(args, "x"), num(args, "y")) else { return Err("Give x and y on the latest picture.".into()) };
            let what = page.type_at(x, y, &text_arg(args, "text")).await?;
            (format!("Typed into {what}."), Some("Typed into a box".into()))
        }
        "browser_fill_login" => {
            let ask = json!({ "user_id": num(args, "user_id").map(|n| n as i64), "password_id": num(args, "password_id").map(|n| n as i64), "approved": args.get("approved").and_then(|a| a.as_bool()).unwrap_or(false), "target": page.target });
            let got = crate::agent_browser::fill_login(app.clone(), ws, &page.target, &ask).await;
            let from = got.get("from").and_then(|f| f.as_str()).unwrap_or("a password manager");
            let said = match got.get("state").and_then(|s| s.as_str()).unwrap_or("failed") {
                "filled" => {
                    note_step(app, agent_id, "Typed your saved login", Some("ok"));
                    "Their saved login is typed in. Press the sign-in button next.".to_string()
                }
                "none" => "There is no saved login for this site. Ask the person with browser_ask_person to sign in themselves: they press Take control in your Computer tab, sign in, and press I'm done.".into(),
                "ask" => format!("A saved login from {from} needs the person's yes first. Ask them with browser_ask_person; when they say yes, call browser_fill_login again with approved: true."),
                "mismatch" => "Those numbers are not a username box and a password box on one site. Look again and give the right ones.".into(),
                _ => "The login could not be typed. Look again and try once more, then ask the person.".into(),
            };
            page.settle(400).await;
            (said, None)
        }
        _ => return Err("That tool is not here.".into()),
    };
    let snap = page.snapshot().await?;
    // A page that led somewhere on this computer or its network is left.
    if snap.url.starts_with("http") && allowed(&snap.url).await.is_err() {
        let _ = page.goto("about:blank").await;
        return Err(NOT_HERE.into());
    }
    let print = fingerprint(&snap);
    let changed = {
        let mut all = seen().lock().unwrap_or_else(|e| e.into_inner());
        let before = all.get(agent_id).map(|(p, _)| p.clone());
        all.insert(agent_id.to_string(), (print.clone(), snap.elements.iter().map(|e| (e.id, e.text.clone())).collect()));
        before.as_deref() != Some(print.as_str())
    };
    let did = if effect.is_empty() { "looked at the page".to_string() } else { effect.trim_end_matches('.').to_string() };
    let still = !changed && !matches!(tool, "browser_open" | "browser_look");
    trace(agent_id, &format!("at {}: {did}{}", snap.url.chars().take(160).collect::<String>(), if still { " -> NOTHING CHANGED" } else { "" }));
    if let Some(w) = what {
        note_step(app, agent_id, &w, None);
    } else {
        emit_job(app, agent_id);
    }
    let mut out = String::new();
    if !effect.is_empty() {
        out.push_str(&format!("EFFECT: {effect}"));
        if !changed && !matches!(tool, "browser_open" | "browser_look") {
            out.push_str(" The page did not change: do not do the same thing again; look at the picture (browser_screenshot) or try another way.");
        }
        out.push_str("\n\n");
    }
    if is_human_check(&snap) {
        out.push_str("THIS PAGE WANTS TO KNOW A PERSON IS THERE. Ask the person with browser_ask_person to press Take control in your Computer tab, pass the check, and press I'm done.\n\n");
    }
    out.push_str(&render(&snap));
    if tool == "browser_open" {
        out.push_str(&notes_for(&app.state::<Storage>(), &snap.url));
    }
    Ok(ok_text(&out))
}

/// Every named prompt in this file, for the registry test.
#[cfg(test)]
pub(crate) fn named_prompts() -> Vec<String> {
    vec![RULES.to_string()]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_spreadsheet_is_csv_that_excel_reads_as_written_and_runs_nothing() {
        let rows = vec![
            vec!["Ana, Inc.".into(), "https://x.com/ana".into(), "12400".into()],
            vec!["=HYPERLINK(\"evil\")".into(), "say \"hi\"".into(), "-5".into()],
            vec!["-cmd".into(), "two\nlines".into(), "@me".into()],
            vec!["@SUM(1+1)".into(), "-2+3|cmd!A1".into(), "".into()],
        ];
        let csv = to_csv(&["Name".into(), "Link".into(), "Followers".into()], &rows);
        assert!(csv.starts_with('\u{feff}'), "marked UTF-8 for Excel");
        let lines: Vec<&str> = csv.trim_start_matches('\u{feff}').split("\r\n").collect();
        assert_eq!(lines[0], "Name,Link,Followers");
        assert_eq!(lines[1], "\"Ana, Inc.\",https://x.com/ana,12400");
        // A formula stays text; a negative number stays a number.
        assert_eq!(lines[2], "\"'=HYPERLINK(\"\"evil\"\")\",\"say \"\"hi\"\"\",-5");
        // A handle and a dash before words stay as written; a call does not.
        assert_eq!(lines[3], "-cmd,\"two\nlines\",@me");
        assert_eq!(lines[4], "'@SUM(1+1),'-2+3|cmd!A1,");
        assert!(csv.ends_with("\r\n"));
        assert_eq!(cell_text(&json!(12400)), "12400");
        assert_eq!(cell_text(&json!(null)), "");
        assert_eq!(crate::agents::clean_file_name("../X: launch/posts"), "-X- launch-posts");
        assert!(TOOLS.contains(&SAVE_SPREADSHEET));
    }

    #[test]
    fn a_finished_job_is_kept_on_disk_and_one_cut_short_reads_as_stopped() {
        let s = Storage::in_memory_for_tests();
        let agent = "agent-kept-job-test";
        begin_job(agent, "k1", "Check Search Console");
        trace(agent, "at search.google.com: looked at the page");
        with_job(agent, |j| j.steps.push(("2026-12-10T10:00:00Z".into(), "Opened search.google.com".into(), None)));
        save_job(&s, agent);
        // The app closed mid-run: nothing in memory, the disk copy shows it.
        jobs().lock().unwrap().remove(agent);
        let shown = job(&s, agent).unwrap();
        assert_eq!(shown["state"], "stopped");
        assert_eq!(shown["steps"][0]["what"], "Opened search.google.com");
        assert!(shown.get("trace").is_none(), "the trace is not shown: {shown}");
        for i in 0..(JOBS_KEPT + 3) {
            begin_job(agent, &format!("j{i}"), "again");
            save_job(&s, agent);
        }
        assert_eq!(kept_jobs(&s, agent).len(), JOBS_KEPT);
        assert_eq!(ran(agent, &format!("j{}", JOBS_KEPT + 2)).map(|r| r.state), Some("running".to_string()));
        jobs().lock().unwrap().remove(agent);
    }

    #[test]
    fn this_computer_and_its_network_are_never_opened() {
        for ip in ["127.0.0.1", "10.0.0.5", "192.168.1.1", "172.16.4.2", "169.254.169.254", "0.0.0.0", "100.64.0.1", "::1", "fd00::1", "fe80::1", "::ffff:192.168.0.1"] {
            assert!(private_ip(ip.parse().unwrap()), "{ip}");
        }
        for ip in ["8.8.8.8", "142.250.72.14", "2606:4700::1111"] {
            assert!(!private_ip(ip.parse().unwrap()), "{ip}");
        }
        for h in ["localhost", "router.local", "app.localhost", "printer.lan", "nas.home.arpa"] {
            assert!(local_name(h), "{h}");
        }
        assert!(!local_name("search.google.com"));
    }

    #[test]
    fn addresses_are_read_as_a_browser_reads_them() {
        assert_eq!(normalize("example.com/a").unwrap(), format!("{HTTPS}example.com/a"));
        assert!(normalize("file:///etc/passwd").is_err());
        assert!(normalize("javascript:alert(1)").is_err());
        assert!(normalize("data:text/html,hi").is_err());
        assert_eq!(normalize("example.com:8080/x").unwrap(), format!("{HTTPS}example.com:8080/x"));
        assert_eq!(host_of("http://user:pw@Example.COM:8080/x?y"), Some("example.com".into()));
        assert_eq!(host_of("http://[::1]:3000/"), Some("::1".into()));
        assert_eq!(site_key("www.bing.com"), "bing.com");
        let blocked = tauri::async_runtime::block_on(allowed("http://127.0.0.1:1420/"));
        assert!(blocked.is_err());
        let blocked = tauri::async_runtime::block_on(allowed("http://localhost:8080/"));
        assert!(blocked.is_err());
    }

    #[test]
    fn card_numbers_never_leave_the_page() {
        assert_eq!(scrub_cards("pay with 4111 1111 1111 1111 now"), "pay with [card] now");
        assert_eq!(scrub_cards("order 1234567890123"), "order 1234567890123");
        assert!(luhn("4242424242424242"));
    }

    #[test]
    fn a_question_card_carries_the_last_step_as_its_first_button() {
        let (t, next) = question_turn(&json!({
            "question": "The property form is filled in. I stopped before Verify.",
            "choices": ["Change the address", "Yes"],
            "next": { "label": "Verify the site", "step": "Press Verify in Search Console. Free, nothing is sent.", "check": "Search Console says ownership verified", "doing": "Verifying the site." }
        }))
        .unwrap();
        let next = next.unwrap();
        let chips = t.chips.unwrap();
        assert_eq!(chips[0].value, crate::final_step::yes_value("Verify the site"));
        assert_eq!(chips[1].label, "Change the address");
        let card = t.card.unwrap();
        assert_eq!(card["kind"], "question");
        assert_eq!(crate::final_step::of_card(&card).unwrap().label, next.label);
        assert!(question_turn(&json!({ "question": " " })).is_none());
    }

    #[test]
    fn a_file_to_upload_is_the_persons_own_and_a_folder_means_its_newest_file() {
        let tmp = std::env::temp_dir().join(format!("sj-upload-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let home = tmp.join("home");
        let out = tmp.join("elsewhere");
        std::fs::create_dir_all(home.join("Exports")).unwrap();
        std::fs::create_dir_all(&out).unwrap();
        std::fs::write(home.join("Exports").join("old.mp4"), b"o").unwrap();
        std::thread::sleep(std::time::Duration::from_millis(20));
        std::fs::write(home.join("Exports").join("new.mp4"), b"n").unwrap();
        std::fs::write(home.join("Exports").join(".DS_Store"), b"x").unwrap();
        std::fs::write(out.join("secret.mp4"), b"s").unwrap();
        let roots = [home.clone()];
        assert!(upload_path_in(&home.join("Exports").join("new.mp4").to_string_lossy(), &roots).unwrap().ends_with("new.mp4"));
        assert!(upload_path_in(&home.join("Exports").to_string_lossy(), &roots).unwrap().ends_with("new.mp4"), "a folder means its newest file");
        assert!(upload_path_in(&out.join("secret.mp4").to_string_lossy(), &roots).unwrap_err().contains("own files"));
        assert!(upload_path_in("Exports/new.mp4", &roots).unwrap_err().contains("full path"));
        assert!(upload_path_in(&home.join("Exports").join("gone.mp4").to_string_lossy(), &roots).unwrap_err().contains("no file"));
        assert!(upload_path_in(&home.join("Exports").join(".DS_Store").to_string_lossy(), &roots).unwrap_err().contains("hidden"));
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn a_watched_question_says_so_and_the_judge_is_read() {
        let (t, _) = question_turn(&json!({ "question": "Scan the code with your UPI app.", "watch": "the order is confirmed with an order number." })).unwrap();
        let card = t.card.unwrap();
        assert_eq!(card["watch"], "the order is confirmed with an order number");
        assert!(card["sub"].as_str().unwrap().contains("carry on by myself"));
        // A last step waits for their yes, never for the page.
        let (t, _) = question_turn(&json!({ "question": "Stopped before Pay.", "watch": "paid", "next": { "label": "Pay now", "step": "Press Pay. It pays.", "check": "Paid", "doing": "Paying." } })).unwrap();
        assert!(t.card.unwrap().get("watch").is_none());
        assert_eq!(watch_verdict("{\"shown\": true, \"line\": \"Order Confirmed! Order No HKD-1\"}").as_deref(), Some("Order Confirmed! Order No HKD-1"));
        assert_eq!(watch_verdict("Sure: {\"shown\": true}").as_deref(), Some("it is done"));
        assert!(watch_verdict("{\"shown\": false, \"line\": \"Scan the QR\"}").is_none());
        assert!(watch_verdict("not json").is_none());
        let out = watch_ran_out("the order is confirmed");
        assert!(out.contains("has not changed") && out.contains("asks what happened") && !out.contains("keep"));
    }

    #[test]
    fn only_a_run_jelly_started_may_use_it() {
        assert!(agent_of("not-a-key").is_none());
        let key = lease("agent-1", "Submit the sitemap", Arc::new(AtomicBool::new(false)));
        assert_eq!(agent_of(&key).map(|(a, _)| a), Some("agent-1".into()));
        leases().lock().unwrap().remove(&key);
    }

    #[test]
    fn the_page_reader_is_whole() {
        let js = snapshot_js();
        assert!(!js.contains("__ELEMENTS_MAX__") && !js.contains("__SNAPSHOT_CHARS__") && !js.contains("__ICON_NAME__"));
        assert!(js.contains("picture button") && js.contains("110"));
    }

    #[test]
    fn a_secure_form_card_is_what_the_chat_draws_and_never_holds_the_value() {
        let (t, card) = form_turn("f1", &json!({ "title": "Your card number for the order", "label": "Card number", "field": "card" }), "shop.example").unwrap();
        assert!(card, "a card form arms the paying guard");
        let c = t.card.unwrap();
        assert_eq!((c["kind"].as_str(), c["form_id"].as_str(), c["field"].as_str(), c["site"].as_str(), c["state"].as_str()), (Some("secure_form"), Some("f1"), Some("text"), Some("shop.example"), Some("open")));
        let (t, card) = form_turn("f2", &json!({ "title": "The code they sent you", "label": "Code", "field": "code" }), "").unwrap();
        assert!(!card);
        assert_eq!((t.card.as_ref().unwrap()["field"].as_str(), t.card.as_ref().unwrap()["site"].as_str()), (Some("code"), Some("the page")));
        assert!(form_turn("f3", &json!({ "title": "", "label": "x" }), "").is_none());
        // The value goes only to the run waiting on that form, once.
        let (tx, rx) = mpsc::channel();
        forms().lock().unwrap().insert("agent-form".into(), OpenForm { form_id: "f9".into(), tx });
        assert!(is_waiting("agent-form"));
        assert_eq!(form_submit("agent-form", "other", "4242".into()).err().as_deref(), Some(FORM_CLOSED));
        assert!(form_submit("agent-form", "f9", "4242".into()).is_ok());
        assert!(matches!(rx.recv().unwrap(), FormReply::Value(v) if v == "4242"));
        assert!(!is_waiting("agent-form"));
        assert_eq!(form_submit("agent-form", "f9", "4242".into()).err().as_deref(), Some(FORM_CLOSED));
        // A message in the chat instead tells the run they did not fill it.
        let (tx, rx) = mpsc::channel();
        forms().lock().unwrap().insert("agent-form".into(), OpenForm { form_id: "f10".into(), tx });
        assert!(answer("agent-form", "Use my other card"));
        assert!(matches!(rx.recv().unwrap(), FormReply::Said(s) if s == "Use my other card"));
        for w in [FORM_CLOSED, CARD_IN] {
            assert!(!w.contains('\u{2014}') && !w.contains('\u{2013}'), "{w}");
        }
    }

    #[test]
    fn with_card_details_in_only_typing_goes_through_until_their_yes() {
        assert!(could_pay("browser_click", &json!({ "id": 3 })));
        assert!(could_pay("browser_click_at", &json!({ "x": 1, "y": 2 })));
        assert!(could_pay("browser_keys", &json!({ "key": "Enter" })));
        assert!(could_pay("browser_type", &json!({ "id": 3, "text": "x", "enter": true })));
        assert!(!could_pay("browser_type", &json!({ "id": 3, "text": "x" })));
        assert!(!could_pay("browser_select", &json!({ "id": 3, "option": "Visa" })));
        assert!(!could_pay("browser_keys", &json!({ "text": "1234" })));
        // A run with card details in has its click held back until a yes;
        // another run is not.
        card_in().lock().unwrap().insert("run-pay".into());
        assert!(held_for_paying("run-pay", "browser_click", &json!({ "id": 4 })));
        assert!(!held_for_paying("run-pay", "browser_type", &json!({ "id": 4, "text": "12/29" })));
        assert!(!held_for_paying("run-other", "browser_click", &json!({ "id": 4 })));
        card_in().lock().unwrap().remove("run-pay");
        assert!(!held_for_paying("run-pay", "browser_click", &json!({ "id": 4 })), "after their yes");
    }

    #[test]
    fn pictures_of_the_page_are_kept_by_step_and_read_back_only_by_plain_ids() {
        let dir = std::env::temp_dir().join(format!("jelly-shots-{}", uuid::Uuid::new_v4().simple()));
        assert_eq!(keep_shot(&dir, "k1", b"one"), Some(1));
        assert_eq!(keep_shot(&dir, "k1", b"two"), Some(2));
        assert_eq!(keep_shot(&dir, "k2", b"three"), Some(1));
        use base64::Engine as _;
        assert_eq!(shot_in(&dir, "k1", 2), Some(format!("data:image/jpeg;base64,{}", base64::engine::general_purpose::STANDARD.encode(b"two"))));
        assert!(shot_in(&dir, "k1", 9).is_none());
        assert!(shot_in(&dir, "../k1", 1).is_none(), "never a path from elsewhere");
        assert!(shots_dir("../x").is_none() && shots_dir("a1-b2").is_some());
        for _ in 0..SHOTS_KEPT + 5 {
            keep_shot(&dir, "k3", b"x");
        }
        assert!(std::fs::read_dir(&dir).unwrap().count() <= SHOTS_KEPT, "the oldest go");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn what_an_agent_learns_about_a_site_also_goes_to_the_library() {
        let s = Storage::in_memory_for_tests();
        let a = crate::local_agents::create(&s, "Research", "#36c5f0", "", true);
        let out = learn(&s, &a.id, &json!({ "site": "https://www.shop.example/checkout", "text": "Checkout asks for the postcode first." }));
        assert_eq!(out["ok"], true);
        assert_eq!(site_notes_all(&s), vec![("shop.example".to_string(), "Checkout asks for the postcode first.".to_string())]);
        let learned = crate::agents::learned_by_agents(&s);
        assert_eq!(learned.len(), 1);
        assert_eq!((learned[0].1.as_str(), learned[0].2.as_str()), ("Research (shop.example)", "Checkout asks for the postcode first."));
        // The same line again is kept once.
        learn(&s, &a.id, &json!({ "site": "shop.example", "text": "Checkout asks for the postcode first." }));
        assert_eq!(crate::agents::learned_by_agents(&s).len(), 1);
    }

    /// The page reader and every action against a real Chrome, on a
    /// profile of its own in a temporary folder (never the agents' profile
    /// with the person's sign-ins). Run by hand:
    /// `cargo test --lib local_browser::tests::live -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn live_reading_and_acting_on_a_real_page() {
        let bin = crate::agent_browser::chrome_binary().expect("Chrome is installed");
        let dir = std::env::temp_dir().join(format!("jelly-browser-check-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut child = std::process::Command::new(&bin)
            .args(["--headless", "--window-size=1200,800", "--remote-debugging-port=0", "--no-first-run", "--no-default-browser-check", &format!("--user-data-dir={}", dir.display()), "about:blank"])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let port_file = dir.join("DevToolsActivePort");
        let started = Instant::now();
        while !port_file.exists() && started.elapsed() < Duration::from_secs(20) {
            std::thread::sleep(Duration::from_millis(100));
        }
        let text = std::fs::read_to_string(&port_file).expect("Chrome said its port");
        let mut lines = text.lines();
        let ws = format!("ws://127.0.0.1:{}{}", lines.next().unwrap(), lines.next().unwrap());
        let page_html = "<html><body><h1>Add a property</h1><label for=d>Domain</label><input id=d><select id=k><option>URL prefix</option><option>Domain</option></select><button onclick=\"document.getElementById('out').textContent='Verified '+document.getElementById('d').value\">Verify</button><p id=out>Not yet</p><input name=card value='4111 1111 1111 1111'><p>Card on file 4242 4242 4242 4242</p></body></html>";
        let got = tauri::async_runtime::block_on(async {
            let mut cdp = OwnCdp::open(&ws).await.unwrap();
            let made = cdp.call("Target.createTarget", json!({ "url": "about:blank" }), None).await.unwrap();
            let target = made["targetId"].as_str().unwrap().to_string();
            let mut page = Page::attach(&ws, &target).await.unwrap();
            page.goto(&format!("data:text/html,{}", page_html.replace('#', "%23"))).await.unwrap();
            let snap = page.snapshot().await.unwrap();
            let shown = render(&snap);
            let id = |words: &str, tag: &str| snap.elements.iter().find(|e| e.tag.starts_with(tag) && (words.is_empty() || e.text.contains(words))).map(|e| e.id).unwrap_or_else(|| panic!("no {tag} {words} in {shown}"));
            let (domain, kind, verify) = (id("Domain", "input"), id("", "select"), id("Verify", "button"));
            page.type_text(domain, "smartjelly.ai").await.unwrap();
            let chose = page.select(kind, "domain").await.unwrap();
            page.click(verify).await.unwrap();
            let after = page.snapshot().await.unwrap();
            let all = page.read_all().await.unwrap();
            page.scroll(true).await.unwrap();
            let shot = page.screenshot().await.unwrap();
            page.close().await;
            (shown, chose, render(&after), all, shot.len())
        });
        let _ = child.kill();
        let _ = child.wait();
        let _ = std::fs::remove_dir_all(&dir);
        let (shown, chose, after, all, shot) = got;
        println!("{shown}\n---\n{after}");
        assert!(shown.contains("Add a property") && shown.contains("input[text] \"Domain\""), "{shown}");
        assert!(!shown.contains("4242 4242") && !shown.contains("4111 1111") && shown.contains("[card]"), "card numbers left the page: {shown}");
        assert_eq!(chose, "Domain");
        assert!(after.contains("Verified smartjelly.ai"), "the click and the typing reached the page: {after}");
        assert!(all.contains("Verified smartjelly.ai") && !all.contains("4242 4242"));
        assert!(shot > 1_000, "a picture was taken");
    }
}
