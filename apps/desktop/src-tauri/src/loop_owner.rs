//! One agent per open loop: never several agents working on the same
//! thing. The agent a loop was handed to holds it while that
//! agent is busy (working or waiting for the person's OK). Once it is idle,
//! or gone, or the loop is closed, another agent may take the loop.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use crate::agents::Agent;
use crate::storage::Storage;

const KEY: &str = "loop_owners";

/// The end of the refusal, so Dream can tell "held" from other failures.
pub const HELD: &str = " is already working on this.";

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct Owner {
    pub agent_id: String,
    pub agent_name: String,
    pub at: i64,
}

pub(crate) fn owners(storage: &Storage) -> HashMap<String, Owner> {
    serde_json::from_str(&storage.get_string_setting(KEY, "{}")).unwrap_or_default()
}

/// The open loop's holder, kept with the time; closed loops are dropped.
pub fn claim(storage: &Storage, task_id: &str, agent_id: &str, agent_name: &str) {
    claim_at(storage, task_id, agent_id, agent_name, crate::jobs::now_ms());
}

/// `claim`, for a hand-over that happened at a known time (the default
/// agent gave the loop on, and this Mac learned of it later).
pub fn claim_at(storage: &Storage, task_id: &str, agent_id: &str, agent_name: &str, at: i64) {
    let mut all = owners(storage);
    all.retain(|id, _| storage.get_task(id).is_some_and(|t| t.status == "open" || t.status == "snoozed"));
    // An agent takes one loop at a time, so its newest loop is the one it holds.
    all.retain(|_, o| o.agent_id != agent_id);
    all.insert(task_id.to_string(), Owner { agent_id: agent_id.into(), agent_name: agent_name.into(), at });
    storage.set_string_setting(KEY, &serde_json::to_string(&all).unwrap_or_default());
}

// ---- given by Jelly --------------------------------------------------------------------------------

const GIVEN_KEY: &str = "loop_given";

/// Jelly gave this loop to an agent it chose, and why:
/// the Dream page says "<Agent>, given by Jelly" with a Why
/// line. Kept per loop for the hand-over it was recorded for.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct Given {
    /// The agent that has the loop now.
    pub agent_id: String,
    /// Who gave it, by the name it goes by ("Jelly").
    pub by: String,
    /// One plain line on why this agent.
    pub why: String,
    pub at: i64,
    /// The hand-over this one replaced (the time the default agent got the
    /// loop); 0 when Jelly picked the agent in the first place.
    #[serde(default)]
    pub from_at: i64,
}

pub(crate) fn given(storage: &Storage) -> HashMap<String, Given> {
    serde_json::from_str(&storage.get_string_setting(GIVEN_KEY, "{}")).unwrap_or_default()
}

/// One short plain line a person reads: one line, no dashes, a full stop.
pub fn why_line(raw: &str) -> String {
    let s: String = raw.split_whitespace().collect::<Vec<_>>().join(" ").replace(" \u{2014} ", ", ").replace(" \u{2013} ", ", ").replace(['\u{2014}', '\u{2013}'], ", ");
    let s: String = s.trim().chars().take(200).collect();
    if s.is_empty() || s.ends_with(['.', '!', '?']) { s } else { format!("{s}.") }
}

/// Keeps who gave a loop to its agent, and why; closed loops are dropped.
pub fn note_given(storage: &Storage, task_id: &str, g: Given) {
    let mut all = given(storage);
    all.retain(|id, _| storage.get_task(id).is_some_and(|t| t.status == "open" || t.status == "snoozed"));
    all.insert(task_id.to_string(), Given { why: why_line(&g.why), ..g });
    storage.set_string_setting(GIVEN_KEY, &serde_json::to_string(&all).unwrap_or_default());
}

/// The default agent's hand-on of one loop, if it gave the loop on: the
/// newest one in the loop's own window (`from` to `to`, ms) to another
/// agent. A hand-over that quoted the loop (Dream's, and "Who does it")
/// counts only when the message Jelly was answering names the loop
/// (`by_title`); a job asked in its chat has no such line, and its time
/// decides. Pure, for the tests.
pub fn moved<'a>(handoffs: &'a [crate::agents::Handoff], holder_id: &str, title: &str, from: i64, to: i64, by_title: bool) -> Option<(&'a crate::agents::Handoff, i64)> {
    let title = title.trim();
    handoffs
        .iter()
        .rev()
        .filter(|h| !h.to_id.is_empty() && h.to_id != holder_id)
        .filter_map(|h| Some((h, chrono::DateTime::parse_from_rfc3339(&h.at).ok()?.timestamp_millis())))
        .find(|(h, at)| *at >= from && *at < to && (!by_title || (!title.is_empty() && h.asked.contains(title))))
}

/// The agent's work on this loop came to nothing (`loop_settle.rs`): the
/// loop is free for another agent. Only its own claim goes.
pub fn release(storage: &Storage, task_id: &str, agent_id: &str) {
    let mut all = owners(storage);
    if all.get(task_id).is_some_and(|o| o.agent_id == agent_id) {
        all.remove(task_id);
        storage.set_string_setting(KEY, &serde_json::to_string(&all).unwrap_or_default());
    }
}

/// The name of another agent that holds this loop now, if any.
/// `busy_now`: agents given a job a moment ago whose state may not show it yet.
pub fn holder(owner: Option<&Owner>, agents: &[Agent], asking: Option<&str>, busy_now: &[String]) -> Option<String> {
    let o = owner?;
    if asking == Some(o.agent_id.as_str()) {
        return None;
    }
    let a = agents.iter().find(|a| a.id == o.agent_id)?;
    (a.state != "idle" || busy_now.contains(&a.id)).then(|| a.name.clone())
}

