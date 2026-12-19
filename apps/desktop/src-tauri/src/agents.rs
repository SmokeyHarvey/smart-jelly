//! Agents with computers, the Mac's half. An agent is a named chat with a brief and its
//! own cloud computer; this side seals what goes up (the brief, library
//! texts and links, files), unseals what comes down (the turns), and keeps
//! a local mirror so the chat opens instantly.
//!
//! Everything sealed uses the line's data key (`line.rs`): the Worker only
//! ever holds ciphertext of the brief, the turns and the library, and the
//! wrapped key it opens in memory to run a job.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Manager};

use crate::line::{data_key, seal, unseal};
use crate::storage::Storage;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Agent {
    pub id: String,
    pub name: String,
    pub mark: String,
    pub may_google: bool,
    pub may_inbox: bool,
    pub may_card: bool,
    pub may_memory: bool,
    pub agent_email: Option<String>,
    pub state: String,
    pub last_line: Option<String>,
    pub last_at: Option<String>,
    pub created_at: String,
    pub updated_at: String,
    /// Opened here from the sealed blob; empty when the key is missing.
    pub brief: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct AgentTurn {
    pub id: String,
    pub role: String,
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chips: Option<Vec<Chip>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub card: Option<serde_json::Value>,
    /// A picture of the page: `{task_id, step}`, fetched by `agent_shot`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image: Option<serde_json::Value>,
    /// A progress line from the browser (the step list).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub step: Option<bool>,
    /// A list job's mark on a step line: ok, warn, now.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mark: Option<String>,
    /// The agent's first line while it thinks (2026-10-15): not its answer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ack: Option<bool>,
    pub at: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Chip {
    pub label: String,
    pub value: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct LibraryItem {
    pub id: String,
    pub kind: String,
    pub name: String,
    pub mime: Option<String>,
    pub bytes: Option<i64>,
    pub text: Option<String>,
    pub url: Option<String>,
    pub at: String,
    /// A file the agent kept itself (an image it made or found, a job's
    /// download): where it came from and what it was for (2026-10-29).
    #[serde(default)]
    pub about: Option<serde_json::Value>,
}

/// A task the default agent gave on to another agent, as the server kept
/// it: who has it now, the one line on why, and the start of the message it
/// was answering (so the loop it was for can be told).
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct Handoff {
    pub to_id: String,
    pub to_name: String,
    #[serde(default)]
    pub why: String,
    #[serde(default)]
    pub asked: String,
    #[serde(default)]
    pub made: bool,
    pub at: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct AgentStatus {
    pub agent: Agent,
    pub task: Option<serde_json::Value>,
    pub logins: Vec<crate::line::Login>,
    pub tasks: Vec<serde_json::Value>,
    /// Its own skills it read in its chat, each `{id, title, version, at}`,
    /// for the Dream page (2026-11-25); empty from an older server.
    #[serde(default)]
    pub skills_read: Vec<serde_json::Value>,
    /// Tasks the default agent gave on to other agents, oldest first; empty
    /// for any other agent and from an older server.
    #[serde(default)]
    pub handoffs: Vec<Handoff>,
}

#[derive(Deserialize)]
struct WireAgent {
    id: String,
    name: String,
    mark: String,
    may_google: bool,
    may_inbox: bool,
    may_card: bool,
    may_memory: bool,
    agent_email: Option<String>,
    state: String,
    last_line: Option<String>,
    last_at: Option<String>,
    created_at: String,
    updated_at: String,
    brief_blob: Option<String>,
    /// The person's default agent, "Jelly"; absent from an older server.
    #[serde(default)]
    is_default: bool,
}

/// Once per run: the Mac hands its sealing key (wrapped) to the Worker so
/// agents can run without a phone linked, then opens the socket so agents
/// can ask this Mac's memory. Harmless to repeat; the Worker keeps one.
static KEY_SENT: AtomicBool = AtomicBool::new(false);

pub(crate) async fn ensure_key(app: &AppHandle) -> Result<(), String> {
    if KEY_SENT.load(Ordering::SeqCst) {
        return Ok(());
    }
    let Some(token) = crate::backend::session_token() else {
        return Err(crate::own_ai::or_account("Sign in first.").into());
    };
    let Some(public) = crate::line::wrap_public() else {
        return Err("Agents are not set up for this build yet.".into());
    };
    let key = data_key()?;
    let body = serde_json::json!({ "wrapped_key": crate::line::wrap(&key, &public), "app_version": app.package_info().version.to_string() });
    let res = client().post(format!("{}/key", base())).bearer_auth(token).json(&body).send().await.map_err(net_err)?;
    if !res.status().is_success() {
        return Err(err_of(res).await);
    }
    KEY_SENT.store(true, Ordering::SeqCst);
    println!("[agents] sealing key handed over");
    crate::line::start(app.clone());
    Ok(())
}

fn base() -> String {
    format!("{}/v1/agents", crate::backend::proxy_base_public())
}

fn client() -> reqwest::Client {
    reqwest::Client::builder().timeout(std::time::Duration::from_secs(60)).build().unwrap_or_default()
}

/// A message to an agent waits longer: a busy agent thinks several times
/// before it answers (live 2026-10-15: a minute ran out mid-thought).
fn slow_client() -> reqwest::Client {
    reqwest::Client::builder().timeout(std::time::Duration::from_secs(150)).build().unwrap_or_default()
}

/// What a person sees when the server could not be reached: a plain line.
/// The details (addresses, the library's words) go to the log only:
/// people are never shown them.
pub fn net_err(e: reqwest::Error) -> String {
    println!("[agents] request failed: {e}");
    if e.is_timeout() {
        "Still working on it; the reply will show here when it is ready.".into()
    } else {
        "Smart Jelly couldn't reach its server just now. Try again in a moment.".into()
    }
}

/// What a person sees when the server said no: the words we wrote for
/// people (a 4xx with an error message), else a plain line; never a status
/// code or an internal message.
async fn err_of(res: reqwest::Response) -> String {
    let status = res.status();
    let text = res.text().await.unwrap_or_default();
    let said = serde_json::from_str::<serde_json::Value>(&text).ok().and_then(|v| v.get("error").and_then(|e| e.as_str()).map(str::to_string));
    println!("[agents] server answered {status}: {}", text.chars().take(300).collect::<String>());
    // The month's agent tasks are used up: the same
    // sheet as every other allowance, not only a line in the sidebar.
    if status.as_u16() == 429 {
        crate::backend::note_limit_body(&text);
    }
    match said {
        Some(m) if status.is_client_error() && !m.contains("://") && !m.to_lowercase().contains("supabase") => m,
        _ => "Something went wrong on our side. Try again in a moment.".into(),
    }
}

fn open_agent(w: WireAgent, key: Option<&[u8; 32]>) -> Agent {
    let brief = match (key, w.brief_blob.as_deref()) {
        (Some(k), Some(b)) => unseal(k, b).and_then(|v| v.get("brief").and_then(|s| s.as_str()).map(str::to_string)).unwrap_or_default(),
        _ => String::new(),
    };
    Agent {
        id: w.id, name: w.name, mark: w.mark, may_google: w.may_google, may_inbox: w.may_inbox, may_card: w.may_card, may_memory: w.may_memory,
        agent_email: w.agent_email, state: w.state, last_line: w.last_line, last_at: w.last_at, created_at: w.created_at, updated_at: w.updated_at, brief,
    }
}

const TURNS_KEEP: usize = 400;

fn turns_key(id: &str) -> String {
    format!("agent_turns_{id}")
}

fn load_turns(storage: &Storage, id: &str) -> Vec<AgentTurn> {
    serde_json::from_str(&storage.get_string_setting(&turns_key(id), "[]")).unwrap_or_default()
}

/// The chat kept on this Mac, for Ask Jelly's `agent_history`.
pub(crate) fn kept_turns(storage: &Storage, id: &str) -> Vec<AgentTurn> {
    load_turns(storage, id)
}

pub(crate) fn save_turns(storage: &Storage, id: &str, turns: &[AgentTurn]) {
    let start = turns.len().saturating_sub(TURNS_KEEP);
    storage.set_string_setting(&turns_key(id), &serde_json::to_string(&turns[start..]).unwrap_or_else(|_| "[]".into()));
}

/// Changes a coding job's card in the chat kept on this Mac, for an agent
/// the server no longer has (coding.rs `act_here`).
pub(crate) fn change_kept_card(app: &AppHandle, id: &str, job_id: &str, change: impl Fn(&mut serde_json::Value)) {
    let storage = app.state::<Storage>();
    let mut turns = load_turns(&storage, id);
    for card in turns.iter_mut().filter_map(|t| t.card.as_mut()) {
        if card.get("kind").and_then(|k| k.as_str()) == Some("coding") && card.get("job_id").and_then(|j| j.as_str()) == Some(job_id) {
            change(card);
        }
    }
    save_turns(&storage, id, &turns);
    let _ = app.emit("agent-turns-changed", id);
}

pub(crate) fn merge_turns(storage: &Storage, id: &str, incoming: Vec<AgentTurn>) -> Vec<AgentTurn> {
    let mut have = load_turns(storage, id);
    // A turn sent again replaces the copy we have (a secure form's card
    // turning Submitted).
    for t in incoming {
        // The server's copy of a message the reader sent replaces the one
        // kept on this Mac while it was going out (2026-10-20: every
        // message showed twice -- the local copy and the server's had
        // different ids). Same words, sent within two minutes: one message.
        if t.role == "user" {
            let near = |a: &str, b: &str| match (chrono::DateTime::parse_from_rfc3339(a), chrono::DateTime::parse_from_rfc3339(b)) {
                (Ok(x), Ok(y)) => (x - y).num_seconds().abs() <= 120,
                _ => false,
            };
            have.retain(|h| !(h.role == "user" && h.id != t.id && h.text.trim() == t.text.trim() && near(&h.at, &t.at)));
        }
        match have.iter_mut().find(|h| h.id == t.id) {
            Some(h) => *h = t,
            None => have.push(t),
        }
    }
    have.sort_by(|a, b| a.at.cmp(&b.at));
    save_turns(storage, id, &have);
    have
}

/// The sidebar's list.
#[tauri::command]
pub async fn agents_list(app: AppHandle) -> Result<Vec<Agent>, String> {
    // No account: the agents on this computer (`local_agents.rs`).
    if crate::own_ai::server_off() {
        return Ok(local_list(&app.state::<Storage>()));
    }
    let Some(token) = crate::backend::session_token() else {
        return Ok(Vec::new());
    };
    if let Err(e) = ensure_key(&app).await {
        println!("[agents] key hand-over: {e}");
    }
    let res = client().get(base()).bearer_auth(token).send().await.map_err(net_err)?;
    if !res.status().is_success() {
        return Err(err_of(res).await);
    }
    #[derive(Deserialize)]
    struct Body {
        agents: Vec<WireAgent>,
    }
    let body: Body = res.json().await.map_err(|e| format!("could not read the server's answer: {e}"))?;
    let key = data_key().ok();
    let default_id = note_default(&body.agents);
    let list: Vec<Agent> = body
        .agents
        .into_iter()
        .map(|w| {
            let mut a = open_agent(w, key.as_ref());
            crate::coding::with_coding(&mut a);
            a
        })
        .collect();
    let list = default_first(list, default_id.as_deref());
    // Kept for the roster every Ask Jelly answer reads (agent_context.rs).
    crate::agent_context::remember(&list);
    keep_last(&list);
    Ok(list)
}

/// The agents on this computer, kept as a fetched list is, the default one
/// marked.
fn local_list(storage: &Storage) -> Vec<Agent> {
    let list: Vec<Agent> = crate::local_agents::list(storage)
        .into_iter()
        .map(|mut a| {
            crate::coding::with_coding(&mut a);
            a
        })
        .collect();
    *DEFAULT_AGENT.lock().unwrap() = crate::local_agents::default_id(storage);
    crate::agent_context::remember(&list);
    keep_last(&list);
    list
}

/// The agents as last fetched, for screens that must not wait on the relay
/// (the Working and Ready columns took time to load). Written on every fetch.
static LAST_AGENTS: std::sync::Mutex<Option<Vec<Agent>>> = std::sync::Mutex::new(None);

fn keep_last(list: &[Agent]) {
    *LAST_AGENTS.lock().unwrap() = Some(list.to_vec());
}

/// The last fetched list; None until the first fetch since launch.
pub fn last_agents() -> Option<Vec<Agent>> {
    LAST_AGENTS.lock().unwrap().clone()
}

/// The default agent, "Jelly": chief of staff for the person's agents,
/// which can also start the others.
/// The server marks it on its row, since it can be renamed; its id is kept
/// here from every fetch of the list.
static DEFAULT_AGENT: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

fn note_default(wire: &[WireAgent]) -> Option<String> {
    let id = wire.iter().find(|w| w.is_default).map(|w| w.id.clone());
    *DEFAULT_AGENT.lock().unwrap() = id.clone();
    id
}

/// The default agent's id, as the server last marked it; None before the
/// first list, or when the account has none yet.
pub fn default_agent_id() -> Option<String> {
    DEFAULT_AGENT.lock().unwrap().clone()
}

/// The same, for the screens: they list it first and draw it with the logo.
#[tauri::command]
pub fn agent_default_id() -> Option<String> {
    default_agent_id()
}

/// The default agent in a list. Pure, for the tests.
pub fn default_of<'a>(agents: &'a [Agent], default_id: Option<&str>) -> Option<&'a Agent> {
    let id = default_id?;
    agents.iter().find(|a| a.id == id)
}

/// The list with the default agent first, the rest as they were. Pure,
/// for the tests.
pub fn default_first(mut list: Vec<Agent>, default_id: Option<&str>) -> Vec<Agent> {
    if let Some(i) = default_id.and_then(|id| list.iter().position(|a| a.id == id)) {
        let a = list.remove(i);
        list.insert(0, a);
    }
    list
}

/// The agents that take one of the plan's places: all but the default
/// one. Pure, for the tests.
pub fn counted<'a>(agents: &'a [Agent], default_id: Option<&str>) -> Vec<&'a Agent> {
    agents.iter().filter(|a| default_id != Some(a.id.as_str())).collect()
}

/// Whether two lists differ in what a loop's state is read from: which
/// agents there are, their names and what they are doing. A new chat line
/// alone is no change here. Pure, for the tests.
pub fn same_for_loops(a: &[Agent], b: &[Agent]) -> bool {
    let key = |l: &[Agent]| {
        let mut v: Vec<(String, String, String)> = l.iter().map(|x| (x.id.clone(), x.name.clone(), x.state.clone())).collect();
        v.sort();
        v
    };
    key(a) == key(b)
}

/// New agent: the brief is sealed here before it goes up.
#[tauri::command]
pub async fn agent_create(app: AppHandle, name: String, mark: String, brief: String, may_google: bool, may_inbox: bool, may_card: bool, may_memory: bool) -> Result<Agent, String> {
    if crate::own_ai::server_off() {
        return Ok(crate::local_agents::create(&app.state::<Storage>(), &name, &mark, &brief, may_memory));
    }
    let Some(token) = crate::backend::session_token() else {
        return Err(crate::own_ai::or_account("Sign in first.").into());
    };
    ensure_key(&app).await?;
    let key = data_key()?;
    let body = serde_json::json!({
        "name": name.trim(), "mark": mark, "brief_blob": seal(&key, &serde_json::json!({ "brief": brief.trim() })),
        "may_google": may_google, "may_inbox": may_inbox, "may_card": may_card, "may_memory": may_memory,
    });
    let res = client().post(base()).bearer_auth(token).json(&body).send().await.map_err(net_err)?;
    if !res.status().is_success() {
        return Err(err_of(res).await);
    }
    let w: WireAgent = res.json().await.map_err(|e| format!("could not read the server's answer: {e}"))?;
    Ok(open_agent(w, Some(&key)))
}

#[tauri::command]
pub async fn agent_update(id: String, name: Option<String>, mark: Option<String>, brief: Option<String>, may_google: Option<bool>, may_inbox: Option<bool>, may_card: Option<bool>, may_memory: Option<bool>) -> Result<Agent, String> {
    if crate::own_ai::server_off() {
        let app = APP.get().ok_or(crate::own_ai::NEEDS_ACCOUNT)?;
        let a = crate::local_agents::update(&app.state::<Storage>(), &id, name, mark, brief, may_google, may_inbox, may_card, may_memory)?;
        let _ = app.emit("agents-changed", ());
        return Ok(a);
    }
    let Some(token) = crate::backend::session_token() else {
        return Err(crate::own_ai::or_account("Sign in first.").into());
    };
    let key = data_key()?;
    let mut body = serde_json::Map::new();
    if let Some(n) = name {
        body.insert("name".into(), serde_json::json!(n.trim()));
    }
    if let Some(m) = mark {
        body.insert("mark".into(), serde_json::json!(m));
    }
    if let Some(b) = brief {
        body.insert("brief_blob".into(), serde_json::json!(seal(&key, &serde_json::json!({ "brief": b.trim() }))));
    }
    for (k, v) in [("may_google", may_google), ("may_inbox", may_inbox), ("may_card", may_card), ("may_memory", may_memory)] {
        if let Some(v) = v {
            body.insert(k.into(), serde_json::json!(v));
        }
    }
    let res = client().patch(format!("{}/{id}", base())).bearer_auth(token).json(&body).send().await.map_err(net_err)?;
    if !res.status().is_success() {
        return Err(err_of(res).await);
    }
    let w: WireAgent = res.json().await.map_err(|e| format!("could not read the server's answer: {e}"))?;
    Ok(open_agent(w, Some(&key)))
}

/// Forget: every row of the agent on the line, and the mirror here.
#[tauri::command]
pub async fn agent_forget(app: AppHandle, id: String) -> Result<(), String> {
    if crate::own_ai::server_off() {
        crate::local_agents::forget(&app.state::<Storage>(), &id)?;
        let _ = app.emit("agents-changed", ());
        return Ok(());
    }
    let Some(token) = crate::backend::session_token() else {
        return Err(crate::own_ai::or_account("Sign in first.").into());
    };
    let res = client().delete(format!("{}/{id}", base())).bearer_auth(token).send().await.map_err(net_err)?;
    if !res.status().is_success() {
        return Err(err_of(res).await);
    }
    app.state::<Storage>().set_string_setting(&turns_key(&id), "[]");
    crate::agent_browser::forget(&id).await;
    let _ = app.emit("agents-changed", ());
    Ok(())
}

/// A message to the agent. The reply turns come back at once and are
/// kept in the mirror; later turns (while a job runs) arrive by frame.
#[tauri::command]
pub async fn agent_send(app: AppHandle, id: String, text: String) -> Result<Vec<AgentTurn>, String> {
    send_to_agent(app, id, text, None).await
}

/// Dream's hand-over of an open loop: the same message, with the loop's
/// context pack.
pub async fn agent_send_for_loop(app: AppHandle, id: String, text: String, loop_id: String) -> Result<Vec<AgentTurn>, String> {
    send_to_agent(app, id, text, Some(loop_id)).await
}

/// Whether a message hands over work, so it carries a context pack: a reply
/// on a chip or a short word ("yes", "stop") does not.
fn hands_over_work(text: &str) -> bool {
    let t = text.trim();
    !t.starts_with("__") && t.split_whitespace().count() > 6
}

async fn send_to_agent(app: AppHandle, id: String, text: String, loop_id: Option<String>) -> Result<Vec<AgentTurn>, String> {
    // The person's word on a cut (its chips) is video
    // memory: "Yes, export" confirms the cut's way, a change says what to
    // do differently next time (procedural.rs V items).
    {
        let t = text.trim();
        if t.starts_with("Yes, export") || t.starts_with("Change ") || t.starts_with("Change:") || t.starts_with("Captions ") || t.starts_with("Faster cuts") {
            use tauri::Manager;
            let storage = app.state::<Storage>();
            let _ = storage.add_instruction("video", &format!("{} {}", crate::edits::OWN_WORDS, t.chars().take(240).collect::<String>()));
        }
    }
    // No account: done on this computer, on the person's own AI. A refusal
    // tells the open chat to read again, so the line shown while it was
    // sent does not stay as if it had gone.
    if crate::own_ai::server_off() {
        let sent = crate::local_agents::send(&app, &id, &text, loop_id);
        if sent.is_err() {
            let _ = app.emit("agent-turns-changed", &id);
        }
        return sent;
    }
    let Some(token) = crate::backend::session_token() else {
        return Err(crate::own_ai::or_account("Sign in first.").into());
    };
    ensure_key(&app).await?;
    let storage = app.state::<Storage>();
    let mine = AgentTurn { id: uuid::Uuid::new_v4().to_string(), role: "user".into(), text: text.trim().to_string(), chips: None, card: None, image: None, step: None, mark: None, ack: None, at: chrono::Utc::now().to_rfc3339() };
    let mine_id = mine.id.clone();
    merge_turns(&storage, &id, vec![mine]);
    // Their own message (not Dream's hand-over): a standing rule in it
    // becomes how they work for every path.
    if loop_id.is_none() {
        crate::work_lessons::learn_soon(&app, &id, &text);
    }
    // What Jelly knows for this work goes with it.
    let context = if loop_id.is_some() || hands_over_work(&text) {
        let (a, work, lid, aid) = (app.clone(), text.trim().to_string(), loop_id.clone(), id.clone());
        tauri::async_runtime::spawn_blocking(move || {
            crate::pack::build(&a.state::<Storage>(), &crate::pack::Handover { work: work.clone(), said: if lid.is_some() { String::new() } else { work }, loop_id: lid, agent_id: Some(aid) }, crate::pack::CAP)
        })
        .await
        .unwrap_or_default()
    } else {
        String::new()
    };
    // A message that did not go is not left in the chat as if it had (say
    // it is sent only once it is). A reply that is only slow
    // keeps it: the server has the message.
    let not_sent = |storage: &Storage| {
        let mut have = load_turns(storage, &id);
        have.retain(|t| t.id != mine_id);
        save_turns(storage, &id, &have);
        let _ = app.emit("agent-turns-changed", &id);
    };
    let res = match slow_client().post(format!("{}/{id}/message", base())).bearer_auth(token).json(&serde_json::json!({ "text": text.trim(), "context": context })).send().await {
        Ok(r) => r,
        Err(e) => {
            if !e.is_timeout() {
                not_sent(&storage);
            }
            return Err(net_err(e));
        }
    };
    if !res.status().is_success() {
        not_sent(&storage);
        return Err(err_of(res).await);
    }
    #[derive(Deserialize)]
    struct Body {
        turns: Vec<AgentTurn>,
    }
    let body: Body = res.json().await.map_err(|e| format!("could not read the server's answer: {e}"))?;
    let all = merge_turns(&storage, &id, body.turns);
    let _ = app.emit("agent-turns-changed", &id);
    // Its name is looked up on the linking thread: fetching the list here
    // would block this async command.
    link_to_loop(&app, &id, "", &text);
    Ok(all)
}

/// The chat as this Mac last saw it, without going to the server: shown
/// the moment an agent is opened (live 2026-10-14: a few seconds of empty
/// chat on every switch while `agent_turns` went to the server first).
#[tauri::command(async)]
pub fn agent_turns_cached(app: AppHandle, id: String) -> Vec<AgentTurn> {
    load_turns(&app.state::<Storage>(), &id)
}

/// The chat, oldest first: the mirror, refreshed from the line.
#[tauri::command]
pub async fn agent_turns(app: AppHandle, id: String) -> Result<Vec<AgentTurn>, String> {
    let storage = app.state::<Storage>();
    let have = load_turns(&storage, &id);
    let Some(token) = crate::backend::session_token() else {
        return Ok(have);
    };
    let Ok(key) = data_key() else {
        return Ok(have);
    };
    let since = have.last().map(|t| t.at.clone());
    let mut url = format!("{}/{id}/turns", base());
    if let Some(s) = since.as_deref() {
        url.push_str(&format!("?since={}", crate::line::urlencode_public(s)));
    }
    let Ok(res) = client().get(url).bearer_auth(token).send().await else {
        return Ok(have);
    };
    if !res.status().is_success() {
        return Ok(have);
    }
    #[derive(Deserialize)]
    struct Row {
        id: String,
        role: String,
        blob: String,
        at: String,
    }
    #[derive(Deserialize)]
    struct Body {
        turns: Vec<Row>,
    }
    let Ok(body) = res.json::<Body>().await else {
        return Ok(have);
    };
    let mut fresh = Vec::new();
    for r in body.turns {
        let Some(v) = unseal(&key, &r.blob) else { continue };
        fresh.push(AgentTurn {
            id: r.id,
            role: r.role,
            text: v.get("text").and_then(|t| t.as_str()).unwrap_or("").to_string(),
            chips: v.get("chips").and_then(|c| serde_json::from_value(c.clone()).ok()),
            card: v.get("card").cloned().filter(|c| !c.is_null()),
            image: v.get("image").cloned().filter(|c| !c.is_null()),
            step: v.get("step").and_then(|c| c.as_bool()),
            mark: v.get("mark").and_then(|c| c.as_str()).filter(|m| matches!(*m, "ok" | "warn" | "now")).map(str::to_string),
            ack: v.get("ack").and_then(|c| c.as_bool()),
            at: r.at,
        });
    }
    Ok(merge_turns(&storage, &id, fresh))
}

/// A new agent's first message: what it could take on, from
/// memory. Once per agent; later calls bring nothing.
#[tauri::command]
pub async fn agent_hello(app: AppHandle, id: String) -> Result<Vec<AgentTurn>, String> {
    if crate::own_ai::server_off() {
        let all = crate::local_agents::hello(&app.state::<Storage>(), &id)?;
        let _ = app.emit("agent-turns-changed", &id);
        return Ok(all);
    }
    let Some(token) = crate::backend::session_token() else {
        return Err(crate::own_ai::or_account("Sign in first.").into());
    };
    ensure_key(&app).await?;
    let res = client().post(format!("{}/{id}/hello", base())).bearer_auth(token).json(&serde_json::json!({})).send().await.map_err(net_err)?;
    if !res.status().is_success() {
        return Err(err_of(res).await);
    }
    #[derive(Deserialize)]
    struct Body {
        turns: Vec<AgentTurn>,
    }
    let body: Body = res.json().await.map_err(|e| format!("could not read the server's answer: {e}"))?;
    let storage = app.state::<Storage>();
    let all = merge_turns(&storage, &id, body.turns);
    let _ = app.emit("agent-turns-changed", &id);
    Ok(all)
}

/// A secure form's value: sent once to the line, which types it
/// straight into the page. Never kept here, never logged.
#[tauri::command]
pub async fn agent_form_submit(app: AppHandle, id: String, form_id: String, value: String) -> Result<(), String> {
    // No account: straight to the run on this computer that waits on the
    // form, which types it into the page (local_browser.rs).
    if crate::own_ai::server_off() {
        crate::local_browser::form_submit(&id, &form_id, value)?;
    } else {
        post_simple(&id, "form", serde_json::json!({ "form_id": form_id, "value": value })).await?;
    }
    // The card reads Submitted at once; the line's own copy follows by frame.
    let storage = app.state::<Storage>();
    let mut have = load_turns(&storage, &id);
    for t in have.iter_mut() {
        if let Some(card) = t.card.as_mut() {
            if card.get("form_id").and_then(|v| v.as_str()) == Some(form_id.as_str()) {
                card["state"] = serde_json::json!("submitted");
            }
        }
    }
    save_turns(&storage, &id, &have);
    let _ = app.emit("agent-turns-changed", &id);
    Ok(())
}

/// A picture of the page at a step, as a data URL for the chat.
#[tauri::command]
pub async fn agent_shot(id: String, task: String, step: u32) -> Result<Option<String>, String> {
    // No account: the pictures its browser kept on this computer.
    if crate::own_ai::server_off() {
        return Ok(crate::local_browser::shot(&id, &task, step));
    }
    let Some(token) = crate::backend::session_token() else {
        return Ok(None);
    };
    let url = format!("{}/{id}/shot?task={}&step={step}", base(), crate::line::urlencode_public(&task));
    let res = client().get(url).bearer_auth(token).send().await.map_err(net_err)?;
    if !res.status().is_success() {
        return Ok(None);
    }
    let bytes = res.bytes().await.map_err(|e| e.to_string())?;
    use base64::Engine as _;
    Ok(Some(format!("data:image/jpeg;base64,{}", base64::engine::general_purpose::STANDARD.encode(&bytes))))
}

#[tauri::command]
pub async fn agent_status(id: String) -> Result<AgentStatus, String> {
    if crate::own_ai::server_off() {
        let app = APP.get().ok_or(crate::own_ai::NEEDS_ACCOUNT)?;
        return crate::local_agents::status(&app.state::<Storage>(), &id);
    }
    let Some(token) = crate::backend::session_token() else {
        return Err(crate::own_ai::or_account("Sign in first.").into());
    };
    let res = client().get(format!("{}/{id}/status", base())).bearer_auth(token).send().await.map_err(net_err)?;
    if !res.status().is_success() {
        return Err(err_of(res).await);
    }
    #[derive(Deserialize)]
    struct Body {
        agent: WireAgent,
        task: Option<serde_json::Value>,
        logins: Vec<crate::line::Login>,
        tasks: Vec<serde_json::Value>,
        #[serde(default)]
        skills_read: Vec<serde_json::Value>,
        #[serde(default)]
        handoffs: Vec<Handoff>,
    }
    let body: Body = res.json().await.map_err(|e| format!("could not read the server's answer: {e}"))?;
    let key = data_key().ok();
    Ok(AgentStatus { agent: open_agent(body.agent, key.as_ref()), task: body.task.filter(|t| !t.is_null()), logins: body.logins, tasks: body.tasks, skills_read: body.skills_read, handoffs: body.handoffs })
}

async fn post_simple(id: &str, what: &str, body: serde_json::Value) -> Result<serde_json::Value, String> {
    let Some(token) = crate::backend::session_token() else {
        return Err(crate::own_ai::or_account("Sign in first.").into());
    };
    let res = client().post(format!("{}/{id}/{what}", base())).bearer_auth(token).json(&body).send().await.map_err(net_err)?;
    if !res.status().is_success() {
        return Err(err_of(res).await);
    }
    res.json().await.map_err(|e| e.to_string())
}

/// Stop, then read the job back: the frame that says it ended can be
/// lost while the socket is down, and the panel kept showing a browser
/// that was gone (live 2026-10-14).
#[tauri::command]
pub async fn agent_stop_job(app: AppHandle, id: String) -> Result<(), String> {
    if crate::own_ai::server_off() {
        crate::local_agents::stop(&app.state::<Storage>(), &id);
        let _ = app.emit("agents-changed", ());
        return Ok(());
    }
    post_simple(&id, "stop", serde_json::json!({})).await?;
    refresh_task(&app, &id).await;
    Ok(())
}

/// The job as the line has it now, into the mirror and to the open chat.
async fn refresh_task(app: &AppHandle, id: &str) {
    let Ok(st) = agent_status(id.to_string()).await else { return };
    let task = st.task.clone().map(|t| serde_json::to_value(t).unwrap_or(serde_json::Value::Null)).unwrap_or(serde_json::Value::Null);
    app.state::<Storage>().set_string_setting(&format!("agent_task_{id}"), &task.to_string());
    let _ = app.emit("agent-changed", serde_json::json!({ "id": id, "task": task }));
}

/// The open chat asks for this while a job runs, so a lost frame cannot
/// leave it believing in a job that ended.
#[tauri::command]
pub async fn agent_refresh_task(app: AppHandle, id: String) {
    refresh_task(&app, &id).await;
}

#[tauri::command]
pub async fn agent_pause(id: String) -> Result<(), String> {
    // No account: paused here; its routines and news wait (local_routines.rs).
    if crate::own_ai::server_off() {
        crate::local_routines::pause(APP.get().ok_or(crate::own_ai::NEEDS_ACCOUNT)?, &id);
        return Ok(());
    }
    post_simple(&id, "pause", serde_json::json!({})).await.map(|_| ())
}

#[tauri::command]
pub async fn agent_resume(id: String) -> Result<(), String> {
    if crate::own_ai::server_off() {
        crate::local_routines::resume(APP.get().ok_or(crate::own_ai::NEEDS_ACCOUNT)?, &id);
        return Ok(());
    }
    post_simple(&id, "resume", serde_json::json!({})).await.map(|_| ())
}

/// Take control: the loop pauses and the live view is yours.
/// Returns the live view URL for the panel.
#[tauri::command]
pub async fn agent_take_control(id: String) -> Result<LiveView, String> {
    if crate::own_ai::server_off() {
        let app = APP.get().ok_or(crate::own_ai::NEEDS_ACCOUNT)?;
        let target = crate::local_browser::take_control(app, &id).ok_or("Its browser is not open. Tell it what to do first.")?;
        return Ok(LiveView { url: String::new(), session: Some(target), place: "mac".into() });
    }
    let v = post_simple(&id, "control", serde_json::json!({})).await?;
    live_view(&v).ok_or_else(|| "no live view".into())
}

/// A live view and the browser it belongs to. The URL can differ call to
/// call for the same browser, so the panel swaps its frame only when
/// `session` changes (2026-10-13: the view reloaded on every poll).
#[derive(Serialize)]
pub struct LiveView {
    url: String,
    session: Option<String>,
    /// "mac": the agent's Chrome on this Mac, shown from here
    /// (agent_browser.rs); "cloud": the url is the company's live view.
    #[serde(rename = "where")]
    place: String,
}