/// Another busy agent holding this open loop, by name.
pub fn held_by_other(storage: &Storage, task_id: &str, asking: Option<&str>, agents: &[Agent], busy_now: &[String]) -> Option<String> {
    let open = storage.get_task(task_id).is_some_and(|t| t.status == "open" || t.status == "snoozed");
    if !open {
        return None;
    }
    holder(owners(storage).get(task_id), agents, asking, busy_now)
}

/// Open loops held by busy agents other than `asking`: (loop title, holder name).
pub fn held_elsewhere(storage: &Storage, asking: &str, agents: &[Agent]) -> Vec<(String, String)> {
    owners(storage)
        .iter()
        .filter_map(|(task_id, o)| {
            let t = storage.get_task(task_id).filter(|t| t.status == "open" || t.status == "snoozed")?;
            let name = holder(Some(o), agents, Some(asking), &[])?;
            Some((t.description, name))
        })
        .collect()
}

/// One loop's state, worked out from today's records and never stored:
/// "open", "working", "needs_ok", "stopped", "only_you" or "done".
/// "stopped": its agent's coding job ended with something to look at and
/// did not finish, so it is not waiting for approval.
#[derive(Clone, Debug, Default, Serialize, PartialEq)]
pub struct LoopState {
    pub task_id: String,
    pub state: &'static str,
    /// The agent that has it, by name.
    pub owner: Option<String>,
    /// Why Jelly left it to them, in Jelly's words ("only_you"), or what a
    /// connected app said it did ("needs_ok" from a hand in).
    pub why: Option<String>,
    /// The connected app (Cursor, Claude) whose record the state shows, so
    /// the list names it and not Jelly.
    pub app: Option<String>,
    /// The settle step judged the agent's work not done: its line, so the
    /// pane says why and not "It is a draft".
    pub did_not_finish: Option<String>,
    /// When a coding job says the state, its card's state (work_card.rs):
    /// "working" | "plan" | "ready" | "stopped".
    pub work: Option<&'static str>,
    /// That job.
    pub job_id: Option<String>,
}

/// Dream's reasons that leave a loop to the person.
/// "no_agent_needed": Dream judged it is the person's own to do, so no
/// agent is put on it.
const ONLY_YOU: [&str; 5] = ["needs_say", "skip", "depends", "needs_setup", "no_agent_needed"];

/// What the records say, read for one loop.
pub struct Facts<'a> {
    pub status: &'a str,
    /// task_progress state: "in_progress", "looks_finished", "done".
    pub progress: Option<&'a str>,
    /// Dream's hand-over state ("started", "drafted", ...) and its agent's state now.
    pub made: Option<(&'a str, Option<&'a str>)>,
    /// The holder's state now, for a loop handed over outside Dream.
    pub owner: Option<&'a str>,
    /// Dream's reason for leaving it.
    pub left: Option<&'a str>,
    /// A connected app's record (`bot_handin.rs`): "handed_in" or "working".
    pub bot: Option<&'a str>,
    /// The settle step's word on the hand-over (`loop_settle.rs`): the work
    /// running as it last saw it ("working", "needs_ok"), else its verdict
    /// ("completed", "needs_ok", "not_done").
    pub settled: Option<&'a str>,
    /// Handed over minutes ago, before the settle step could look.
    pub fresh: bool,
    /// The loop's coding job on this Mac (`coding::loop_jobs`): "working",
    /// "review" (its change or plan really waits for approval), "stopped"
    /// (it ended unfinished) or "pushed". What the job says is the loop's
    /// state while it runs and while its change waits (before, a task given
    /// to the coding agent showed no status).
    pub job: Option<&'a str>,
}

/// What the hand-over to Jelly's own agent says, when it says anything.
/// Only then does the loop show that agent as having it.
fn handed_word(f: &Facts) -> Option<&'static str> {
    // An agent at work, or waiting on them, says so. An idle agent is not
    // "ready for your OK" by itself: its job may have
    // finished, failed or truly wait, and the settle step's word decides.
    let handed = |st: Option<&str>| match st {
        Some("working") => Some("working"),
        Some("waiting") => Some("needs_ok"),
        _ => match f.settled {
            Some("working") => Some("working"),
            Some("needs_ok" | "completed") => Some("needs_ok"),
            Some(_) => None,
            None if f.fresh && st.is_some() => Some("working"),
            None => None,
        },
    };
    match f.made {
        Some(("drafted", _)) => return Some("needs_ok"),
        Some(("started", st)) => {
            if let Some(s) = handed(st) {
                return Some(s);
            }
        }
        _ => {}
    }
    f.owner.and_then(|st| handed(Some(st)))
}

/// Whether the agent is named on the loop: it is at it, its result waits,
/// or the loop is done. A released claim or work that came to nothing
/// names no one (an agent was once named on a loop whose work had been
/// stopped).
pub fn agent_has_it(f: &Facts, state: &str) -> bool {
    state == "done" || (matches!(state, "working" | "needs_ok" | "stopped") && (handed_word(f) == Some(state) || job_word(f) == Some(state)))
}

/// What the loop's coding job says, when it is running, waits for them,
/// or ended unfinished (a job that did not finish once read as waiting
/// for approval, under the judge's "not done" line).
fn job_word(f: &Facts) -> Option<&'static str> {
    match f.job {
        Some("working") => Some("working"),
        Some("review") => Some("needs_ok"),
        Some("stopped") => Some("stopped"),
        _ => None,
    }
}