fn live_view(v: &serde_json::Value) -> Option<LiveView> {
    let url = v.get("url").and_then(|u| u.as_str())?.to_string();
    let session = v.get("session").and_then(|u| u.as_str()).map(str::to_string);
    let place = v.get("where").and_then(|u| u.as_str()).unwrap_or("cloud").to_string();
    Some(LiveView { url, session, place })
}

#[tauri::command]
pub async fn agent_hand_back(id: String, said: Option<String>) -> Result<(), String> {
    if crate::own_ai::server_off() {
        let app = APP.get().ok_or(crate::own_ai::NEEDS_ACCOUNT)?;
        crate::local_browser::hand_back(app, &id, said.map(|s| s.trim().to_string()).filter(|s| !s.is_empty()));
        return Ok(());
    }
    post_simple(&id, "handback", serde_json::json!({ "said": said })).await.map(|_| ())
}

/// The live view for Watching (the panel's Computer tab).
#[tauri::command]
pub async fn agent_watch_url(id: String) -> Result<Option<LiveView>, String> {
    // No account: the agent's tab in the agents' browser on this computer.
    if crate::own_ai::server_off() {
        return Ok(crate::agent_browser::tab_target(&id).map(|t| LiveView { url: String::new(), session: Some(t), place: "mac".into() }));
    }
    let Some(token) = crate::backend::session_token() else {
        return Ok(None);
    };
    let res = client().get(format!("{}/{id}/watch", base())).bearer_auth(token).send().await.map_err(net_err)?;
    if !res.status().is_success() {
        return Ok(None);
    }
    let v: serde_json::Value = res.json().await.map_err(|e| e.to_string())?;
    Ok(live_view(&v))
}

#[tauri::command]
pub async fn agent_library(id: String) -> Result<Vec<LibraryItem>, String> {
    // No account: its files on this computer (local_library.rs).
    if crate::own_ai::server_off() {
        return Ok(app().map(|a| crate::local_library::items(&a.state::<Storage>(), &id)).unwrap_or_default());
    }
    let Some(token) = crate::backend::session_token() else {
        return Ok(Vec::new());
    };
    let res = client().get(format!("{}/{id}/library", base())).bearer_auth(token).send().await.map_err(net_err)?;
    if !res.status().is_success() {
        return Err(err_of(res).await);
    }
    #[derive(Deserialize)]
    struct Row {
        id: String,
        kind: String,
        name: String,
        mime: Option<String>,
        bytes: Option<i64>,
        at: String,
        #[serde(default)]
        sealed: Option<String>,
    }
    #[derive(Deserialize)]
    struct Body {
        items: Vec<Row>,
    }
    let key = crate::line::data_key().ok();
    let body: Body = res.json().await.map_err(|e| format!("could not read the server's answer: {e}"))?;
    // Texts and links are opened from the local copy kept at add time;
    // the Worker returns neither in the open.
    Ok(body
        .items
        .into_iter()
        .map(|r| {
            let about = r.sealed.as_deref().zip(key.as_ref()).and_then(|(b, k)| crate::line::unseal(k, b)).and_then(|v| v.get("about").cloned());
            LibraryItem { id: r.id, kind: r.kind, name: r.name, mime: r.mime, bytes: r.bytes, text: None, url: None, at: r.at, about }
        })
        .collect())
}

/// A skill an agent wrote for itself, whole, as its server keeps it.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct AgentSkill {
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub when: String,
    #[serde(default)]
    pub sites: Vec<String>,
    #[serde(default = "one")]
    pub version: u32,
    #[serde(default = "one")]
    pub runs: u32,
    #[serde(default)]
    pub updated_at: String,
    #[serde(default)]
    pub text: String,
    /// Other agents that used it, newest first; empty from a server
    /// without skill sharing (2026-11-25).
    #[serde(default)]
    pub used_by: Vec<SkillUse>,
    /// The other agent's skill this one was adapted from, if any.
    #[serde(default)]
    pub derived_from: Option<SkillOrigin>,
}

/// An agent that used another agent's skill.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Default)]
pub struct SkillUse {
    #[serde(default)]
    pub agent_id: String,
    #[serde(default)]
    pub agent_name: String,
    #[serde(default)]
    pub at: String,
}

/// Where an adapted skill came from.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Default)]
pub struct SkillOrigin {
    #[serde(default)]
    pub agent_id: String,
    #[serde(default)]
    pub agent_name: String,
    #[serde(default)]
    pub skill_id: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub version: u32,
}

fn one() -> u32 {
    1
}

/// What one agent learned, each skill whole, newest first, so it can be
/// exported from a chat. Kept in the agent's own storage on the server, not sealed, so
/// nothing is opened here. `Ok(None)` from a server that has no such
/// route yet: the caller reads the skills from the chat instead.
pub(crate) async fn agent_skills(id: String) -> Result<Option<Vec<AgentSkill>>, String> {
    // No account: its skills are read from its chat on this computer.
    if crate::own_ai::server_off() {
        return Ok(None);
    }
    let token = crate::backend::session_token().ok_or(crate::own_ai::or_account("Sign in first."))?;
    let quick = reqwest::Client::builder().timeout(std::time::Duration::from_secs(12)).build().unwrap_or_default();
    let res = quick.get(format!("{}/{id}/skills", base())).bearer_auth(token).send().await.map_err(net_err)?;
    if res.status().as_u16() == 404 {
        return Ok(None);
    }
    if !res.status().is_success() {
        return Err(err_of(res).await);
    }
    #[derive(Deserialize)]
    struct Body {
        skills: Vec<AgentSkill>,
    }
    let body: Body = res.json().await.map_err(|e| {
        println!("[agents] skills answer unreadable: {e}");
        "Smart Jelly couldn't read the agent's skills just now. Try again in a moment.".to_string()
    })?;
    Ok(Some(body.skills))
}

/// The agents a Smart Jelly account keeps, as moved into the open build
/// (carry_from_pro.rs).
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub(crate) struct AccountAgents {
    pub agents: Vec<Agent>,
    pub default_id: Option<String>,
    /// Each agent's skills, by agent id.
    pub skills: std::collections::BTreeMap<String, Vec<AgentSkill>>,
}

/// The account's agents and their skills, with the session and data key
/// given rather than this copy's own: the move into the open build reads
/// the hosted app's account before this copy has any. `Ok(None)` when the
/// session is no longer good.
pub(crate) async fn account_agents(token: &str, key: Option<&[u8; 32]>) -> Result<Option<AccountAgents>, String> {
    let gone = |s: reqwest::StatusCode| s.as_u16() == 401 || s.as_u16() == 403;
    let res = client().get(base()).bearer_auth(token).send().await.map_err(net_err)?;
    if gone(res.status()) {
        return Ok(None);
    }
    if !res.status().is_success() {
        return Err(err_of(res).await);
    }
    #[derive(Deserialize)]
    struct Body {
        agents: Vec<WireAgent>,
    }
    let body: Body = res.json().await.map_err(|e| format!("could not read the server's answer: {e}"))?;
    let default_id = body.agents.iter().find(|w| w.is_default).map(|w| w.id.clone());
    let agents: Vec<Agent> = body.agents.into_iter().map(|w| open_agent(w, key)).collect();
    let mut skills = std::collections::BTreeMap::new();
    for a in &agents {
        let res = client().get(format!("{}/{}/skills", base(), a.id)).bearer_auth(token).send().await.map_err(net_err)?;
        // A server with no skills yet has none to give.
        if res.status().as_u16() == 404 {
            continue;
        }
        if !res.status().is_success() {
            return Err(err_of(res).await);
        }
        #[derive(Deserialize)]
        struct Skills {
            skills: Vec<AgentSkill>,
        }
        let b: Skills = res.json().await.map_err(|e| format!("could not read the skills: {e}"))?;
        skills.insert(a.id.clone(), b.skills);
    }
    Ok(Some(AccountAgents { agents, default_id, skills }))
}

/// Where opened library files are kept on this Mac, by item id.
pub(crate) fn library_cache() -> std::path::PathBuf {
    crate::app_paths::db_dir().join("library-cache")
}

/// One library file's bytes, opened with this Mac's key (fetched once,
/// then read from this Mac): an image card in the chat, the Library's
/// thumbnails, Download.
pub(crate) async fn library_bytes(id: &str, item: &str) -> Result<(Vec<u8>, String), String> {
    use aes_gcm::aead::{Aead, KeyInit};
    use aes_gcm::{Aes256Gcm, Key, Nonce};
    if !item.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
        return Err("no such file".into());
    }
    let dir = library_cache();
    let path = dir.join(item);
    let mime_path = dir.join(format!("{item}.mime"));
    if let (Ok(bytes), Ok(mime)) = (std::fs::read(&path), std::fs::read_to_string(&mime_path)) {
        return Ok((bytes, mime));
    }
    let token = crate::backend::session_token().ok_or(crate::own_ai::or_account("Sign in first."))?;
    let res = client().get(format!("{}/{id}/library/{item}", base())).bearer_auth(token).send().await.map_err(net_err)?;
    if !res.status().is_success() {
        return Err(err_of(res).await);
    }
    let mime = res.headers().get("x-item-mime").and_then(|v| v.to_str().ok()).unwrap_or("application/octet-stream").to_string();
    let sealed = res.bytes().await.map_err(|e| e.to_string())?;
    if sealed.len() < 12 + 16 {
        return Err("the file is empty".into());
    }
    let key = crate::line::data_key()?;
    let plain = Aes256Gcm::new(Key::<Aes256Gcm>::from_slice(&key)).decrypt(Nonce::from_slice(&sealed[..12]), &sealed[12..]).map_err(|_| "could not open the file".to_string())?;
    let _ = std::fs::create_dir_all(&dir);
    let _ = std::fs::write(&path, &plain);
    let _ = std::fs::write(&mime_path, &mime);
    Ok((plain, mime))
}

/// A library file as a data address, for an <img> (images only).
#[tauri::command]
pub async fn agent_library_file(id: String, item: String) -> Result<String, String> {
    use base64::Engine;
    if let Some(r) = app().filter(|_| crate::own_ai::server_off()).and_then(|a| crate::local_library::data_url(&a.state::<Storage>(), &id, &item)) {
        return r;
    }
    let (bytes, mime) = library_bytes(&id, &item).await?;
    if !mime.starts_with("image/") || mime.contains("svg") {
        return Err("not an image".into());
    }
    Ok(format!("data:{mime};base64,{}", base64::engine::general_purpose::STANDARD.encode(bytes)))
}

/// Download: the file into ~/Downloads/Smart Jelly, shown in Finder.
#[tauri::command]
pub async fn agent_library_save(id: String, item: String, name: String) -> Result<String, String> {
    // Its own file is on this computer already: shown where it is.
    if let Some(path) = app().filter(|_| crate::own_ai::server_off()).and_then(|a| crate::local_library::own_path(&a.state::<Storage>(), &id, &item)) {
        crate::local_library::reveal(&path);
        return Ok(path.display().to_string());
    }
    let (bytes, _) = library_bytes(&id, &item).await?;
    let path = save_to_downloads(&name, &bytes)?;
    #[cfg(not(windows))]
    let _ = std::process::Command::new("/usr/bin/open").arg("-R").arg(&path).spawn();
    #[cfg(windows)]
    crate::win_shell::reveal(&path);
    Ok(path.display().to_string())
}

/// A file into Downloads › Smart Jelly under its own name, numbered when
/// one by that name is already there. Shared by Download and by an agent's
/// saved spreadsheet (local_browser.rs).
pub(crate) fn save_to_downloads(name: &str, bytes: &[u8]) -> Result<std::path::PathBuf, String> {
    #[cfg(not(windows))]
    let home = std::env::var("HOME").map_err(|_| "no home folder".to_string())?;
    #[cfg(not(windows))]
    let dir = std::path::Path::new(&home).join("Downloads").join("Smart Jelly");
    // Windows' own Downloads folder, wherever the person keeps it.
    #[cfg(windows)]
    let dir = dirs::download_dir().ok_or_else(|| "no Downloads folder".to_string())?.join("Smart Jelly");
    std::fs::create_dir_all(&dir).map_err(|e| format!("could not make the folder: {e}"))?;
    let clean = clean_file_name(name);
    let (stem, ext) = match clean.rsplit_once('.') {
        Some((s, e)) if !s.is_empty() => (s.to_string(), format!(".{e}")),
        _ => (clean.clone(), String::new()),
    };
    let mut path = dir.join(&clean);
    let mut n = 2;
    while path.exists() {
        // The same file given again (picked from this folder) is that file,
        // not a " 2" copy (2026-12-15).
        if std::fs::read(&path).is_ok_and(|have| have == bytes) {
            return Ok(path);
        }
        path = dir.join(format!("{stem} {n}{ext}"));
        n += 1;
    }
    std::fs::write(&path, bytes).map_err(|e| format!("could not save it: {e}"))?;
    Ok(path)
}

/// A name safe for a file: no folder separators, never empty or hidden.
pub(crate) fn clean_file_name(name: &str) -> String {
    let clean: String = name.chars().map(|c| if c == '/' || c == ':' || c == '\\' || c.is_control() { '-' } else { c }).collect();
    let clean = clean.trim().trim_start_matches('.').trim().to_string();
    if clean.is_empty() { "file".to_string() } else { clean }
}

/// A picture saved again as a JPEG, by Windows' own picture reader. It
/// opens every kind Windows can show; an iPhone photo needs the HEIF
/// add-on from the Store, and without it this fails and the person is
/// told the picture could not be read.
#[cfg(windows)]
fn jpeg_copy(src: &std::path::Path, out: &std::path::Path) -> bool {
    use std::os::windows::process::CommandExt;
    // The paths go in through the environment, never into the script.
    const SCRIPT: &str = "Add-Type -AssemblyName PresentationCore; \
$in = [IO.File]::OpenRead($env:JELLY_PICTURE_IN); \
try { $d = [Windows.Media.Imaging.BitmapDecoder]::Create($in, 'None', 'OnLoad'); \
$e = New-Object Windows.Media.Imaging.JpegBitmapEncoder; $e.QualityLevel = 90; $e.Frames.Add($d.Frames[0]); \
$o = [IO.File]::Create($env:JELLY_PICTURE_OUT); try { $e.Save($o) } finally { $o.Close() } } finally { $in.Close() }";
    std::process::Command::new("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-Command", SCRIPT])
        .env("JELLY_PICTURE_IN", src)
        .env("JELLY_PICTURE_OUT", out)
        .creation_flags(crate::win_shell::NO_WINDOW)
        .output()
        .map(|o| o.status.success() && out.is_file())
        .unwrap_or(false)
}

/// A link or a text into the library, sealed here.
#[tauri::command]
pub async fn agent_library_add_text(id: String, kind: String, name: String, value: String) -> Result<LibraryItem, String> {
    if kind != "link" && kind != "text" {
        return Err("kind must be link or text".into());
    }
    let value = value.trim().to_string();
    if value.is_empty() {
        return Err("Nothing to add.".into());
    }
    if kind == "link" && !value.starts_with("http") {
        return Err("A link starts with http.".into());
    }
    // No account: kept on this computer with its files (local_library.rs).
    if crate::own_ai::server_off() {
        let app = app().ok_or("It could not be kept.")?;
        let storage = app.state::<Storage>();
        let k = crate::local_library::keep_text(&storage, &id, &kind, &name, &value)?;
        crate::local_library::changed(app, &id);
        return crate::local_library::items(&storage, &id).into_iter().find(|i| i.id == k.id).ok_or_else(|| "It could not be kept.".to_string());
    }
    let Some(token) = crate::backend::session_token() else {
        return Err(crate::own_ai::or_account("Sign in first.").into());
    };
    let key = data_key()?;
    let blob = if kind == "link" { seal(&key, &serde_json::json!({ "url": value })) } else { seal(&key, &serde_json::json!({ "text": value })) };
    let res = client().post(format!("{}/{id}/library", base())).bearer_auth(token).json(&serde_json::json!({ "kind": kind, "name": name.trim(), "blob": blob })).send().await.map_err(net_err)?;
    if !res.status().is_success() {
        return Err(err_of(res).await);
    }
    let mut item: LibraryItem = res.json().await.map_err(|e| format!("could not read the server's answer: {e}"))?;
    if kind == "link" {
        item.url = Some(value);
    } else {
        item.text = Some(value);
    }
    Ok(item)
}

/// A file from this Mac into the library: sealed bytes (nonce | AES-GCM)
/// under the data key, so the line can open it to upload into a page.
/// The page hands the bytes over base64 (a webview file input has no path).
/// A picture dropped on the agent's chat, for the agent to look at: the
/// file at this path goes into the Library. A kind the agent cannot look
/// at (an iPhone photo, a TIFF) is made a JPEG first.
#[tauri::command]
pub async fn agent_library_add_path(id: String, path: String) -> Result<LibraryItem, String> {
    use base64::Engine;
    let src = std::path::PathBuf::from(&path);
    let name = src.file_name().and_then(|n| n.to_str()).unwrap_or("picture").to_string();
    let ext = src.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    let (name, bytes) = if ["heic", "heif", "tif", "tiff", "bmp"].contains(&ext.as_str()) {
        let out = std::env::temp_dir().join(format!("jelly-picture-{}-{}.jpg", std::process::id(), crate::jobs::now_ms()));
        #[cfg(not(windows))]
        let ok = std::process::Command::new("/usr/bin/sips").args(["-s", "format", "jpeg"]).arg(&src).arg("--out").arg(&out).output().map(|o| o.status.success()).unwrap_or(false);
        #[cfg(windows)]
        let ok = jpeg_copy(&src, &out);
        let bytes = std::fs::read(&out);
        let _ = std::fs::remove_file(&out);
        match (ok, bytes) {
            (true, Ok(b)) => (format!("{}.jpg", src.file_stem().and_then(|s| s.to_str()).unwrap_or("picture")), b),
            _ => return Err(format!("{name} could not be read as a picture.")),
        }
    } else {
        (name.clone(), std::fs::read(&src).map_err(|_| format!("{name} could not be read."))?)
    };
    agent_library_add_file(id, name, base64::engine::general_purpose::STANDARD.encode(bytes)).await
}

#[tauri::command]
pub async fn agent_library_add_file(id: String, name: String, bytes_b64: String) -> Result<LibraryItem, String> {
    use aes_gcm::aead::{Aead, KeyInit};
    use aes_gcm::{Aes256Gcm, Key, Nonce};
    use base64::Engine;
    use rand::RngCore;
    // No account: kept on this computer, in Downloads › Smart Jelly.
    if crate::own_ai::server_off() {
        let name = name.trim().split(['/', '\\']).last().unwrap_or("file").to_string();
        let bytes = base64::engine::general_purpose::STANDARD.decode(bytes_b64.as_bytes()).map_err(|_| "could not read the file".to_string())?;
        if bytes.len() > 15 * 1024 * 1024 {
            return Err("Files up to 15 MB.".into());
        }
        let app = app().ok_or("The file could not be kept.")?;
        let k = crate::local_library::keep_bytes(&app.state::<Storage>(), &id, &name, &bytes, crate::local_library::ADDED, "", None)?;
        crate::local_library::changed(app, &id);
        return Ok(crate::local_library::items(&app.state::<Storage>(), &id).into_iter().find(|i| i.id == k.id).ok_or("The file could not be kept.")?);
    }
    let Some(token) = crate::backend::session_token() else {
        return Err(crate::own_ai::or_account("Sign in first.").into());
    };
    let key = data_key()?;
    let name = name.trim().split(['/', '\\']).last().unwrap_or("file").to_string();
    let bytes = base64::engine::general_purpose::STANDARD.decode(bytes_b64.as_bytes()).map_err(|_| "could not read the file".to_string())?;
    if bytes.len() > 15 * 1024 * 1024 {
        return Err("Files up to 15 MB.".into());
    }
    let p = std::path::Path::new(&name);
    let mime = match p.extension().and_then(|e| e.to_str()).map(|e| e.to_ascii_lowercase()).as_deref() {
        Some("png") => "image/png",
        Some("jpg") | Some("jpeg") => "image/jpeg",
        Some("gif") => "image/gif",
        Some("webp") => "image/webp",
        Some("svg") => "image/svg+xml",
        Some("pdf") => "application/pdf",
        Some("txt") | Some("md") => "text/plain",
        _ => "application/octet-stream",
    };
    let mut nonce = [0u8; 12];
    rand::rngs::OsRng.fill_bytes(&mut nonce);
    let ct = Aes256Gcm::new(Key::<Aes256Gcm>::from_slice(&key)).encrypt(Nonce::from_slice(&nonce), bytes.as_slice()).map_err(|_| "could not seal the file".to_string())?;
    let mut sealed = Vec::with_capacity(12 + ct.len());
    sealed.extend_from_slice(&nonce);
    sealed.extend_from_slice(&ct);
    let meta = serde_json::json!({ "kind": "file", "name": name, "mime": mime, "bytes": bytes.len() }).to_string();
    let form = reqwest::multipart::Form::new()
        .text("meta", meta)
        .part("file", reqwest::multipart::Part::bytes(sealed).file_name(name.clone()).mime_str("application/octet-stream").map_err(|e| e.to_string())?);
    let res = client().post(format!("{}/{id}/library", base())).bearer_auth(token).multipart(form).send().await.map_err(net_err)?;
    if !res.status().is_success() {
        return Err(err_of(res).await);
    }
    res.json().await.map_err(|e| format!("could not read the server's answer: {e}"))
}

#[tauri::command]
pub async fn agent_library_remove(id: String, item: String) -> Result<(), String> {
    // No account: off the list; the file stays where it is.
    if crate::own_ai::server_off() {
        if let Some(a) = app() {
            crate::local_library::remove(&a.state::<Storage>(), &id, &item);
        }
        return Ok(());
    }
    let Some(token) = crate::backend::session_token() else {
        return Err(crate::own_ai::or_account("Sign in first.").into());
    };
    let res = client().delete(format!("{}/{id}/library/{item}", base())).bearer_auth(token).send().await.map_err(net_err)?;
    if !res.status().is_success() {
        return Err(err_of(res).await);
    }
    Ok(())
}

#[tauri::command]
pub async fn agent_sign_out(id: String, site: String) -> Result<(), String> {
    let site = site.trim().to_lowercase();
    if site.is_empty() || !site.chars().all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-') {
        return Err("not a site".into());
    }
    // No account: the agents' browser on this computer forgets the site's
    // sign-in (its cookies and stored data), for every agent, as they share it.
    if crate::own_ai::server_off() {
        crate::local_browser::sign_out_site(&site).await?;
        if let Some(a) = app() {
            let _ = a.emit("agent-logins-changed", ());
        }
        return Ok(());
    }
    let Some(token) = crate::backend::session_token() else {
        return Err(crate::own_ai::or_account("Sign in first.").into());
    };
    let res = client().delete(format!("{}/{id}/login/{site}", base())).bearer_auth(token).send().await.map_err(net_err)?;
    if !res.status().is_success() {
        return Err(err_of(res).await);
    }
    Ok(())
}

/// An `agent` frame from the line (`line.rs` hands it here): a new turn,
/// a task change. The mirror takes the turn; the pages see the event.
pub fn on_frame(app: &AppHandle, frame: &serde_json::Value) {
    let Some(id) = frame.get("agent_id").and_then(|v| v.as_str()) else { return };
    let storage = app.state::<Storage>();
    if let Some(turn) = frame.get("turn").and_then(|t| serde_json::from_value::<AgentTurn>(t.clone()).ok()) {
        let name = frame.get("name").and_then(|v| v.as_str()).unwrap_or("Your agent");
        notice_for(app, id, name, &turn, frame.get("task"));
        // News on its own marks the agent's sidebar row
        // until its chat is opened.
        if turn.card.as_ref().and_then(|c| c.get("kind")).and_then(|k| k.as_str()) == Some("event") && VIEWING.lock().unwrap().as_deref() != Some(id) {
            let title = turn.card.as_ref().and_then(|c| c.get("title")).and_then(|v| v.as_str()).unwrap_or(&turn.text).to_string();
            storage.set_string_setting(&format!("agent_event_unread_{id}"), &title);
            let _ = app.emit("agent-unread", id);
        }
        merge_turns(&storage, id, vec![turn]);
        let _ = app.emit("agent-turns-changed", id);
    }
    if let Some(task) = frame.get("task") {
        storage.set_string_setting(&format!("agent_task_{id}"), &task.to_string());
    }
    // A job ended or waits, or the agent said something: a loop it was
    // given may have settled (loop_settle.rs; off this loop, throttled).
    let task_state = frame.get("task").and_then(|t| t.get("state")).and_then(|s| s.as_str()).unwrap_or("");
    let replied = frame.get("turn").is_some_and(|t| t.get("role").and_then(|r| r.as_str()) == Some("agent") && t.get("step").and_then(|s| s.as_bool()) != Some(true));
    if replied || matches!(task_state, "done" | "failed" | "stopped") || task_state.starts_with("waiting_") {
        crate::loop_settle::soon(app);
    }
    let _ = app.emit("agent-changed", serde_json::json!({ "id": id, "task": frame.get("task") }));
}

/// Turns already announced (a frame can arrive twice: the push and a pull).
/// Agents Talk or Ask is messaging right now: their replies come back as
/// the tool's answer, so the live update is not read out on top (live
/// 2026-11-04: App Growth's lines were heard twice, then Jelly's summary).
static MESSAGING: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

fn announced() -> &'static std::sync::Mutex<std::collections::HashSet<String>> {
    static A: std::sync::OnceLock<std::sync::Mutex<std::collections::HashSet<String>>> = std::sync::OnceLock::new();
    A.get_or_init(|| std::sync::Mutex::new(std::collections::HashSet::new()))
}

/// While the person is in another app: an agent that
/// needs them, has finished, or has replied says so in the notch, and a
/// click opens its chat. Progress lines ("Placing it now") stay quiet.
/// Never a banner: the notch is the one place Jelly speaks from.
/// The agent whose chat is open in the main window (the page tells us):
/// its own lines need no notice while the person is looking at them.
static VIEWING: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

#[tauri::command]
pub fn agent_viewing(app: AppHandle, id: Option<String>) {
    if let Some(i) = &id {
        let storage = app.state::<Storage>();
        let key = format!("agent_event_unread_{i}");
        if !storage.get_string_setting(&key, "").is_empty() {
            storage.set_string_setting(&key, "");
            let _ = app.emit("agent-unread", i.clone());
        }
    }
    *VIEWING.lock().unwrap() = id;
}

/// Agents with news not yet seen (the sidebar dot): id -> the line.
#[tauri::command(async)]
pub fn agent_unread(storage: tauri::State<Storage>, ids: Vec<String>) -> std::collections::HashMap<String, String> {
    ids.into_iter()
        .filter_map(|id| {
            let line = storage.get_string_setting(&format!("agent_event_unread_{id}"), "");
            (!line.is_empty()).then_some((id, line))
        })
        .collect()
}

/// An agent on this computer said something (`local_agents.rs`): the
/// same notice a line from the server gets.
pub(crate) fn notice_local(app: &AppHandle, agent_id: &str, name: &str, turn: &AgentTurn) {
    notice_for(app, agent_id, name, turn, None);
}

fn notice_for(app: &AppHandle, agent_id: &str, name: &str, turn: &AgentTurn, task: Option<&serde_json::Value>) {
    if turn.role != "agent" || turn.step == Some(true) {
        return;
    }
    // Looking at THIS agent's chat (2026-10-14: any focused page used to
    // mute every agent's notices, Open Loops included).
    let looking = app
        .get_webview_window("main")
        .map(|w| w.is_visible().unwrap_or(false) && w.is_focused().unwrap_or(false) && !w.is_minimized().unwrap_or(false))
        .unwrap_or(false)
        && VIEWING.lock().unwrap().as_deref() == Some(agent_id);
    if looking || !announced().lock().unwrap().insert(turn.id.clone()) {
        return;
    }
    let card = turn.card.as_ref().and_then(|c| c.get("kind")).and_then(|k| k.as_str()).unwrap_or("");
    // Something happened to the agent's work: the notch
    // only when the agent asked for it (its daily limit), and never over a
    // call or Talk; the turn is in its chat either way.
    if card == "event" {
        let c = turn.card.as_ref().unwrap();
        let notify = c.get("notify").and_then(|v| v.as_bool()).unwrap_or(false);
        let busy = crate::agent::is_active() || app.state::<crate::meeting_audio::MeetingAudio>().is_running();
        if notify && !busy {
            let title = c.get("title").and_then(|v| v.as_str()).unwrap_or(&turn.text);
            let body = match c.get("question").and_then(|v| v.as_str()) {
                Some(q) if !q.trim().is_empty() => format!("{} {}", title.trim(), q.trim()),
                _ => title.to_string(),
            };
            crate::notify::show_agent(app, agent_id, name, &body.chars().take(140).collect::<String>(), 20_000);
        }
        return;
    }
    let awaiting = task.and_then(|t| t.get("awaiting")).and_then(|a| a.as_str()).unwrap_or("");
    let state = task.and_then(|t| t.get("state")).and_then(|s| s.as_str()).unwrap_or("");
    let needs = matches!(card, "question" | "secure_form") || !awaiting.is_empty() || turn.chips.as_ref().is_some_and(|c| !c.is_empty());
    let (title, stay) = if needs {
        (format!("{name} needs you"), 20_000)
    } else if state == "done" || card == "result" {
        (format!("{name} is done"), 12_000)
    } else {
        (format!("{name} replied"), 8_000)
    };
    let mut body: String = turn.text.chars().take(110).collect();
    if turn.text.chars().count() > 110 {
        body.push('…');
    }
    crate::notify::show_agent(app, agent_id, &title, &body, stay);
    // Ask Jelly, when it is talking about this agent, says it too
    // (2026-10-14): the person answers by voice, and message_agent passes
    // it on. Not while Jelly is messaging this agent: its reply is already
    // Jelly's to say. And not in a conversation about something else: the
    // card above is enough there (2026-11-19).
    if crate::agent::is_active() && crate::agent::about_agent(name) && !MESSAGING.lock().unwrap().iter().any(|m| m == agent_id) {
        let spoken = if needs {
            format!("{name} needs you: {}", turn.text.trim())
        } else if state == "done" || card == "result" {
            format!("{name} is done: {}", turn.text.trim())
        } else {
            format!("{name} says: {}", turn.text.trim())
        };
        let _ = crate::agent::inject_message(&spoken.chars().take(600).collect::<String>());
    }
}

/// The last task frame for an agent, for the Open Loops card and the panel.
#[tauri::command(async)]
pub fn agent_current_task(app: AppHandle, id: String) -> Option<serde_json::Value> {
    // No account: the job its browser is doing on this computer
    // (local_browser.rs); the mirror below is filled only by the server.
    if crate::own_ai::server_off() {
        return crate::local_browser::job(&app.state::<Storage>(), &id);
    }
    serde_json::from_str(&app.state::<Storage>().get_string_setting(&format!("agent_task_{id}"), "")).ok().filter(|v: &serde_json::Value| !v.is_null())
}

// ---------------------------------------------------------------------
// What the agents did, into memory

/// What the person's agents learned on their own (their shared knowledge,
/// kept on their server), as last read: (at, agent, text), newest last.
/// Jelly's library writes it down for every path.
const LEARNED_KEY: &str = "agents_learned";

pub fn learned_by_agents(storage: &Storage) -> Vec<(String, String, String)> {
    serde_json::from_str(&storage.get_string_setting(LEARNED_KEY, "[]")).unwrap_or_default()
}

/// Reads what the agents learned from their server (sealed with the
/// person's key, opened here) and keeps it. From a thread, never the UI's.
pub fn refresh_learned_by_agents(storage: &Storage) {
    // No account: kept on this computer as the agents learn
    // (`add_learned_by_agent`); what they learned about sites before that
    // was written here is added once.
    if crate::own_ai::server_off() {
        for (site, text) in crate::local_browser::site_notes_all(storage) {
            add_learned_by_agent(storage, "An agent", &site, &text);
        }
        return;
    }
    let Some(token) = crate::backend::session_token() else { return };
    let Ok(key) = data_key() else { return };
    let got: Option<serde_json::Value> = crate::rt::block_on(async {
        let res = client().get(format!("{}/knowledge", base())).bearer_auth(token).send().await.ok()?;
        if !res.status().is_success() {
            return None;
        }
        res.json::<serde_json::Value>().await.ok()
    });
    let Some(rows) = got.as_ref().and_then(|v| v.get("knowledge")).and_then(|k| k.as_array()) else { return };
    let list: Vec<(String, String, String)> = rows
        .iter()
        .filter_map(|r| {
            let v = unseal(&key, r.get("blob")?.as_str()?)?;
            let text = v.get("text")?.as_str()?.trim().to_string();
            let agent = v.get("agent").and_then(|a| a.as_str()).unwrap_or("an agent").to_string();
            let site = r.get("site").and_then(|s| s.as_str()).filter(|s| !s.is_empty()).map(|s| format!(" ({s})")).unwrap_or_default();
            (!text.is_empty()).then(|| (r.get("at").and_then(|a| a.as_str()).unwrap_or("").to_string(), format!("{agent}{site}"), text))
        })
        .collect();
    keep_learned_by_agents(storage, &list);
}