/// The line under a loop, from what says its state. A job's own facts when
/// the job says the state; else a connected app's summary or the settle
/// step's line, and never its "not done" line as a reason to approve.
/// Pure, for the tests.
pub fn why_of(state: &str, job: Option<&crate::coding::LoopJob>, left: Option<&str>, bot: Option<&str>, settled: Option<&str>, not_done: bool) -> Option<String> {
    let own = |s: Option<&str>| s.map(str::to_string);
    match state {
        "only_you" => own(left),
        "stopped" => job.and_then(|j| j.why.clone()),
        "needs_ok" => match job {
            Some(j) => j.why.clone(),
            None => own(bot).or_else(|| own(settled).filter(|_| !not_done)),
        },
        "open" if not_done => own(settled),
        _ => None,
    }
}

pub fn state_of(f: &Facts) -> &'static str {
    if f.status == "done" {
        return "done";
    }
    if let Some(s) = job_word(f) {
        return s;
    }
    if f.progress == Some("looks_finished") {
        return "needs_ok";
    }
    // Another app took it from Smart Jelly: what it
    // handed in waits for their OK, and while it is at it the loop is its.
    match f.bot {
        Some("handed_in") => return "needs_ok",
        Some("working") => return "working",
        _ => {}
    }
    if let Some(s) = handed_word(f) {
        return s;
    }
    // Work the activity matcher tied to the loop counts only while the
    // settle step has not judged the hand-over: work judged not done must
    // not show as worked on or working.
    if f.progress == Some("in_progress") && !matches!(f.settled, Some("not_done" | "completed")) {
        return "working";
    }
    if f.left.is_some_and(|r| ONLY_YOU.contains(&r)) {
        return "only_you";
    }
    "open"
}

/// The loops that wait for the person's approval with these agents, by
/// id: the move into the open build keeps them waiting (carry_from_pro.rs).
pub(crate) fn waiting_with(storage: &Storage, agents: &[Agent]) -> Vec<String> {
    states_with(storage, agents).into_iter().filter(|s| s.state == "needs_ok").map(|s| s.task_id).collect()
}

/// How many loops wait for the person's approval now, from the agents as
/// last fetched (carry_on.rs says how many came over waiting).
pub fn waiting_count(storage: &Storage) -> usize {
    let agents = crate::agents::last_agents().unwrap_or_default();
    states_with(storage, &agents).iter().filter(|s| s.state == "needs_ok").count()
}

/// Every open, snoozed and done loop's state, for the list and the tray.
/// Answers from the agents list already in memory and fetches a fresh one
/// behind it, so the Working and Ready columns never wait to load. Only the first call after launch,
/// before any list was fetched, waits on the relay.
#[tauri::command(async)]
pub async fn loop_states(app: tauri::AppHandle) -> Result<Vec<LoopState>, String> {
    use tauri::Manager;
    let started = std::time::Instant::now();
    let (agents, from_memory) = match crate::agents::last_agents() {
        Some(list) => {
            refresh_agents_behind(&app, list.clone());
            (list, true)
        }
        None => (crate::agents::agents_list(app.clone()).await.unwrap_or_default(), false),
    };
    let fetched_ms = started.elapsed().as_millis();
    let states = states_with(&app.state::<Storage>(), &agents);
    let line = format!(
        "[loops] states in {} ms ({} loops; agents {})",
        started.elapsed().as_millis(),
        states.len(),
        if from_memory { "from memory".to_string() } else { format!("fetched in {fetched_ms} ms") }
    );
    println!("{line}");
    crate::db_lock::note_timing(&line);
    Ok(states)
}

static REFRESHING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static LAST_REFRESH: std::sync::atomic::AtomicI64 = std::sync::atomic::AtomicI64::new(0);
/// A screen asks for states on every change; one fetch in a few seconds is plenty.
const REFRESH_EVERY_MS: i64 = 5_000;

/// Fetches the agents behind the answer just given. When what the states
/// read (who, and what each is doing) changed, "agents-changed" makes the
/// board, Open Loops and the agent pages read again.
fn refresh_agents_behind(app: &tauri::AppHandle, used: Vec<Agent>) {
    use std::sync::atomic::Ordering;
    use tauri::Emitter;
    let now = crate::jobs::now_ms();
    if now - LAST_REFRESH.load(Ordering::SeqCst) < REFRESH_EVERY_MS || REFRESHING.swap(true, Ordering::SeqCst) {
        return;
    }
    LAST_REFRESH.store(now, Ordering::SeqCst);
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        if let Ok(fresh) = crate::agents::agents_list(app.clone()).await {
            if !crate::agents::same_for_loops(&used, &fresh) {
                let _ = app.emit("agents-changed", ());
            }
        }
        REFRESHING.store(false, Ordering::SeqCst);
    });
}

/// Every loop's state from local records and the given agents list.
/// Each open loop's state and who has it, in plain words, from the agents
/// last read (never waits on the network): for the tools that list loops,
/// so "how is X going" gets the same answer the lists show (before, those
/// lists carried no holder or state).
pub fn state_words(storage: &Storage) -> HashMap<String, String> {
    let agents = crate::agents::last_agents().unwrap_or_default();
    states_with(storage, &agents)
        .into_iter()
        .map(|s| {
            let who = s.owner.clone().or_else(|| s.app.clone());
            let what = match s.state {
                "working" => format!("{} is working on it", who.as_deref().unwrap_or("An agent")),
                "needs_ok" => format!("done by {}, waiting for their approval", who.as_deref().unwrap_or("an agent")),
                "stopped" => format!("{} stopped before finishing it; not ready for approval", who.as_deref().unwrap_or("An agent")),
                "only_you" => "theirs to do".to_string(),
                "done" => "done".to_string(),
                _ => "not started".to_string(),
            };
            (s.task_id, what)
        })
        .collect()
}