pub fn keep_learned_by_agents(storage: &Storage, list: &[(String, String, String)]) {
    storage.set_string_setting(LEARNED_KEY, &serde_json::to_string(list).unwrap_or_else(|_| "[]".into()));
}

/// Lines kept of what agents learned on this computer; the oldest go.
const LEARNED_MAX: usize = 300;

/// No account: one line an agent learned on this computer (how a site
/// behaves), kept with the rest for Jelly's library. The same line again
/// is kept once. True when it was new.
pub fn add_learned_by_agent(storage: &Storage, agent: &str, site: &str, text: &str) -> bool {
    static ONE: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let text = text.trim();
    if text.is_empty() {
        return false;
    }
    let mut list = learned_by_agents(storage);
    if list.iter().any(|(_, _, t)| t.trim().eq_ignore_ascii_case(text)) {
        return false;
    }
    let who = if site.trim().is_empty() { agent.to_string() } else { format!("{agent} ({})", site.trim()) };
    list.push((chrono::Utc::now().to_rfc3339(), who, text.to_string()));
    let over = list.len().saturating_sub(LEARNED_MAX);
    list.drain(..over);
    keep_learned_by_agents(storage, &list);
    true
}

const EVENTS_SINCE_KEY: &str = "agent_events_since";
/// The bundle id every agent's event carries, so it is never mistaken for
/// an app the person used.
pub(crate) const AGENT_BUNDLE: &str = "ai.smartjelly.agent";

/// Pulls the sealed events of every agent (a finished job, a chat
/// exchange, a naming) from the line, on connect and whenever an
/// `agent_event` frame says there is more, and keeps each as a capture
/// from that agent: app name = the agent's name, source "agent", at the
/// time it happened. From there it flows where every capture does:
/// search, episodes, the procedural learner. A finished job is also judged
/// against the open tasks, and one it plainly completes is proposed
/// finished, the way a commit is -- never closed by itself.
/// Every agent's chat mirror, brought up to date when the line comes back
/// (continuity research, 2026-11-27: a mirror was refreshed only when its
/// chat was opened, and Ask Jelly, an agent's status and the phone read
/// the stale copy). One agent at a time, off the socket's loop.
pub fn refresh_mirrors(app: AppHandle) {
    tauri::async_runtime::spawn(async move {
        let Ok(list) = agents_now().await else { return };
        let mut n = 0;
        for a in list {
            if agent_turns(app.clone(), a.id.clone()).await.is_ok() {
                n += 1;
            }
        }
        if n > 0 {
            println!("[agents] {n} agent chat(s) brought up to date");
        }
    });
}

pub fn pull_events(app: AppHandle) {
    tauri::async_runtime::spawn(async move {
        let Some(token) = crate::backend::session_token() else { return };
        let Ok(key) = crate::line::data_key() else { return };
        let since = app.state::<Storage>().get_string_setting(EVENTS_SINCE_KEY, "");
        let mut url = format!("{}/events", base());
        if !since.is_empty() {
            url.push_str(&format!("?since={}", crate::line::urlencode_public(&since)));
        }
        let Ok(res) = client().get(url).bearer_auth(token).send().await else { return };
        if !res.status().is_success() {
            return;
        }
        #[derive(Deserialize)]
        struct Row {
            blob: String,
            at: String,
        }
        #[derive(Deserialize)]
        struct Body {
            events: Vec<Row>,
        }
        let Ok(body) = res.json::<Body>().await else { return };
        if body.events.is_empty() {
            return;
        }
        let app2 = app.clone();
        // Model calls (the task judge) and the writes, off the async runtime.
        let _ = tauri::async_runtime::spawn_blocking(move || keep_events(&app2, &key, since, body.events.into_iter().map(|r| (r.blob, r.at)).collect())).await;
    });
}

fn keep_events(app: &AppHandle, key: &[u8; 32], since: String, rows: Vec<(String, String)>) {
    let storage = app.state::<Storage>();
    let mut last = since;
    let mut fresh = 0usize;
    for (blob, at_iso) in rows {
        if at_iso > last {
            last = at_iso.clone();
        }
        let Some(v) = crate::line::unseal(key, &blob) else { continue };
        let Some((name, title, content)) = render_event(&v) else { continue };
        let at = chrono::DateTime::parse_from_rfc3339(&at_iso).map(|d| d.timestamp_millis()).unwrap_or_else(|_| crate::jobs::now_ms());
        let hash = crate::capture::hash_hex(&content);
        let simhash = crate::retrieval::simhash(&content);
        let write = storage.insert_event(&name, Some(AGENT_BUNDLE), Some(&title), "agent", &content, &hash, content.len() as i64, 0, simhash, 1.0);
        if !write.is_new() {
            continue;
        }
        fresh += 1;
        storage.set_event_time(write.id(), at);
        storage.enqueue_job(crate::jobs::KIND_EMBED_EVENT, &serde_json::json!({ "event_id": write.id() }), None);
        if v.get("kind").and_then(|k| k.as_str()) == Some("job") && v.get("state").and_then(|s| s.as_str()) == Some("done") {
            propose_from_job(&storage, &name, &content);
        }
    }
    storage.set_string_setting(EVENTS_SINCE_KEY, &last);
    if fresh > 0 {
        println!("[agents] {fresh} event(s) from the agents kept in memory");
        crate::episodes::enqueue_build(app);
    }
}

/// The capture's text for one event: who, what, and what it came to, in
/// plain lines the narrator and the search read well.
fn render_event(v: &serde_json::Value) -> Option<(String, String, String)> {
    let s = |k: &str| v.get(k).and_then(|x| x.as_str()).unwrap_or("").trim().to_string();
    let name = s("agent");
    if name.is_empty() {
        return None;
    }
    match s("kind").as_str() {
        "job" => {
            let (goal, site, state, text) = (s("goal"), s("site"), s("state"), s("text"));
            let mut lines = vec![format!("Agent: {name}"), format!("Job: {goal}")];
            if !site.is_empty() {
                lines.push(format!("Site: {site}"));
            }
            lines.push(format!("Outcome: {} -- {text}", match state.as_str() { "done" => "done", "failed" => "could not finish", _ => "stopped" }));
            if let Some(facts) = v.get("facts").and_then(|f| f.as_array()) {
                for f in facts {
                    let (l, val) = (f.get("label").and_then(|x| x.as_str()).unwrap_or(""), f.get("value").and_then(|x| x.as_str()).unwrap_or(""));
                    if !l.is_empty() && !val.is_empty() {
                        lines.push(format!("{l}: {val}"));
                    }
                }
            }
            let order = s("order_id");
            if !order.is_empty() {
                lines.push(format!("Order: {order}"));
            }
            if let Some(a) = v.get("approved") {
                let (minor, cur) = (a.get("amount_minor").and_then(|x| x.as_i64()).unwrap_or(0), a.get("currency").and_then(|x| x.as_str()).unwrap_or(""));
                if minor > 0 {
                    lines.push(format!("You approved: {}.{:02} {cur}", minor / 100, minor % 100));
                }
            }
            Some((name.clone(), goal, lines.join("\n")))
        }
        "chat" => {
            let (you, text) = (s("you"), s("text"));
            Some((name.clone(), format!("Chat with {name}"), format!("You told {name}: {you}\n{name} said: {text}")))
        }
        "made" => Some((name.clone(), format!("New agent: {name}"), format!("You made an agent called {name}. Its brief: {}", s("text")))),
        _ => None,
    }
}

/// A finished job against the open tasks: one it plainly completes is
/// proposed finished with the job as the evidence.
fn propose_from_job(storage: &Storage, agent_name: &str, report: &str) {
    let open: Vec<(String, String)> = storage
        .list_tasks()
        .into_iter()
        .filter(|t| (t.status == "open" || t.status == "snoozed") && t.kind == "task")
        .map(|t| (t.id, t.description))
        .collect();
    if open.is_empty() {
        return;
    }
    let numbered = open.iter().enumerate().map(|(i, (_, d))| format!("{}. {}", i + 1, d.replace('\n', " "))).collect::<Vec<_>>().join("\n");
    let Ok(raw) = crate::deliberation::classify_agent_closes(&numbered, report) else {
        println!("[agents] could not judge {agent_name}'s job against the open tasks");
        return;
    };
    let evidence: String = report.lines().take(4).collect::<Vec<_>>().join(" · ");
    // The judge's own confidence is read for commits (a sure one closes);
    // an agent's report only ever proposes, so it is not used.
    for (idx, why, _sure) in crate::git_watch::parse_verdict(&raw, open.len()) {
        let (task_id, description) = &open[idx];
        if storage.agent_job_reported_finished(task_id, description, &evidence, &why, agent_name) {
            println!("[agents] {description} looks finished by {agent_name} -- proposed");
        }
    }
}

// ---------------------------------------------------------------------
// Ask Jelly and the voice agent see and steer the agents

static APP: OnceLock<AppHandle> = OnceLock::new();

/// The app, for code with no handle of its own (a chat's status line).
pub fn app() -> Option<&'static AppHandle> {
    APP.get()
}

/// Kept at launch, so a tool called from Ask Jelly (which has no handle)
/// can tell the open chat its turns changed.
pub fn remember_app(app: &AppHandle) {
    let _ = APP.set(app.clone());
}

/// Runs a request to the line from a thread of its own and waits for it,
/// bounded. Ask Jelly's tools are plain functions on a blocking thread;
/// this never runs inside the async runtime (a nested block_on panics).
pub(crate) fn wait<T: Send + 'static>(fut: impl std::future::Future<Output = T> + Send + 'static, secs: u64) -> Option<T> {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(crate::rt::block_on(fut));
    });
    rx.recv_timeout(std::time::Duration::from_secs(secs)).ok()
}

async fn agents_now() -> Result<Vec<Agent>, String> {
    if crate::own_ai::server_off() {
        let app = APP.get().ok_or(crate::own_ai::NEEDS_ACCOUNT)?;
        return Ok(local_list(&app.state::<Storage>()));
    }
    let Some(token) = crate::backend::session_token() else {
        return Err(crate::own_ai::or_account("Not signed in.").into());
    };
    let res = client().get(base()).bearer_auth(token).send().await.map_err(net_err)?;
    if !res.status().is_success() {
        return Err(err_of(res).await);
    }
    #[derive(Deserialize)]
    struct Body {
        agents: Vec<WireAgent>,
    }
    let body: Body = res.json().await.map_err(|e| format!("could not read the server's answer: {e}"))?;
    let key = data_key().ok();
    note_default(&body.agents);
    // A coding job running here makes its agent busy, as in `agents_list`,
    // so one agent per loop sees it (2026-11-24).
    Ok(body
        .agents
        .into_iter()
        .map(|w| {
            let mut a = open_agent(w, key.as_ref());
            crate::coding::with_coding(&mut a);
            a
        })
        .collect())
}

/// The agents as fetched in the last few seconds. One spoken request ran
/// list_agents, then message_agent, each fetching the list again at about
/// 2 s a time (Talk self-test, 2026-11-04). Dropped whenever an agent is
/// made, messaged or stopped from here.
static RECENT_LIST: std::sync::Mutex<Option<(std::time::Instant, Vec<Agent>)>> = std::sync::Mutex::new(None);
const RECENT_LIST_FOR: std::time::Duration = std::time::Duration::from_secs(20);

fn agents_recent() -> Option<Result<Vec<Agent>, String>> {
    if let Some((at, list)) = RECENT_LIST.lock().unwrap().as_ref() {
        if at.elapsed() < RECENT_LIST_FOR {
            return Some(Ok(list.clone()));
        }
    }
    let fetched = wait(agents_now(), 10)?;
    if let Ok(list) = &fetched {
        *RECENT_LIST.lock().unwrap() = Some((std::time::Instant::now(), list.clone()));
        crate::agent_context::remember(list);
        keep_last(list);
    }
    Some(fetched)
}

fn forget_recent_list() {
    *RECENT_LIST.lock().unwrap() = None;
}

/// The agent the person means by a name: exact, then a prefix, then a
/// word inside. Names the others when there is no match.
fn find_agent(name: &str) -> Result<Agent, String> {
    let agents = agents_recent().unwrap_or_else(|| Err("the server took too long".into()))?;
    let want = name.trim().to_lowercase();
    let pick = agents
        .iter()
        .find(|a| a.name.to_lowercase() == want)
        .or_else(|| agents.iter().find(|a| a.name.to_lowercase().starts_with(&want)))
        .or_else(|| agents.iter().find(|a| a.name.to_lowercase().contains(&want)))
        .cloned();
    pick.ok_or_else(|| {
        let names: Vec<String> = agents.iter().map(|a| a.name.clone()).collect();
        if names.is_empty() { "There are no agents yet; make_agent makes one.".to_string() } else { format!("No agent called {name:?}. The agents: {}.", names.join(", ")) }
    })
}

/// An agent's id by its name, for the developer's door (dev_door.rs).
#[cfg(debug_assertions)]
pub fn dev_agent_id(name: &str) -> Result<String, String> {
    find_agent(name).map(|a| a.id)
}

fn state_line(a: &Agent) -> String {
    let state = match a.state.as_str() { "working" => "working", "waiting" => "waiting for the user", "paused" => "paused", _ => "idle" };
    let last = a.last_line.as_deref().filter(|l| !l.trim().is_empty()).map(|l| format!(" Last: {l}")).unwrap_or_default();
    let brief: String = a.brief.chars().take(140).collect();
    format!("- {} ({state}){}{last}", a.name, if brief.is_empty() { String::new() } else { format!(": {brief}") })
}

/// How many past jobs are shown beside an agent.
const JOBS_SHOWN: usize = 5;

/// What an agent has been asked to do, newest first, from its chat: briefs
/// say what it was made for, these say what it has really done
/// (2026-11-06: "order as usual" could not find the agent that ordered last
/// time, because the list showed only its brief).
fn past_jobs(turns: &[AgentTurn], limit: usize) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for t in turns.iter().rev().filter(|t| t.role == "user" && t.text.split_whitespace().count() > 3) {
        let job: String = t.text.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(110).collect();
        if !out.iter().any(|j| j.eq_ignore_ascii_case(&job)) {
            out.push(job);
        }
        if out.len() == limit {
            break;
        }
    }
    out
}

/// `past_jobs` for an agent, from the chat kept on this Mac.
fn jobs_of(id: &str) -> Vec<String> {
    match APP.get() {
        Some(app) => past_jobs(&load_turns(&app.state::<Storage>(), id), JOBS_SHOWN),
        None => Vec::new(),
    }
}

/// What Ask Jelly is told about the default agent, under the list.
fn chief_line(name: &str) -> String {
    format!("\n{name} is their default agent, the chief of staff: it takes any job no other agent is for, does it itself or gives it to the right agent, and can make an agent for a new kind of work. A job no agent above is for goes to {name} with message_agent.")
}

pub fn tool_list_agents() -> String {
    match agents_recent() {
        Some(Ok(agents)) if agents.is_empty() => "The user has no agents yet. make_agent makes one from a name and a brief.".into(),
        Some(Ok(agents)) => {
            let lines = agents.iter().map(|a| {
                let jobs = jobs_of(&a.id);
                if jobs.is_empty() { state_line(a) } else { format!("{}\n  Jobs it has been given, newest first: {}", state_line(a), jobs.join(" | ")) }
            });
            let chief = default_of(&agents, default_agent_id().as_deref()).map(|c| chief_line(&c.name)).unwrap_or_default();
            let has = if crate::own_ai::server_off() { "its own chat under Agents in the sidebar, and works on their AI on this computer" } else { "its own browser and chat under Agents in the sidebar" };
            format!("The user's agents (each has {has}). For \"as usual\", \"like last time\" or a repeat of anything, try the agent that did it before first:\n{}{chief}", lines.collect::<Vec<_>>().join("\n"))
        }
        Some(Err(e)) => format!("Could not list the agents: {e}"),
        None => "Could not list the agents: the server took too long.".into(),
    }
}