fn states_with(storage: &Storage, agents: &[Agent]) -> Vec<LoopState> {
    let tasks = storage.list_tasks();
    let progress: HashMap<String, String> = storage.list_task_progress_with_closed().into_iter().map(|p| (p.task_id, p.state)).collect();
    let report = crate::dream::report(storage);
    // Every pass, not only the last: a loop Dream gave an agent days ago is
    // still that agent's, as the loop's own pane says ("Code Helper made this").
    let earlier = crate::dream::history(storage);
    let held = owners(storage);
    let given_on = given(storage);
    let bots = crate::bot_handin::marks(storage);
    let now = crate::jobs::now_ms();
    let agent_of = |id: &str| agents.iter().find(|a| a.id == id);
    // Each loop's hand-over and what the settle step last made of it.
    let handovers = crate::loop_settle::handovers(storage);
    let settled = crate::loop_settle::all(storage);
    let jobs = crate::coding::loop_jobs();
    // When they discarded the work on a loop (`dream::dismiss`): nothing
    // made, claimed or judged before then holds the loop any more.
    let aside = crate::dream::set_aside(storage);
    tasks
        .into_iter()
        .filter(|t| matches!(t.status.as_str(), "open" | "snoozed" | "done"))
        .map(|t| {
            // A code hand-over made something only when a job for the loop
            // ran on this computer; otherwise nothing waits for an OK.
            let made = crate::dream::made_for(&report, &earlier, &t.id).filter(|m| m.kind != "code" || crate::coding::job_for_loop(&m.task_id, &m.title, m.at));
            let since = aside.get(&t.id).copied().unwrap_or(i64::MIN);
            let made = made.filter(|m| m.at > since);
            let made = made.as_ref();
            let made_agent = made.and_then(|m| m.agent_id.as_deref()).and_then(agent_of);
            let holder = held.get(&t.id).filter(|o| o.at > since).and_then(|o| agent_of(&o.agent_id));
            // A loop Jelly gave on is the agent's that has it now, not the
            // default agent's Dream first handed it to.
            let made_agent = made_agent.filter(|a| !given_on.get(&t.id).is_some_and(|g| g.from_at > 0 && g.agent_id != a.id && holder.is_some_and(|h| h.id == g.agent_id)));
            let left = report.left.iter().find(|l| l.task_id == t.id);
            let bot = bots.fact(&t, now);
            let handover = handovers.get(&t.id).filter(|h| h.at > since);
            // The verdict on this hand-over; one that freed the loop is kept
            // after its claim went, so New says why.
            let settle = settled.get(&t.id).filter(|s| handover.map_or(s.verdict.as_deref() == Some("not_done"), |h| s.is_for(h)));
            // An agent's state is about this loop only while it is the
            // newest one that agent was given.
            let current = |a: &Agent| handover.map_or(true, |h| h.agent_id != a.id || crate::loop_settle::is_current(&t.id, h, &handovers));
            let made_state = made_agent.map(|a| if current(a) { a.state.as_str() } else { "idle" });
            let owner_state = holder.map(|a| if current(a) { a.state.as_str() } else { "idle" });
            let facts = Facts {
                status: &t.status,
                progress: progress.get(&t.id).map(|s| s.as_str()),
                made: made.map(|m| (m.state.as_str(), made_state)),
                owner: owner_state,
                left: left.map(|l| l.reason.as_str()),
                bot: bot.as_ref().map(|b| b.0),
                settled: settle.and_then(|s| s.word()),
                fresh: handover.is_some_and(|h| now - h.at < crate::loop_settle::FRESH_MS),
                job: jobs.get(&t.id).map(|j| j.state),
            };
            let state = state_of(&facts);
            // The app's name only while its record is what the state shows.
            let bot = bot.filter(|_| state == "needs_ok" || state == "working");
            let app = bot.as_ref().map(|b| b.1.clone());
            // The agent whose job it is, when the job says the state.
            let by_job = jobs.get(&t.id).filter(|_| job_word(&facts) == Some(state));
            let job_agent = by_job.and_then(|j| agent_of(&j.agent_id));
            let agent = agent_has_it(&facts, state).then(|| job_agent.or(made_agent).or(holder).map(|a| a.name.clone()).or_else(|| made.and_then(|m| m.agent_name.clone()))).flatten();
            let owner = app.clone().or(agent);
            // What waits for them, or why the agent's work came to nothing.
            let settled_why = settle.and_then(|s| s.why.clone());
            let not_done = settle.is_some_and(|s| s.verdict.as_deref() == Some("not_done"));
            let why = why_of(state, by_job, left.map(|l| l.why.as_str()), bot.as_ref().and_then(|b| b.2.as_deref()), settled_why.as_deref(), not_done);
            let did_not_finish = settled_why.filter(|_| not_done && (state == "open" || state == "only_you"));
            LoopState { task_id: t.id, state, owner, why, app, did_not_finish, work: by_job.and_then(|j| j.work), job_id: by_job.map(|j| j.job_id.clone()) }
        })
        .collect()
}

/// One loop's state as the lists show it now, for a check after an action
/// (a discard that leaves the loop waiting did not work, and must say so).
pub fn state_now(storage: &Storage, task_id: &str) -> Option<&'static str> {
    let agents = crate::agents::last_agents().unwrap_or_default();
    states_with(storage, &agents).into_iter().find(|s| s.task_id == task_id).map(|s| s.state)
}