pub fn tool_agent_status(name: &str) -> String {
    let a = match find_agent(name) { Ok(a) => a, Err(e) => return e };
    // No account: no job on a server, only its chat on this computer.
    if crate::own_ai::server_off() {
        let working = if a.state == "working" { "Working on a message now, on their AI on this computer; its answer will show in its chat." } else { "No job running." };
        let last = APP.get().map(|app| render_reply(&load_turns(&app.state::<Storage>(), &a.id).into_iter().rev().take(2).collect::<Vec<_>>().into_iter().rev().collect::<Vec<_>>())).unwrap_or_default();
        return format!("{}\n{working}\nIts last words: {last}", state_line(&a));
    }
    let id = a.id.clone();
    let fetched = wait(async move {
        let Some(token) = crate::backend::session_token() else { return Err(crate::own_ai::or_account("Not signed in.").to_string()) };
        let res = client().get(format!("{}/{id}/status", base())).bearer_auth(token).send().await.map_err(net_err)?;
        if !res.status().is_success() { return Err(err_of(res).await); }
        res.json::<serde_json::Value>().await.map_err(|e| e.to_string())
    }, 10);
    let v = match fetched { Some(Ok(v)) => v, Some(Err(e)) => return format!("Could not read {}'s status: {e}", a.name), None => return "The server took too long.".into() };
    let mut out = vec![state_line(&a)];
    if let Some(t) = v.get("task").filter(|t| !t.is_null()) {
        let s = |k: &str| t.get(k).and_then(|x| x.as_str()).unwrap_or("").to_string();
        let n = |k: &str| t.get(k).and_then(|x| x.as_i64()).unwrap_or(0);
        let over = matches!(s("state").as_str(), "done" | "failed" | "stopped");
        let now = chrono::Utc::now().timestamp_millis();
        let mins = |k: &str| if n(k) > 0 { ((now - n(k)).max(0) / 60_000) as i64 } else { 0 };
        let mut line = format!("Current job: {} on {} -- {}; step {}", s("goal"), s("site"), s("state").replace('_', " "), n("step"));
        if !over { line.push_str(&format!("; {} min on this site, {} min since the job began", mins("started_at"), mins("job_started_at"))); }
        if !s("awaiting").is_empty() { line.push_str(&format!(" (WAITING FOR THE USER: {})", s("awaiting"))); }
        if !s("outcome").is_empty() { line.push_str(&format!(". Outcome: {}", s("outcome"))); }
        out.push(line);
        // The job's working notes (2026-10-14): what it set out to do, what
        // it has in hand, and what it judged at its last review.
        if !s("plan").is_empty() { out.push(format!("Its plan:\n{}", s("plan"))); }
        if let Some(results) = t.get("results").and_then(|x| x.as_array()).filter(|r| !r.is_empty()) {
            let lines: Vec<String> = results.iter().rev().take(8).filter_map(|x| x.as_str()).map(|x| format!("- {x}")).collect();
            out.push(format!("Results so far ({}):\n{}", results.len(), lines.join("\n")));
        }
        // A list job's checklist and what its last step did (2026-10-15).
        if let Some(items) = t.get("items").and_then(|x| x.as_array()).filter(|x| !x.is_empty()) {
            let count = |st: &str| items.iter().filter(|i| i.get("state").and_then(|s| s.as_str()) == Some(st)).count();
            let lines: Vec<String> = items
                .iter()
                .take(40)
                .filter_map(|i| {
                    let name = i.get("name")?.as_str()?;
                    let st = i.get("state")?.as_str()?;
                    let note = i.get("note").and_then(|n| n.as_str()).unwrap_or("");
                    Some(if note.is_empty() { format!("- {name}: {st}") } else { format!("- {name}: {st} ({note})") })
                })
                .collect();
            out.push(format!("Checklist: {} done, {} blocked, {} in progress, {} to do\n{}", count("done"), count("blocked"), count("doing"), count("todo"), lines.join("\n")));
        }
        if !s("effect").is_empty() {
            out.push(format!("What its last step did: {}", s("effect")));
        }
        if let Some(r) = t.get("review").filter(|r| !r.is_null()) {
            let rs = |k: &str| r.get(k).and_then(|x| x.as_str()).unwrap_or("").to_string();
            let working = r.get("working").and_then(|x| x.as_bool()).unwrap_or(true);
            let mut rv = format!("Its last review (at step {}): has {} Left: {}. Its way is {}.", r.get("step").and_then(|x| x.as_i64()).unwrap_or(0), rs("have"), if rs("left").is_empty() { "unclear".into() } else { rs("left") }, if working { "working" } else { "NOT working" });
            if !rs("better").is_empty() { rv.push_str(&format!(" A better way it sees: {}", rs("better"))); }
            out.push(rv);
        }
        if let Some(steps) = t.get("steps").and_then(|x| x.as_array()) {
            let recent: Vec<String> = steps.iter().rev().take(5).filter_map(|x| x.get("what").and_then(|w| w.as_str()).map(str::to_string)).collect();
            if !recent.is_empty() { out.push(format!("Recent steps (newest first): {}", recent.join("; "))); }
        }
        // A video job has no clock at all: an edit runs till it completes.
        if !over && t.get("edits").and_then(|x| x.as_bool()).unwrap_or(false) {
            out.push(format!("How long it may take: a video job in Edits has no time limit. It has taken {} steps in {} minutes; it works until the cut is done, stops only when the user stops it or it needs their answer, and asks for their yes before any export. Say what it has done and what is left rather than promising a time.", n("step"), mins("started_at").max(1)));
        } else if !over {
            out.push(format!("How long it may take: there is no fixed time for a browser job. It has taken {} steps in {} minutes; it reviews its own way every 12 steps, and at 15 minutes on a site it either says where it is or asks the user how to go on. Say what it has done and what is left rather than promising a time.", n("step"), mins("started_at").max(1)));
        }
    } else if !crate::coding::any_running(&a.id) {
        out.push("No job running.".into());
    }
    // Its coding jobs run on this Mac, not on the server.
    let coding = crate::coding::status_lines(&a.id, 5);
    if !coding.is_empty() {
        out.push(format!("Its coding jobs on this Mac, newest first:\n{}", coding.join("\n")));
    }
    if let Some(tr) = v.get("trace").and_then(|x| x.as_array()).filter(|x| !x.is_empty()) {
        let lines: Vec<String> = tr
            .iter()
            .filter_map(|e| {
                let n = e.get("n")?.as_i64()?;
                let did: Vec<&str> = e.get("did")?.as_array()?.iter().filter_map(|d| d.as_str()).collect();
                let changed = match e.get("changed").and_then(|c| c.as_bool()) { Some(true) => "changed the page", Some(false) => "CHANGED NOTHING", None => "-" };
                Some(format!("step {n}: {} => {changed}", did.join(" + ")))
            })
            .collect();
        out.push(format!("Its last steps (oldest first):\n{}", lines.join("\n")));
    }
    if let Some(q) = v.get("queue").and_then(|x| x.as_array()).filter(|q| !q.is_empty()) {
        let lines: Vec<String> = q.iter().enumerate().filter_map(|(i, x)| Some(format!("{}. {}", i + 1, x.get("goal")?.as_str()?))).collect();
        out.push(format!("Queued to run after this, in order:\n{}", lines.join("\n")));
    }
    // What it delivered (its report cards), from this Mac's copy of its
    // chat: Ask Jelly can quote a list back to it or to the user (live
    // 2026-10-14: a 12-name list the agent "could not see").
    if let Some(app) = APP.get() {
        let turns = load_turns(&app.state::<Storage>(), &a.id);
        let reports: Vec<String> = turns
            .iter()
            .rev()
            .filter(|t| t.card.as_ref().and_then(|c| c.get("kind")).and_then(|k| k.as_str()) == Some("report"))
            .take(2)
            .filter_map(|t| {
                let c = t.card.as_ref()?;
                Some(format!("[{}] {}\n{}", t.at.get(..16).unwrap_or(&t.at).replace('T', " "), c.get("title")?.as_str()?, c.get("text")?.as_str()?.chars().take(2_500).collect::<String>()))
            })
            .collect();
        if !reports.is_empty() {
            out.push(format!("Its reports (what it delivered, newest first; quote from here when the user refers to 'the list' or 'the draft'):\n{}", reports.join("\n\n")));
        }
    }
    if let Some(tasks) = v.get("tasks").and_then(|x| x.as_array()) {
        let past: Vec<String> = tasks.iter().take(5).filter_map(|x| Some(format!("{} ({})", x.get("title")?.as_str()?, x.get("state")?.as_str()?))).collect();
        if !past.is_empty() { out.push(format!("Recent jobs: {}", past.join("; "))); }
    }
    out.join("\n")
}

/// What a reply looks like to the model: the words, and a question's
/// lettered choices so it can be relayed and answered.
fn render_reply(turns: &[AgentTurn]) -> String {
    let mut out = Vec::new();
    // Progress lines ("Searching the web: ...") are the agent working, not
    // its answer; a report is relayed in full, not by its title alone
    // (2026-10-15: research answers come as reports).
    for t in turns.iter().filter(|t| t.role == "agent" && t.step != Some(true) && t.ack != Some(true)) {
        if !t.text.trim().is_empty() {
            out.push(t.text.trim().to_string());
        }
        let kind = t.card.as_ref().and_then(|c| c.get("kind")).and_then(|k| k.as_str()).unwrap_or("");
        if kind == "report" {
            if let Some(body) = t.card.as_ref().and_then(|c| c.get("text")).and_then(|v| v.as_str()) {
                out.push(body.chars().take(3_000).collect());
            }
        }
        if kind == "secure_form" {
            out.push("It needs the user to fill a secure form (a number, code or password) in its own chat; they can open it under Agents.".into());
        }
        if let Some(chips) = t.chips.as_ref().filter(|c| !c.is_empty()) {
            let shown: Vec<String> = chips.iter().filter(|c| !c.value.starts_with("__")).enumerate().map(|(i, c)| format!("{}. {}", (b'A' + i as u8) as char, c.label)).collect();
            if !shown.is_empty() { out.push(format!("Choices it offers: {}", shown.join(" · "))); }
        }
    }
    if out.is_empty() { "It took that in and said nothing yet; it carries on in its chat.".into() } else { out.join(" ") }
}

/// A message to an agent, as if typed in its chat: an instruction, an
/// answer to its question, a steer. The reply comes back for the model to
/// relay. A YES that would spend money is passed on only when the user
/// said so themselves in this turn (`confirmed_by_user`): money never
/// moves on a model's reading.
pub fn tool_message_agent(storage: &Storage, name: &str, text: &str, confirmed_by_user: bool, said: &str) -> String {
    let text = text.trim();
    if text.is_empty() { return "Nothing to send.".into(); }
    let looks_like_yes = regex_yes(text);
    if looks_like_yes && !confirmed_by_user {
        return "Not sent: a YES to an agent can place an order or a payment, so it is passed on only when the user said yes themselves in this turn (then call again with confirmed_by_user true), or they can answer in the agent's own chat.".into();
    }
    let a = match find_agent(name) { Ok(a) => a, Err(e) => return e };
    // A job goes only to an agent made for that kind of job, or one already
    // working on it (live 2026-11-04: an FIR for a lost licence went to App
    // Growth because no new agent could be made). For every user, from Ask,
    // Talk and Dream alike; a short answer to the agent's own question passes.
    if !confirmed_by_user {
        if let Some(no) = wrong_agent(&a, text, said) {
            return no;
        }
    }
    if let Some(no) = held_by_another(storage, &a, text) {
        return no;
    }
    // No account: done on this computer; the answer comes in its chat.
    if crate::own_ai::server_off() {
        forget_recent_list();
        let Some(app) = APP.get() else { return format!("Could not reach {}.", a.name) };
        return match crate::local_agents::send(app, &a.id, text, None) {
            Ok(_) => format!("{} is working on it on their AI on this computer; its answer will show in its chat.", a.name),
            Err(e) => format!("Not sent to {}: {e}", a.name),
        };
    }
    let id = a.id.clone();
    MESSAGING.lock().unwrap().push(id.clone());
    struct Done(String);
    impl Drop for Done {
        fn drop(&mut self) {
            MESSAGING.lock().unwrap().retain(|m| *m != self.0);
        }
    }
    let _done = Done(id.clone());
    forget_recent_list();
    let body_text = text.to_string();
    let mine = AgentTurn { id: uuid::Uuid::new_v4().to_string(), role: "user".into(), text: text.to_string(), chips: None, card: None, image: None, step: None, mark: None, ack: None, at: chrono::Utc::now().to_rfc3339() };
    merge_turns(storage, &id, vec![mine]);
    // The person's own words beside what Jelly sent, for a coding job this
    // starts (2026-11-27: jobs started with the agent's brief only).
    crate::job_context::note_handoff(storage, &id, text, said);
    let sent = wait(async move {
        let Some(token) = crate::backend::session_token() else { return Err(crate::own_ai::or_account("Not signed in.").to_string()) };
        let res = client().post(format!("{}/{id}/message", base())).bearer_auth(token).json(&serde_json::json!({ "text": body_text })).send().await.map_err(net_err)?;
        if !res.status().is_success() { return Err(err_of(res).await); }
        #[derive(Deserialize)]
        struct Body { turns: Vec<AgentTurn> }
        res.json::<Body>().await.map(|b| b.turns).map_err(|e| e.to_string())
    }, 40);
    match sent {
        Some(Ok(turns)) => {
            {
                let mut seen = announced().lock().unwrap();
                for t in &turns {
                    seen.insert(t.id.clone());
                }
            }
            merge_turns(storage, &a.id, turns.clone());
            if let Some(app) = APP.get() {
                let _ = app.emit("agent-turns-changed", &a.id);
                link_to_loop(app, &a.id, &a.name, text);
            }
            // A long turn goes on after the request (research): its answer
            // arrives in the agent's chat, not here.
            let said = render_reply(&turns);
            if said.trim().is_empty() { format!("{} is working on it; its answer will show in its chat.", a.name) } else { format!("{} replied: {said}", a.name) }
        }
        Some(Err(e)) => format!("Could not reach {}: {e}", a.name),
        None => format!("{} is still thinking; its reply will show in its chat.", a.name),
    }
}

pub(crate) const LINK_SYSTEM: &str = crate::named_prompt!("agents.link_system", "Say whether a job given to an AI agent is the same work as one of the person's numbered open to-dos. A question about a to-do, or different work on the same subject, is not the same work. Respond with JSON only: {\"loop\": the to-do's number, or 0}");

/// A job asked for in a chat finds its open loop, so it is not a second
/// item: the model reads whether the job is one of the open loops, and the
/// agent becomes that loop's owner unless another busy agent holds it. On
/// its own thread, after the job is sent, so nothing waits on it.
pub fn link_to_loop(app: &AppHandle, agent_id: &str, agent_name: &str, text: &str) {
    if text.split_whitespace().count() <= 6 {
        return;
    }
    let (app, agent_id, agent_name, text) = (app.clone(), agent_id.to_string(), agent_name.to_string(), text.to_string());
    // A job this message started began after the agent's turn did; one
    // started more than a few minutes ago is another job.
    let asked_at = crate::jobs::now_ms() - 5 * 60_000;
    std::thread::spawn(move || {
        let storage = app.state::<Storage>();
        let mut open: Vec<_> = storage.list_tasks().into_iter().filter(|t| t.status == "open" || t.status == "snoozed").collect();
        open.sort_by_key(|t| std::cmp::Reverse(t.created_at));
        open.truncate(40);
        if open.is_empty() {
            return;
        }
        let list = open.iter().enumerate().map(|(i, t)| format!("{}. {}{}", i + 1, t.description, t.contact.as_deref().map(|c| format!(" (with {c})")).unwrap_or_default())).collect::<Vec<_>>().join("\n");
        let prompt = format!("THE JOB: {}\n\nTHE OPEN TO-DOS:\n{list}", text.chars().take(800).collect::<String>());
        let Ok(raw) = crate::openai::generate_json(LINK_SYSTEM, &prompt, "agent_link_loop") else { return };
        let n = (|| {
            let v: serde_json::Value = serde_json::from_str(raw.get(raw.find('{')?..=raw.rfind('}')?)?).ok()?;
            v.get("loop")?.as_u64()
        })()
        .unwrap_or(0) as usize;
        let Some(task) = n.checked_sub(1).and_then(|i| open.get(i)) else { return };
        let agents = agents_recent().and_then(|r| r.ok()).unwrap_or_default();
        let agent_name = if agent_name.is_empty() { agents.iter().find(|a| a.id == agent_id).map(|a| a.name.clone()).unwrap_or_default() } else { agent_name };
        if agent_name.is_empty() {
            return;
        }
        if let Some(other) = crate::loop_owner::held_by_other(&storage, &task.id, Some(&agent_id), &agents, &[]) {
            println!("[agents] \"{}\" stays with {other}", task.description);
            return;
        }
        crate::loop_owner::claim(&storage, &task.id, &agent_id, &agent_name);
        println!("[agents] {agent_name}'s job is the open loop \"{}\"", task.description);
        let _ = app.emit("tasks-changed", ());
        // The coding job this message started is the loop's work, so the
        // loop shows the job's state (2026-11-27: tasks given to Code
        // Helper showed "no status"). The job starts during the agent's
        // turn, so it is there by now or a moment later.
        for _ in 0..12 {
            if crate::coding::tie_newest_job(&agent_id, &task.id, asked_at) {
                let _ = app.emit("tasks-changed", ());
                break;
            }
            std::thread::sleep(std::time::Duration::from_secs(5));
        }
    });
}

/// Coding jobs running or waiting on this Mac that no loop is tied to,
/// looked at once each (2026-11-27: two tasks given to Code Helper
/// by voice showed no status, and one was closed by an old commit seconds
/// after it was given). The model reads which to-do each job is, as a job
/// asked for in a chat finds its loop; the candidates include a task a
/// commit closed within minutes of being made, which is reopened when it
/// is the job's, since the commit could not have done work not yet given.
/// A job that just finished with a change, no loop tied to it: looked at
/// now, even if an earlier look found none (2026-11-27: a finished change
/// sat untied for 25 days, so its loop was coded three more times).
/// Called on the job's own thread.
pub fn tie_job_now(app: &AppHandle, job_id: &str) {
    let storage = app.state::<Storage>();
    let mut tried: Vec<String> = serde_json::from_str(&storage.get_string_setting(TIE_TRIED, "[]")).unwrap_or_default();
    tried.retain(|j| j != job_id);
    storage.set_string_setting(TIE_TRIED, &serde_json::to_string(&tried).unwrap_or_default());
    tie_untied_jobs(app);
}

const TIE_TRIED: &str = "coding_jobs_tie_tried";

pub fn tie_untied_jobs(app: &AppHandle) {
    const TRIED: &str = TIE_TRIED;
    let storage = app.state::<Storage>();
    let mut tried: Vec<String> = serde_json::from_str(&storage.get_string_setting(TRIED, "[]")).unwrap_or_default();
    let jobs = crate::coding::untied_jobs(2 * 24 * 3600_000);
    let jobs: Vec<_> = jobs.into_iter().filter(|(id, _, _)| !tried.contains(id)).collect();
    if jobs.is_empty() {
        return;
    }
    let progress: std::collections::HashMap<String, crate::storage::TaskProgress> = storage.list_task_progress_with_closed().into_iter().map(|p| (p.task_id.clone(), p)).collect();
    let closed_by_old_commit = |t: &crate::storage::Task| {
        t.status == "done"
            && t.completed_by.as_deref() == Some("auto")
            && progress.get(&t.id).is_some_and(|p| p.signal_kind.as_deref() == Some("commit") && p.signal_at.is_some_and(|at| at - t.created_at < 15 * 60_000))
    };
    let mut candidates: Vec<crate::storage::Task> = storage.list_tasks().into_iter().filter(|t| t.status == "open" || t.status == "snoozed" || closed_by_old_commit(t)).collect();
    candidates.sort_by_key(|t| std::cmp::Reverse(t.created_at));
    candidates.truncate(40);
    for (job_id, agent_id, task_text) in jobs {
        tried.push(job_id.clone());
        storage.set_string_setting(TRIED, &serde_json::to_string(&tried).unwrap_or_default());
        if candidates.is_empty() {
            continue;
        }
        let list = candidates.iter().enumerate().map(|(i, t)| format!("{}. {}", i + 1, t.description)).collect::<Vec<_>>().join("\n");
        let prompt = format!("THE JOB: {}\n\nTHE OPEN TO-DOS:\n{list}", task_text.chars().take(800).collect::<String>());
        let Ok(raw) = crate::openai::generate_json(LINK_SYSTEM, &prompt, "agent_link_loop") else { continue };
        let n = (|| {
            let v: serde_json::Value = serde_json::from_str(raw.get(raw.find('{')?..=raw.rfind('}')?)?).ok()?;
            v.get("loop")?.as_u64()
        })()
        .unwrap_or(0) as usize;
        let Some(task) = n.checked_sub(1).and_then(|i| candidates.get(i)).cloned() else { continue };
        if task.status == "done" {
            storage.reopen_task(&task.id);
            println!("[agents] reopened \"{}\": an old commit closed it, and an agent's job is doing it", task.description);
        }
        if crate::coding::tie_job(&job_id, &task.id) {
            println!("[agents] job {} is the loop \"{}\"", &job_id[..8.min(job_id.len())], task.description);
            let _ = app.emit("tasks-changed", ());
        }
        let _ = agent_id;
    }
}

const SAME_JOB_SYSTEM: &str = crate::named_prompt!("agents.same_job_system", "Say whether a message to an AI agent asks it to do the same job as one of the numbered to-dos, which other agents are already doing. A question about a to-do, or different work on the same subject, is not the same job. Respond with JSON only: {\"same\": the to-do's number, or 0}");

/// One agent per loop: a job that is a loop another agent is busy with is not
/// sent. The model reads whether it is that job; with no such loop, no call.
fn held_by_another(storage: &Storage, a: &Agent, text: &str) -> Option<String> {
    if text.split_whitespace().count() <= 6 {
        return None;
    }
    let agents = agents_recent().and_then(|r| r.ok())?;
    let held = crate::loop_owner::held_elsewhere(storage, &a.id, &agents);
    if held.is_empty() {
        return None;
    }
    let list = held.iter().enumerate().map(|(i, (t, n))| format!("{}. {t} (with {n})", i + 1)).collect::<Vec<_>>().join("\n");
    let prompt = format!("THE MESSAGE: {}\n\nTHE TO-DOS:\n{list}", text.chars().take(800).collect::<String>());
    let raw = crate::openai::generate_json(SAME_JOB_SYSTEM, &prompt, "agent_same_job").ok()?;
    let v: serde_json::Value = serde_json::from_str(raw.get(raw.find('{')?..=raw.rfind('}')?)?).ok()?;
    let n = v.get("same")?.as_u64()? as usize;
    let (title, name) = held.get(n.checked_sub(1)?)?;
    println!("[agents] not sent to {}: {name} is already on \"{title}\"", a.name);
    Some(format!("Not sent: {name} is already working on \"{title}\", and one agent works on a to-do at a time. Tell them it is with {name}; to change it, message {name}."))
}

/// Why `text` must not go to `a`, when it is a job for another kind of agent.
fn wrong_agent(a: &Agent, text: &str, said: &str) -> Option<String> {
    if text.split_whitespace().count() <= 6 {
        return None;
    }
    // Named by them: final, and never left to a model's reading (self-test
    // 2026-11-06: "use the Order food agent to book a table" was refused).
    if they_named(&a.name, said) {
        println!("[agents] {} was named by them: sent", a.name);
        return None;
    }
    // The default agent is for whatever no other agent is for: any job
    // may go to it.
    let default_id = default_agent_id();
    if default_id.as_deref() == Some(a.id.as_str()) {
        return None;
    }
    let Some((false, why)) = job_fits(a, text, said) else { return None };
    println!("[agents] not sent to {}: {why}", a.name);
    let chief = agents_recent().and_then(|r| r.ok()).and_then(|all| default_of(&all, default_id.as_deref()).map(|c| c.name.clone()));
    Some(wrong_agent_words(&a.name, &a.brief, &why, chief.as_deref()))
}

/// The refusal Ask Jelly reads when a job is another kind of work than the
/// agent's: with a default agent, the job goes to it when none can be made.
/// Pure, for the tests.
fn wrong_agent_words(name: &str, brief: &str, why: &str, chief: Option<&str>) -> String {
    let next = match chief {
        Some(c) => format!("Make an agent for it with make_agent; if that is not possible, give it to {c} with message_agent: {c} does it itself or gives it to the right agent."),
        None => "Make an agent for it with make_agent; if that is not possible, ask them which agent to use.".to_string(),
    };
    format!(
        "Not sent: {name} is for {}, and this job is a different kind of work ({why}). {next} If they name this one, call again: their choice is final.",
        if brief.trim().is_empty() { "other work".to_string() } else { brief.chars().take(140).collect::<String>() }
    )
}

/// What Ask Jelly reads when no more agents can be made. With a default
/// agent the job goes to it, never to an unrelated agent and never nowhere
/// (2026-11-28: at twelve agents a website listing went to Code
/// Helper). `others`: the plan's agents, least used first. Pure, for the tests.
fn at_limit_words(count: usize, others: &[String], chief: Option<&str>) -> String {
    match chief {
        Some(c) => format!(
            "Not made: they already have {count} agents, the most their plan allows. Do NOT give this job to another agent unless that agent's brief is truly for this kind of work. Give it to {c} with message_agent, with the whole job: {c} is their default agent, and does it itself or gives it to the right agent. Tell them {c} has it. If they want an agent of its own for this, ask which one to replace (least used first: {}).",
            others.join(", ")
        ),
        None => format!(
            "Not made: they already have {count} agents, the most their plan allows. Do NOT give this job to another agent unless that agent's brief is truly for this kind of work. Tell them plainly, and ask whether to replace one they use least (oldest first: {}), or to give it to an agent that already does this kind of work if one does.",
            others.join(", ")
        ),
    }
}

/// Whether their last line names this agent, as whole words. Only the last:
/// an earlier job for it says nothing about this one (self-test 2026-11-06). A name is
/// who, not what they meant, so it is matched here; a misheard name is left
/// to `job_fits`, which reads what they said.
fn they_named(agent: &str, said: &str) -> bool {
    let plain = |s: &str| format!(" {} ", s.to_lowercase().split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).collect::<Vec<_>>().join(" "));
    let name = plain(agent);
    name.trim().len() > 1 && said.lines().rev().find(|l| l.starts_with("User")).is_some_and(|l| plain(l).contains(&name))
}

/// `tool_message_agent`'s checks with nothing sent, for Talk's self-test:
/// the reply is made up after a send's usual wait.
pub fn tool_message_agent_dry(name: &str, text: &str, said: &str) -> String {
    let a = match find_agent(name) { Ok(a) => a, Err(e) => return e };
    if let Some(no) = wrong_agent(&a, text, said) {
        return no;
    }
    std::thread::sleep(std::time::Duration::from_secs(9));
    format!("{} replied: Got it, I am working on it and will report back.", a.name)
}

fn regex_yes(text: &str) -> bool {
    let t = text.trim().trim_end_matches(['.', '!']).to_lowercase();
    matches!(t.as_str(), "yes" | "y" | "ok" | "okay" | "sure" | "confirm" | "go ahead" | "do it" | "place it" | "pay" | "haan" | "ha" | "ho" | "yes please" | "yes, place it")
}

/// The agent a stop card is for, by its own name, and what it is doing
/// when it is working: its newest job, else its last line.
pub fn stop_card_words(name: &str) -> Result<(String, String), String> {
    let a = find_agent(name)?;
    let doing = match a.state.as_str() {
        "working" | "waiting" | "paused" => jobs_of(&a.id).into_iter().next().or_else(|| a.last_line.clone()).unwrap_or_default(),
        _ => String::new(),
    };
    Ok((a.name, doing.chars().take(200).collect()))
}

/// Why an agent cannot be made, said before its card is shown: the same
/// words `tool_make_agent` says. `None`: the card can ask.
pub fn make_agent_refusal(name: &str, brief: &str) -> Option<String> {
    let (name, brief) = (name.trim(), brief.trim());
    if name.is_empty() || brief.is_empty() {
        return Some("An agent needs a short name and a brief (what it does, what it may use, what it never does).".into());
    }
    let names: Vec<String> = if crate::own_ai::server_off() {
        APP.get().map(|app| crate::local_agents::list(&app.state::<Storage>()).into_iter().map(|a| a.name).collect()).unwrap_or_default()
    } else {
        // Not reachable now: the press finds out, and says so.
        agents_recent().and_then(|r| r.ok()).unwrap_or_default().into_iter().map(|a| a.name).collect()
    };
    names.into_iter().find(|n| n.eq_ignore_ascii_case(name)).map(|same| format!("There is already an agent called {same}; message it instead."))
}

pub fn tool_stop_agent(name: &str) -> String {
    let a = match find_agent(name) { Ok(a) => a, Err(e) => return e };
    if crate::own_ai::server_off() {
        let Some(app) = APP.get() else { return format!("Could not stop {}.", a.name) };
        forget_recent_list();
        return if crate::local_agents::stop(&app.state::<Storage>(), &a.id) { format!("Stopped {}. Nothing was sent.", a.name) } else { format!("{} was not working on anything.", a.name) };
    }
    let id = a.id.clone();
    let r = wait(async move {
        let Some(token) = crate::backend::session_token() else { return Err(crate::own_ai::or_account("Not signed in.").to_string()) };
        let res = client().post(format!("{}/{id}/stop", base())).bearer_auth(token).json(&serde_json::json!({})).send().await.map_err(net_err)?;
        if !res.status().is_success() { return Err(err_of(res).await); }
        Ok(())
    }, 20);
    match r {
        Some(Ok(())) => { forget_recent_list(); if let Some(app) = APP.get() { let _ = app.emit("agents-changed", ()); } format!("Stopped {}. Nothing was paid.", a.name) }
        Some(Err(e)) => format!("Could not stop {}: {e}", a.name),
        None => "The server took too long.".into(),
    }
}

/// The jelly tints (AgentJelly.tsx), for an agent made from Ask Jelly.
const TINTS: [&str; 8] = ["#ff6a3d", "#9b7bff", "#36c5f0", "#9be15d", "#ffb84d", "#3b82f6", "#e879f9", "#fb7185"];

/// A tint for a new agent beside `n` others (dream.rs).
pub fn tint_for(n: usize) -> String {
    TINTS[n % TINTS.len()].to_string()
}

pub fn tool_make_agent(name: &str, brief: &str) -> String {
    let (name, brief) = (name.trim(), brief.trim());
    if name.is_empty() || brief.is_empty() { return "An agent needs a short name and a brief (what it does, what it may use, what it never does).".into(); }
    // No account: made on this computer, with no limit to how many.
    if crate::own_ai::server_off() {
        let Some(app) = APP.get() else { return "Could not make the agent just now.".into() };
        let storage = app.state::<Storage>();
        let existing = crate::local_agents::list(&storage);
        if let Some(same) = existing.iter().find(|a| a.name.eq_ignore_ascii_case(name)) {
            return format!("There is already an agent called {}; message it instead.", same.name);
        }
        let a = crate::local_agents::create(&storage, name, &tint_for(existing.len()), brief, true);
        forget_recent_list();
        let _ = app.emit("agents-changed", ());
        return format!("Made the agent {}. It is under Agents in the sidebar and works on their AI on this computer; message_agent gives it its first job.", a.name);
    }
    let Ok(key) = data_key() else { return "Agents are not set up on this Mac yet (open Agents in the sidebar once).".into() };
    let existing = agents_recent().and_then(|r| r.ok()).unwrap_or_default();
    if let Some(same) = existing.iter().find(|a| a.name.eq_ignore_ascii_case(name)) {
        return format!("There is already an agent called {}; message it instead.", same.name);
    }
    let used: Vec<String> = existing.iter().map(|a| a.mark.to_lowercase()).collect();
    let mark = TINTS.iter().find(|t| !used.contains(&t.to_string())).copied().unwrap_or(TINTS[existing.len() % TINTS.len()]);
    let body = serde_json::json!({
        "name": name, "mark": mark, "brief_blob": seal(&key, &serde_json::json!({ "brief": brief })),
        "may_google": true, "may_inbox": true, "may_card": false, "may_memory": true,
    });
    let made = wait(async move {
        let Some(token) = crate::backend::session_token() else { return Err(crate::own_ai::or_account("Not signed in.").to_string()) };
        let res = client().post(base()).bearer_auth(token).json(&body).send().await.map_err(net_err)?;
        if !res.status().is_success() { return Err(err_of(res).await); }
        res.json::<WireAgent>().await.map_err(|e| e.to_string())
    }, 20);
    match made {
        Some(Ok(w)) => { forget_recent_list(); if let Some(app) = APP.get() { let _ = app.emit("agents-changed", ()); } format!("Made the agent {}. It is under Agents in the sidebar; message_agent gives it its first job.", w.name) }
        Some(Err(e)) if e.contains("up to") || e.contains("too_many") => {
            // At the plan's limit: the job never goes to an unrelated agent
            // instead (live 2026-11-04). The default agent takes it; it is
            // never counted and never offered for replacing.
            let default_id = default_agent_id();
            let mut list: Vec<&Agent> = counted(&existing, default_id.as_deref());
            list.sort_by(|a, b| a.last_at.as_deref().unwrap_or("").cmp(b.last_at.as_deref().unwrap_or("")));
            let names: Vec<String> = list.iter().take(6).map(|a| format!("{} ({})", a.name, a.last_at.as_deref().map(|t| format!("last used {}", &t[..t.len().min(10)])).unwrap_or_else(|| "never used".into()))).collect();
            at_limit_words(list.len(), &names, default_of(&existing, default_id.as_deref()).map(|c| c.name.as_str()))
        }
        Some(Err(e)) => format!("Could not make the agent: {e}"),
        None => "The server took too long.".into(),
    }
}