/// The Ask Jelly chat kept with one loop ("Chat about this": Ask Jelly
/// with the loop as context). Made only when
/// `create` (their first message); a chat they deleted is started again.
#[tauri::command(async)]
pub fn loop_chat(storage: tauri::State<Storage>, task_id: String, create: bool) -> Result<Option<String>, String> {
    chat_for(&storage, &task_id, create)
}

/// The loop's chat, as `loop_chat`; also where a connected app's hand in is
/// written (`bot_handin.rs`).
pub fn chat_for(storage: &Storage, task_id: &str, create: bool) -> Result<Option<String>, String> {
    let task = storage.get_task(task_id).ok_or("That loop isn't here any more.")?;
    let mut all: HashMap<String, String> = serde_json::from_str(&storage.get_string_setting("loop_chats", "{}")).unwrap_or_default();
    if let Some(id) = all.get(task_id) {
        if storage.list_chats(1_000).iter().any(|c| &c.id == id) {
            return Ok(Some(id.clone()));
        }
    }
    if !create {
        return Ok(None);
    }
    let now = crate::jobs::now_ms();
    let id = storage.open_session("Smart Jelly", "chat", now);
    storage.close_session(&id, now);
    storage.update_session_title(&id, &task.description.chars().take(60).collect::<String>());
    all.insert(task_id.to_string(), id.clone());
    storage.set_string_setting("loop_chats", &serde_json::to_string(&all).unwrap_or_default());
    Ok(Some(id))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn facts(status: &'static str) -> Facts<'static> {
        Facts { status, progress: None, made: None, owner: None, left: None, bot: None, settled: None, fresh: false, job: None }
    }

    /// A loop given to an agent shows its coding job:
    /// working while it runs, waiting for their approval while its change
    /// waits, over a commit match or an idle agent; done stays done.
    #[test]
    fn a_loops_coding_job_says_its_state() {
        let idle = Facts { owner: Some("idle"), progress: Some("in_progress"), ..facts("open") };
        assert_eq!(state_of(&Facts { job: Some("working"), ..facts("open") }), "working");
        assert_eq!(state_of(&Facts { job: Some("review"), progress: Some("looks_finished"), ..facts("open") }), "needs_ok");
        assert_eq!(state_of(&Facts { job: Some("review"), ..idle }), "needs_ok");
        assert!(agent_has_it(&Facts { job: Some("review"), ..facts("open") }, "needs_ok"));
        assert_eq!(state_of(&Facts { job: Some("working"), ..facts("done") }), "done");
        // A pushed job leaves the loop to its other records.
        assert_eq!(state_of(&Facts { job: Some("pushed"), ..facts("open") }), "open");
    }

    fn job(ended: Option<&str>, files: u32) -> crate::coding::JobFacts {
        crate::coding::JobFacts { job_id: "j1".into(), agent_id: "a".into(), asked: "Fix the inbox scroll".into(), ended: ended.map(str::to_string), files: Some(files), copy_kept: true, ..Default::default() }
    }

    /// The loop's state and line from its job's facts, as the lists read them.
    fn shown(f: &crate::coding::JobFacts, settled: Option<&'static str>, line: Option<&str>) -> (&'static str, Option<String>) {
        let lj = crate::coding::loop_job_of(f);
        let facts = Facts { job: lj.as_ref().map(|j| j.state), made: Some(("started", Some("idle"))), settled, ..facts("open") };
        let state = state_of(&facts);
        let by_job = lj.as_ref().filter(|_| job_word(&facts) == Some(state));
        (state, why_of(state, by_job, None, None, line, settled == Some("not_done")))
    }

    /// A job that ended unfinished once showed under "Waiting for your
    /// approval" with the judge's "not done" line as the reason.
    #[test]
    fn a_job_that_did_not_finish_never_waits_for_approval() {
        use serde_json::json;
        let not_done = Some("Unfinished: review findings are still open.");
        // Really ready: waits for approval, and says what it changed.
        let ready = crate::coding::JobFacts { checks: vec![json!({ "name": "cargo test --lib", "passed": true })], check: Some(json!({ "verdict": "ready", "notes": [] })), ..job(Some("review"), 2) };
        assert_eq!(shown(&ready, Some("needs_ok"), Some("A change waits.")), ("needs_ok", Some("2 files changed. All checks passed.".into())));
        assert_eq!(crate::coding::loop_job_of(&ready).unwrap().work, Some("ready"));
        // Ready by its facts: the judge's "not done" line is never its reason.
        assert_eq!(shown(&ready, Some("not_done"), not_done).1.as_deref(), Some("2 files changed. All checks passed."));
        // Stopped by a failed check.
        let failed = crate::coding::JobFacts { checks: vec![json!({ "name": "cargo test --lib", "passed": false })], ..job(Some("review"), 2) };
        assert_eq!(shown(&failed, Some("not_done"), not_done), ("stopped", Some("Stopped before it finished. 1 failed check is open.".into())));
        // Stopped by the reviewer.
        let fix = crate::coding::JobFacts { check: Some(json!({ "verdict": "fix", "notes": ["The retry never stops.", "A test was deleted."], "fix": "Cap it." })), checks: vec![json!({ "name": "a", "passed": false }), json!({ "name": "b", "passed": false }), json!({ "name": "c", "passed": false })], ..job(Some("review"), 6) };
        assert_eq!(shown(&fix, Some("not_done"), not_done), ("stopped", Some("Stopped before it finished. 2 findings and 3 failed checks are open.".into())));
        assert!(agent_has_it(&Facts { job: Some("stopped"), ..facts("open") }, "stopped"));
        // Ran out of time.
        let timed = crate::coding::JobFacts { unfinished: Some("timed_out".into()), ..job(Some("review"), 2) };
        assert_eq!(shown(&timed, Some("needs_ok"), Some("A change waits.")), ("stopped", Some("It ran out of time before finishing.".into())));
        // Changed nothing: the job says nothing, and the other records decide.
        assert_eq!(shown(&job(Some("empty"), 0), Some("not_done"), not_done), ("open", not_done.map(str::to_string)));
        // Running, whatever its last run left.
        let running = crate::coding::JobFacts { running: true, ..failed.clone() };
        assert_eq!(shown(&running, Some("not_done"), not_done), ("working", None));
        // A plan waiting for them.
        let plan = crate::coding::LoopJob { state: "review", agent_id: "a".into(), job_id: "j2".into(), work: Some("plan"), why: Some("A plan to read before it starts.".into()) };
        let f = Facts { job: Some(plan.state), ..facts("open") };
        assert_eq!((state_of(&f), why_of("needs_ok", Some(&plan), None, None, None, false)), ("needs_ok", Some("A plan to read before it starts.".into())));
        // Without a job, an approval never borrows a "not done" line.
        assert_eq!(why_of("needs_ok", None, None, None, not_done, true), None);
        assert_eq!(why_of("needs_ok", None, None, Some("Wrote the post"), not_done, true).as_deref(), Some("Wrote the post"));
        assert_eq!(why_of("needs_ok", None, None, None, Some("A draft waits."), false).as_deref(), Some("A draft waits."));
        // Done stays done.
        assert_eq!(state_of(&Facts { job: Some("stopped"), ..facts("done") }), "done");
    }

    #[test]
    fn each_loop_gets_one_state_from_todays_records() {
        assert_eq!(state_of(&facts("open")), "open");
        assert_eq!(state_of(&facts("snoozed")), "open");
        assert_eq!(state_of(&Facts { progress: Some("looks_finished"), ..facts("open") }), "needs_ok");
        assert_eq!(state_of(&Facts { progress: Some("in_progress"), ..facts("open") }), "working");
        assert_eq!(state_of(&Facts { made: Some(("started", Some("working"))), ..facts("open") }), "working");
        assert_eq!(state_of(&Facts { made: Some(("started", Some("waiting"))), ..facts("open") }), "needs_ok");
        // An idle agent alone is not a result waiting:
        // with no word from the settle step yet, the loop is back in New.
        assert_eq!(state_of(&Facts { made: Some(("started", Some("idle"))), ..facts("open") }), "open");
        assert_eq!(state_of(&Facts { made: Some(("drafted", None)), ..facts("open") }), "needs_ok");
        // The agent is gone: nothing has it.
        assert_eq!(state_of(&Facts { made: Some(("started", None)), ..facts("open") }), "open");
        assert_eq!(state_of(&Facts { owner: Some("working"), ..facts("open") }), "working");
        assert_eq!(state_of(&Facts { left: Some("needs_say"), ..facts("open") }), "only_you");
        assert_eq!(state_of(&Facts { left: Some("ready"), ..facts("open") }), "open");
        // Done is done, whatever else is on record.
        assert_eq!(state_of(&Facts { made: Some(("started", Some("working"))), ..facts("done") }), "done");
    }

    /// Work already completed must not stay under "ready for your OK".
    #[test]
    fn an_idle_agents_loop_takes_the_settle_steps_word() {
        let idle = |settled: Option<&'static str>| Facts { made: Some(("started", Some("idle"))), settled, ..facts("open") };
        // A result that waits for them, or a close that did not land: their OK.
        assert_eq!(state_of(&idle(Some("needs_ok"))), "needs_ok");
        assert_eq!(state_of(&idle(Some("completed"))), "needs_ok");
        // Failed, stopped or nothing usable: back to New.
        assert_eq!(state_of(&idle(Some("not_done"))), "open");
        // Its job still ran when last looked: still working.
        assert_eq!(state_of(&idle(Some("working"))), "working");
        // Given a moment ago: being taken up.
        assert_eq!(state_of(&Facts { fresh: true, ..idle(None) }), "working");
        // The agent's own state still counts while it is at this loop.
        assert_eq!(state_of(&Facts { made: Some(("started", Some("working"))), settled: Some("not_done"), ..facts("open") }), "working");
        assert_eq!(state_of(&Facts { made: Some(("started", Some("waiting"))), settled: Some("not_done"), ..facts("open") }), "needs_ok");
        // A paused or deleted agent: the verdict, else nothing has it.
        assert_eq!(state_of(&Facts { made: Some(("started", Some("paused"))), ..facts("open") }), "open");
        assert_eq!(state_of(&Facts { made: Some(("started", None)), settled: Some("needs_ok"), ..facts("open") }), "needs_ok");
        // A loop handed over in a chat (a claim) reads the same way.
        assert_eq!(state_of(&Facts { owner: Some("idle"), ..facts("open") }), "open");
        assert_eq!(state_of(&Facts { owner: Some("idle"), settled: Some("needs_ok"), ..facts("open") }), "needs_ok");
        assert_eq!(state_of(&Facts { owner: Some("waiting"), ..facts("open") }), "needs_ok");
        // The other rules keep their place: Dream's draft, a page that looks
        // finished, a connected app's hand in, done, and only you.
        assert_eq!(state_of(&Facts { made: Some(("drafted", None)), settled: Some("not_done"), ..facts("open") }), "needs_ok");
        assert_eq!(state_of(&Facts { progress: Some("looks_finished"), ..idle(Some("not_done")) }), "needs_ok");
        assert_eq!(state_of(&Facts { bot: Some("handed_in"), ..idle(Some("not_done")) }), "needs_ok");
        assert_eq!(state_of(&Facts { left: Some("needs_say"), ..idle(Some("not_done")) }), "only_you");
        assert_eq!(state_of(&Facts { status: "done", ..idle(Some("needs_ok")) }), "done");
    }

    /// Work judged not done must not show as worked on or working.
    #[test]
    fn a_settled_hand_over_beats_a_chat_the_matcher_tied_to_the_loop() {
        let handed = |settled: Option<&'static str>| Facts { progress: Some("in_progress"), made: Some(("started", Some("idle"))), settled, ..facts("open") };
        // Judged not done: back in New, whatever the matcher tied to it.
        assert_eq!(state_of(&handed(Some("not_done"))), "open");
        // Judged completed (its close did not land): their OK, not working.
        assert_eq!(state_of(&handed(Some("completed"))), "needs_ok");
        // No verdict yet, or no hand-over at all: their own work still shows.
        assert_eq!(state_of(&handed(None)), "working");
        assert_eq!(state_of(&Facts { progress: Some("in_progress"), ..facts("open") }), "working");
        // The agent back at it on this loop is working again.
        assert_eq!(state_of(&Facts { made: Some(("started", Some("working"))), ..handed(Some("not_done")) }), "working");
        // A page that looks finished still asks.
        assert_eq!(state_of(&Facts { progress: Some("looks_finished"), ..handed(Some("not_done")) }), "needs_ok");
    }

    /// An agent must not be named on a loop whose work was stopped and
    /// whose claim was released.
    #[test]
    fn a_released_or_failed_hand_over_names_no_agent() {
        let named = |f: &Facts| agent_has_it(f, state_of(f));
        // Work that came to nothing, with the claim gone.
        assert!(!named(&Facts { made: Some(("started", Some("idle"))), settled: Some("not_done"), progress: Some("in_progress"), ..facts("open") }));
        assert!(!named(&Facts { owner: Some("idle"), settled: Some("not_done"), ..facts("open") }));
        // An idle agent with no word yet: the loop is in New, no one has it.
        assert!(!named(&Facts { made: Some(("started", Some("idle"))), ..facts("open") }));
        // The person's own work in a chat is theirs, not the agent's.
        assert!(!named(&Facts { made: Some(("started", Some("idle"))), progress: Some("in_progress"), ..facts("open") }));
        // At it, waiting on them, its result waiting, or done: named.
        assert!(named(&Facts { made: Some(("started", Some("working"))), ..facts("open") }));
        assert!(named(&Facts { owner: Some("waiting"), ..facts("open") }));
        assert!(named(&Facts { made: Some(("started", Some("idle"))), settled: Some("needs_ok"), ..facts("open") }));
        assert!(named(&Facts { made: Some(("drafted", None)), ..facts("open") }));
        assert!(named(&facts("done")));
    }

    #[test]
    fn a_fresh_agents_list_reloads_the_board_only_when_states_would_change() {
        let a = vec![agent("a", "idle"), agent("b", "working")];
        let mut chatted = a.clone();
        chatted[0].last_line = Some("Cut two reels.".into());
        assert!(crate::agents::same_for_loops(&a, &chatted), "a new chat line alone is no change");
        let reordered = vec![a[1].clone(), a[0].clone()];
        assert!(crate::agents::same_for_loops(&a, &reordered));
        assert!(!crate::agents::same_for_loops(&a, &[agent("a", "working"), agent("b", "working")]));
        assert!(!crate::agents::same_for_loops(&a, &a[..1]));
    }

    #[test]
    fn a_loop_whose_work_came_to_nothing_is_released_by_its_own_agent_only() {
        let s = Storage::in_memory_for_tests();
        let t = s.insert_task("Fix the inbox scroll", None, None, "Smart Jelly", None, "", None, None, "high", None);
        claim(&s, &t.id, "a", "Code Helper");
        release(&s, &t.id, "b");
        assert!(owners(&s).contains_key(&t.id), "another agent cannot free it");
        release(&s, &t.id, "a");
        assert!(!owners(&s).contains_key(&t.id));
    }

    #[test]
    fn a_connected_apps_start_and_hand_in_set_the_state() {
        assert_eq!(state_of(&Facts { bot: Some("handed_in"), ..facts("open") }), "needs_ok");
        assert_eq!(state_of(&Facts { bot: Some("working"), ..facts("open") }), "working");
        assert_eq!(state_of(&Facts { bot: Some("working"), ..facts("snoozed") }), "working");
        // Its hand in comes before Jelly's own agent still at work.
        assert_eq!(state_of(&Facts { bot: Some("handed_in"), made: Some(("started", Some("working"))), ..facts("open") }), "needs_ok");
        assert_eq!(state_of(&Facts { bot: Some("handed_in"), ..facts("done") }), "done");
        assert_eq!(state_of(&Facts { bot: Some("working"), ..facts("done") }), "done");
    }

    fn agent(id: &str, state: &str) -> Agent {
        Agent {
            id: id.into(),
            name: format!("Agent {id}"),
            mark: String::new(),
            may_google: false,
            may_inbox: false,
            may_card: false,
            may_memory: false,
            agent_email: None,
            state: state.into(),
            last_line: None,
            last_at: None,
            created_at: String::new(),
            updated_at: String::new(),
            brief: String::new(),
        }
    }

    fn handoff(to: &str, asked: &str, at: &str) -> crate::agents::Handoff {
        crate::agents::Handoff { to_id: to.into(), to_name: format!("Agent {to}"), why: "It has a skill for this and is free now.".into(), asked: asked.into(), made: false, at: at.into() }
    }

    /// A loop the default agent gave on is
    /// found by the loop it was asked about, inside that loop's own window.
    #[test]
    fn a_loop_jelly_gave_on_is_found_by_the_loop_it_was_asked_about() {
        let at = |s: &str| chrono::DateTime::parse_from_rfc3339(s).unwrap().timestamp_millis();
        let dream = "List Smart Jelly on Launch Board.\n\nThis is for my open loop \"List on Launch Board\" (Dream, while I'm away).";
        let hs = vec![
            handoff("growth", dream, "2026-11-28T10:00:20Z"),
            handoff("reels", "give the reel to someone", "2026-11-28T10:05:00Z"),
        ];
        let (from, to) = (at("2026-11-28T09:50:00Z"), i64::MAX);
        // Dream's hand-over: only the hand-on that names this loop.
        let (h, when) = moved(&hs, "jelly", "List on Launch Board", from, to, true).unwrap();
        assert_eq!((h.to_id.as_str(), when), ("growth", at("2026-11-28T10:00:20Z")));
        assert!(moved(&hs, "jelly", "Fix the inbox scroll", from, to, true).is_none(), "another loop's hand-on is not this one's");
        // Outside the loop's window, or back to itself: nothing moved.
        assert!(moved(&hs, "jelly", "List on Launch Board", at("2026-11-28T11:00:00Z"), to, true).is_none());
        assert!(moved(&hs, "jelly", "List on Launch Board", from, at("2026-11-28T10:00:00Z"), true).is_none());
        assert!(moved(&[handoff("jelly", dream, "2026-11-28T10:00:20Z")], "jelly", "List on Launch Board", from, to, true).is_none());
        // A job asked in its chat has no quoted loop: its time decides, newest first.
        assert_eq!(moved(&hs, "jelly", "Cut the launch reel", from, to, false).map(|(h, _)| h.to_id.as_str()), Some("reels"));
        assert!(moved(&[], "jelly", "List on Launch Board", from, to, false).is_none());
    }

    #[test]
    fn who_gave_a_loop_and_why_is_kept_in_plain_words() {
        let s = Storage::in_memory_for_tests();
        let t = s.insert_task("List on Launch Board", None, None, "Smart Jelly", None, "", None, None, "high", None);
        note_given(&s, &t.id, Given { agent_id: "growth".into(), by: "Jelly".into(), why: "It has a skill for Launch Board listings \u{2014} and is free now".into(), at: 5, from_at: 3 });
        let g = given(&s).remove(&t.id).unwrap();
        assert_eq!((g.agent_id.as_str(), g.by.as_str(), g.why.as_str()), ("growth", "Jelly", "It has a skill for Launch Board listings, and is free now."));
        // A closed loop's record goes with the next write.
        s.update_task_status(&t.id, "done");
        let u = s.insert_task("Fix the inbox scroll", None, None, "Smart Jelly", None, "", None, None, "high", None);
        note_given(&s, &u.id, Given { agent_id: "code".into(), by: "Jelly".into(), why: "Its brief is for this.".into(), at: 9, from_at: 0 });
        assert_eq!(given(&s).keys().cloned().collect::<Vec<_>>(), vec![u.id.clone()]);
        assert_eq!(why_line("  two\nlines "), "two lines.");
        assert_eq!(why_line(""), "");
    }

    #[test]
    fn a_claim_keeps_the_time_the_hand_over_happened() {
        let s = Storage::in_memory_for_tests();
        let t = s.insert_task("List on Launch Board", None, None, "Smart Jelly", None, "", None, None, "high", None);
        claim_at(&s, &t.id, "growth", "App Growth", 1_764_000_000_000);
        assert_eq!(owners(&s).get(&t.id), Some(&Owner { agent_id: "growth".into(), agent_name: "App Growth".into(), at: 1_764_000_000_000 }));
    }

    #[test]
    fn a_busy_owner_keeps_its_loop_from_other_agents() {
        let o = Owner { agent_id: "a".into(), agent_name: "Agent a".into(), at: 1 };
        let agents = vec![agent("a", "working"), agent("b", "idle")];
        assert_eq!(holder(Some(&o), &agents, Some("b"), &[]), Some("Agent a".into()));
        // A new agent (no id yet) is refused too.
        assert_eq!(holder(Some(&o), &agents, None, &[]), Some("Agent a".into()));
        // Waiting for the person's OK still holds it.
        let waiting = vec![agent("a", "waiting")];
        assert_eq!(holder(Some(&o), &waiting, Some("b"), &[]), Some("Agent a".into()));
    }

    #[test]
    fn the_owner_itself_is_never_refused() {
        let o = Owner { agent_id: "a".into(), agent_name: "Agent a".into(), at: 1 };
        assert_eq!(holder(Some(&o), &[agent("a", "working")], Some("a"), &[]), None);
    }

    #[test]
    fn an_idle_or_gone_owner_lets_another_agent_take_it() {
        let o = Owner { agent_id: "a".into(), agent_name: "Agent a".into(), at: 1 };
        assert_eq!(holder(Some(&o), &[agent("a", "idle")], Some("b"), &[]), None);
        assert_eq!(holder(Some(&o), &[agent("b", "idle")], Some("b"), &[]), None);
        assert_eq!(holder(None, &[agent("a", "working")], Some("b"), &[]), None);
    }

    #[test]
    fn an_owner_given_a_job_this_moment_holds_it_before_its_state_shows() {
        let o = Owner { agent_id: "a".into(), agent_name: "Agent a".into(), at: 1 };
        assert_eq!(holder(Some(&o), &[agent("a", "idle")], Some("b"), &["a".into()]), Some("Agent a".into()));
    }
}