const FIT_SYSTEM: &str = crate::named_prompt!("agents.fit_system", "You get an AGENT (one of the user's AI agents), ITS BRIEF, WHAT IT IS DOING OR LAST SAID, WHAT THEY SAID and THE MESSAGE meant for it. Label the message, and the agent itself, by kind of work. Use exactly one of these kinds for each: shopping (ordering or buying anything from any shop or site, food or not, and checking orders, carts or an account at a shop), booking (tables, travel, appointments), research, writing, marketing, coding, official (police, government, legal, forms), other. A shop named in a brief does not change the kind. follow_up: the message only answers a question the agent asked (a new job is never that). chose_this_agent: their last line in WHAT THEY SAID picks out this one agent, by its name (even a little misheard) or as \"that agent\" (\"one of my agents\" picks out none). Respond with JSON only: {\"agent_kind\": \"...\", \"job_kind\": \"...\", \"follow_up\": true|false, \"chose_this_agent\": true|false}");

/// Whether a job belongs with this agent, read by a model from its brief,
/// what it is doing and what they said. Judged by the kind of work, with a
/// shop in the brief no fence (it may have ordered elsewhere before).
/// Past jobs are left out on purpose:
/// shown here, a police report once handed to App Growth by mistake became
/// a reason to give it the next one (self-test 2026-11-06). They help Jelly
/// find the agent (`tool_list_agents`), and naming one is final. None when
/// it could not be asked (then it is sent).
pub(crate) fn job_fits(a: &Agent, text: &str, said: &str) -> Option<(bool, String)> {
    let prompt = format!(
        "AGENT: {}\nITS BRIEF: {}\nWHAT IT IS DOING OR LAST SAID: {}\nWHAT THEY SAID: {}\nTHE MESSAGE: {}",
        a.name,
        a.brief.chars().take(800).collect::<String>(),
        a.last_line.as_deref().unwrap_or("nothing yet"),
        if said.trim().is_empty() { "not known" } else { said },
        text.chars().take(800).collect::<String>()
    );
    let raw = crate::openai::generate_json(FIT_SYSTEM, &prompt, "agent_fit").ok()?;
    let v: serde_json::Value = serde_json::from_str(raw.get(raw.find('{')?..=raw.rfind('}')?)?).ok()?;
    println!("[agents] fit of {}: {}", a.name, v);
    fit_from(&v, a.state == "waiting")
}

/// The labels compared here, not left to a yes or no from the model: asked
/// for a verdict it said "an order, but from MuscleBlaze, not PowerBowl" one
/// time in six (self-test 2026-11-06). The same two labels mean the same
/// answer every time.
fn fit_from(v: &serde_json::Value, waiting: bool) -> Option<(bool, String)> {
    let flag = |k: &str| v.get(k).and_then(|b| b.as_bool()).unwrap_or(false);
    let (agent, job) = (v.get("agent_kind")?.as_str()?.trim().to_lowercase(), v.get("job_kind")?.as_str()?.trim().to_lowercase());
    // An answer only counts while the agent is really waiting for one.
    Some((agent == job || (waiting && flag("follow_up")) || flag("chose_this_agent"), format!("this is {job} work, and the agent does {agent} work")))
}

// ---------------------------------------------------------------------
// Routines: jobs an agent runs by itself on a schedule (2026-10-14)

#[derive(Clone, Debug, Serialize)]
pub struct AgentRoutine {
    pub id: String,
    pub label: String,
    pub goal: String,
    pub every: String,
    pub enabled: bool,
    pub next_run_at: String,
    pub last_run_at: Option<String>,
    /// What each run may do ("read", "draft", "act"), when it was set with
    /// one; older routines have none and the panel says nothing.
    pub may: Option<String>,
    /// Runs only while this Mac is on and connected.
    pub mac_only: bool,
}

fn every_text(minutes: Option<i64>, daily_at: Option<&str>) -> String {
    if let Some(t) = daily_at {
        return format!("daily at {t}");
    }
    let m = minutes.unwrap_or(0);
    if m > 0 && m % 1440 == 0 {
        return if m == 1440 { "every day".into() } else { format!("every {} days", m / 1440) };
    }
    if m > 0 && m % 60 == 0 {
        return if m == 60 { "every hour".into() } else { format!("every {} hours", m / 60) };
    }
    format!("every {m} minutes")
}

#[tauri::command]
pub async fn agent_routines(id: String) -> Result<Vec<AgentRoutine>, String> {
    // No account: its routines and check-backs on this computer (local_routines.rs).
    if crate::own_ai::server_off() {
        return Ok(crate::local_routines::list_view(&APP.get().ok_or(crate::own_ai::NEEDS_ACCOUNT)?.state::<Storage>(), &id));
    }
    let Some(token) = crate::backend::session_token() else {
        return Ok(Vec::new());
    };
    let res = client().get(format!("{}/{id}/routines", base())).bearer_auth(token).send().await.map_err(net_err)?;
    if !res.status().is_success() {
        return Err(err_of(res).await);
    }
    #[derive(Deserialize)]
    struct Row {
        id: String,
        label: String,
        blob: String,
        every_minutes: Option<i64>,
        daily_at: Option<String>,
        enabled: bool,
        next_run_at: String,
        last_run_at: Option<String>,
    }
    #[derive(Deserialize)]
    struct Body {
        routines: Vec<Row>,
    }
    let body: Body = res.json().await.map_err(|e| e.to_string())?;
    let key = data_key().ok();
    Ok(body
        .routines
        .into_iter()
        .map(|r| {
            let sealed = key.as_ref().and_then(|k| unseal(k, &r.blob));
            let text = |f: &str| sealed.as_ref().and_then(|v| v.get(f).and_then(|g| g.as_str()).map(str::to_string));
            AgentRoutine {
                goal: text("goal").unwrap_or_default(),
                may: text("may").filter(|m| matches!(m.as_str(), "read" | "draft" | "act")),
                mac_only: sealed.as_ref().and_then(|v| v.get("mac_only").and_then(|m| m.as_bool())).unwrap_or(false),
                every: every_text(r.every_minutes, r.daily_at.as_deref()),
                id: r.id, label: r.label, enabled: r.enabled, next_run_at: r.next_run_at, last_run_at: r.last_run_at,
            }
        })
        .collect())
}

/// A routine's runs, skipped runs and waits for the Mac, as the server kept
/// them (each routine's status and recent
/// runs). Nothing is made up here: what was not kept is not shown.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RoutineRunRow {
    pub routine_id: String,
    pub at: String,
    pub state: String,
    #[serde(default)]
    pub text: String,
    /// Whether the run said its result in the chat; absent on older runs.
    #[serde(default)]
    pub told: Option<bool>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RoutineSkipRow {
    pub routine_id: String,
    pub at: String,
    pub why: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RoutineMacWait {
    pub routine_id: String,
    pub since: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct AgentRoutineRuns {
    #[serde(default, rename(deserialize = "results"))]
    pub runs: Vec<RoutineRunRow>,
    #[serde(default)]
    pub skipped: Vec<RoutineSkipRow>,
    #[serde(default)]
    pub waiting_for_mac: Vec<RoutineMacWait>,
}

#[tauri::command]
pub async fn agent_routine_runs(id: String) -> Result<AgentRoutineRuns, String> {
    if crate::own_ai::server_off() {
        return Ok(crate::local_routines::runs_view(&APP.get().ok_or(crate::own_ai::NEEDS_ACCOUNT)?.state::<Storage>(), &id));
    }
    let Some(token) = crate::backend::session_token() else {
        return Ok(AgentRoutineRuns::default());
    };
    let res = client().get(format!("{}/{id}/results", base())).bearer_auth(token).send().await.map_err(net_err)?;
    if !res.status().is_success() {
        return Err(err_of(res).await);
    }
    res.json().await.map_err(|e| {
        println!("[agents] routine runs unreadable: {e}");
        "Its runs could not be read just now.".to_string()
    })
}

/// Run now: one run at once, its schedule unchanged.
#[tauri::command]
pub async fn agent_routine_run(id: String, routine_id: String) -> Result<(), String> {
    if crate::own_ai::server_off() {
        return crate::local_routines::run_now(APP.get().ok_or(crate::own_ai::NEEDS_ACCOUNT)?, &id, &routine_id);
    }
    let Some(token) = crate::backend::session_token() else {
        return Err(crate::own_ai::or_account("Sign in first.").into());
    };
    let res = client().patch(format!("{}/{id}/routines/{routine_id}", base())).bearer_auth(token).json(&serde_json::json!({ "run": true })).send().await.map_err(net_err)?;
    if !res.status().is_success() {
        return Err(err_of(res).await);
    }
    Ok(())
}

#[tauri::command]
pub async fn agent_routine_set(id: String, routine_id: String, enabled: bool) -> Result<(), String> {
    if crate::own_ai::server_off() {
        return crate::local_routines::set_enabled_now(&APP.get().ok_or(crate::own_ai::NEEDS_ACCOUNT)?.state::<Storage>(), &id, &routine_id, enabled);
    }
    let Some(token) = crate::backend::session_token() else {
        return Err(crate::own_ai::or_account("Sign in first.").into());
    };
    let res = client().patch(format!("{}/{id}/routines/{routine_id}", base())).bearer_auth(token).json(&serde_json::json!({ "enabled": enabled })).send().await.map_err(net_err)?;
    if !res.status().is_success() {
        return Err(err_of(res).await);
    }
    Ok(())
}

#[tauri::command]
pub async fn agent_routine_delete(id: String, routine_id: String) -> Result<(), String> {
    if crate::own_ai::server_off() {
        return crate::local_routines::delete(&APP.get().ok_or(crate::own_ai::NEEDS_ACCOUNT)?.state::<Storage>(), &id, &routine_id);
    }
    let Some(token) = crate::backend::session_token() else {
        return Err(crate::own_ai::or_account("Sign in first.").into());
    };
    let res = client().delete(format!("{}/{id}/routines/{routine_id}", base())).bearer_auth(token).send().await.map_err(net_err)?;
    if !res.status().is_success() {
        return Err(err_of(res).await);
    }
    Ok(())
}

/// Every named prompt in this file, for the registry test.
#[cfg(test)]
pub(crate) fn named_prompts() -> Vec<String> {
    vec![LINK_SYSTEM.to_string(), SAME_JOB_SYSTEM.to_string(), FIT_SYSTEM.to_string()]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn turn(id: &str, role: &str, text: &str, at: &str) -> AgentTurn {
        AgentTurn { id: id.into(), role: role.into(), text: text.into(), chips: None, card: None, image: None, step: None, mark: None, ack: None, at: at.into() }
    }

    /// 2026-10-20: "Hey check for new connections on linkedin" showed
    /// twice, once as kept here while sending and once as the server's copy.
    #[test]
    fn a_sent_message_shows_once() {
        let s = Storage::in_memory_for_tests();
        merge_turns(&s, "a1", vec![turn("local-1", "user", "Hey check for new connections on linkedin", "2026-10-20T18:31:00Z")]);
        let all = merge_turns(
            &s,
            "a1",
            vec![
                turn("srv-9", "user", "Hey check for new connections on linkedin", "2026-10-20T18:31:01Z"),
                turn("srv-10", "agent", "I'll check my notes first.", "2026-10-20T18:31:05Z"),
            ],
        );
        assert_eq!(all.iter().filter(|t| t.role == "user").count(), 1);
        assert_eq!(all[0].id, "srv-9");
        // The same words sent again much later are a new message.
        let again = merge_turns(&s, "a1", vec![turn("srv-11", "user", "Hey check for new connections on linkedin", "2026-10-20T19:31:00Z")]);
        assert_eq!(again.iter().filter(|t| t.role == "user").count(), 2);
    }
}

/// The default agent, "Jelly".
#[cfg(test)]
mod default_agent_tests {
    use super::*;

    fn agent(id: &str, name: &str) -> Agent {
        Agent { id: id.into(), name: name.into(), mark: String::new(), may_google: false, may_inbox: false, may_card: false, may_memory: false, agent_email: None, state: "idle".into(), last_line: None, last_at: None, created_at: String::new(), updated_at: String::new(), brief: String::new() }
    }

    #[test]
    fn it_is_listed_first_found_by_its_mark_and_not_one_of_the_plans_agents() {
        let list = vec![agent("a", "Code Helper"), agent("j", "Chief"), agent("b", "App Growth")];
        // Renamed: found by the id the server marked, never by a name.
        let first = default_first(list.clone(), Some("j"));
        assert_eq!(first.iter().map(|a| a.id.as_str()).collect::<Vec<_>>(), vec!["j", "a", "b"]);
        assert_eq!(default_of(&list, Some("j")).map(|a| a.name.as_str()), Some("Chief"));
        assert_eq!(counted(&list, Some("j")).iter().map(|a| a.id.as_str()).collect::<Vec<_>>(), vec!["a", "b"]);
        // An account without one yet (an older server): the list as it was.
        assert_eq!(default_first(list.clone(), None), list);
        assert!(default_of(&list, None).is_none());
        assert_eq!(counted(&list, None).len(), 3);
        // An agent the person happened to call Jelly is not it.
        assert!(default_of(&[agent("x", "Jelly")], Some("j")).is_none());
    }

    #[test]
    fn a_job_no_agent_is_for_goes_to_jelly_when_none_can_be_made() {
        let others = vec!["Old One (never used)".to_string(), "Code Helper (last used 2026-11-20)".to_string()];
        let with = at_limit_words(12, &others, Some("Jelly"));
        assert!(with.contains("Give it to Jelly with message_agent"), "{with}");
        assert!(with.contains("Do NOT give this job to another agent unless that agent's brief is truly for this kind of work"), "{with}");
        assert!(with.contains("they already have 12 agents"), "{with}");
        // Without a default agent: the person chooses, as before.
        let without = at_limit_words(12, &others, None);
        assert!(without.contains("ask whether to replace one they use least") && !without.contains("message_agent"), "{without}");
        // A wrong agent is refused, and the job is pointed at Jelly.
        let no = wrong_agent_words("Code Helper", "Makes code changes.", "this is marketing work, and the agent does coding work", Some("Jelly"));
        assert!(no.starts_with("Not sent: Code Helper is for Makes code changes."), "{no}");
        assert!(no.contains("give it to Jelly with message_agent"), "{no}");
        assert!(wrong_agent_words("Code Helper", "", "x", None).contains("ask them which agent to use"));
        assert!(chief_line("Jelly").contains("A job no agent above is for goes to Jelly"));
    }
}

#[cfg(test)]
mod job_tests {
    use super::*;

    fn turn(role: &str, text: &str) -> AgentTurn {
        AgentTurn { id: text.into(), role: role.into(), text: text.into(), chips: None, card: None, image: None, step: None, mark: None, ack: None, at: String::new() }
    }

    /// The kind of work decides, whichever shop it is.
    #[test]
    fn fit_compares_the_kinds() {
        let v = |a: &str, j: &str, f: bool, c: bool| serde_json::json!({ "agent_kind": a, "job_kind": j, "follow_up": f, "chose_this_agent": c });
        assert!(fit_from(&v("shopping", "shopping", false, false), false).unwrap().0);
        assert!(fit_from(&v("Shopping ", "shopping", false, false), false).unwrap().0);
        assert!(!fit_from(&v("marketing", "official", false, false), false).unwrap().0);
        assert!(fit_from(&v("marketing", "official", true, false), true).unwrap().0);
        assert!(!fit_from(&v("marketing", "official", true, false), false).unwrap().0);
        assert!(fit_from(&v("shopping", "booking", false, true), false).unwrap().0);
        assert!(fit_from(&serde_json::json!({ "fits": false }), false).is_none());
    }

    /// Their choice of agent is final.
    #[test]
    fn naming_an_agent_is_found_in_their_own_lines_only() {
        let said = "User (9 s ago): Hmm\nJelly (6 s ago): Which agent?\nUser (2 s ago): Use the Order food agent to book a table.";
        assert!(they_named("Order food", said));
        assert!(!they_named("Order food", "User (9 s ago): Use the Order food agent.\nUser (2 s ago): Have one of my agents file a report."));
        assert!(!they_named("Food", "Jelly (1 s ago): Food is ready.\nUser (0 s ago): thanks"));
        assert!(!they_named("Order", "User: please reorder it"));
        assert!(!they_named("Order food", ""));
    }

    /// "order as usual" must be able to see the job.
    #[test]
    fn past_jobs_are_what_they_asked_newest_first() {
        let turns = vec![
            turn("user", "Order the salad from PowerBowl for lunch"),
            turn("agent", "Ordered, it arrives at one"),
            turn("user", "yes"),
            turn("user", "Order the chocolate whey from MuscleBlaze again"),
            turn("user", "order the chocolate whey from  muscleblaze again"),
        ];
        let jobs = past_jobs(&turns, 5);
        assert_eq!(jobs.len(), 2, "{jobs:?}");
        assert!(jobs[0].to_lowercase().contains("muscleblaze"));
        assert!(jobs[1].contains("PowerBowl"));
        assert_eq!(past_jobs(&turns, 1).len(), 1);
    }
}
