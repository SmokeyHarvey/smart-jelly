//! Loops handed to an agent settle. An idle agent used to mean "Ready for
//! your OK" for every loop it was ever given, whether its job finished,
//! failed or truly waits. This step, run by the job worker, finds the
//! agent's work for each handed loop and, once it has stopped, asks the
//! model once where the loop stands: completed (closed with the proof),
//! needs_ok (kept for their OK, with what waits) or not_done (back to New,
//! free for another agent). `loop_owner::loop_states` reads the verdicts.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Manager};

use crate::dream::Made;
use crate::loop_owner::Owner;
use crate::storage::Storage;

/// The job worker's kind for one settle pass.
pub const KIND: &str = "settle_loops";
/// task_id -> what the last settle saw for the loop's hand-over.
const KEY: &str = "loop_settled";

/// A Dream hand-over and the claim it made are one hand-over when this close
/// (the claim lands after the message, which can take minutes).
const SAME_MS: i64 = 15 * 60_000;
/// Just handed over, before a settle could look: still being taken up.
pub const FRESH_MS: i64 = 10 * 60_000;
/// How far before the hand-over its job may have started (a chat claim is
/// recorded after the message that started the job).
const SLACK_MS: i64 = 10 * 60_000;

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct Settled {
    pub agent_id: String,
    /// The hand-over this is about (ms).
    pub handed_at: i64,
    /// While the work runs: "working", or "needs_ok" when a job waits for
    /// their yes or their choice.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub live: Option<String>,
    /// Once it stopped: "completed", "needs_ok" or "not_done".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verdict: Option<String>,
    /// The verdict's one line, in plain words.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub why: Option<String>,
    /// What the verdict was given for: the jobs, their ends and the newest
    /// chat turn. The model is asked again only when this changes.
    #[serde(default)]
    pub seen: String,
    pub at: i64,
}

impl Settled {
    /// The one word `loop_owner::state_of` reads: the work running now, else the verdict.
    pub fn word(&self) -> Option<&str> {
        self.live.as_deref().or(self.verdict.as_deref())
    }

    /// Still about this hand-over (a newer one, or another agent, starts afresh).
    pub fn is_for(&self, h: &Handover) -> bool {
        self.agent_id == h.agent_id && (self.handed_at - h.at).abs() <= SAME_MS
    }
}

pub fn all(storage: &Storage) -> HashMap<String, Settled> {
    serde_json::from_str(&storage.get_string_setting(KEY, "{}")).unwrap_or_default()
}

/// One loop's record, kept with the others; a closed loop's is dropped.
fn record(storage: &Storage, task_id: &str, s: Option<Settled>) {
    let mut map = all(storage);
    match s {
        Some(s) => {
            map.insert(task_id.to_string(), s);
        }
        None => {
            map.remove(task_id);
        }
    }
    map.retain(|id, _| storage.get_task(id).is_some_and(|t| t.status == "open" || t.status == "snoozed"));
    storage.set_string_setting(KEY, &serde_json::to_string(&map).unwrap_or_default());
}

/// Keeps a loop waiting for their approval when its agent moved to this
/// computer (carry_from_pro.rs): the agent's own "waiting" stayed with the
/// server. False when the loop was handed to no one.
pub(crate) fn keep_waiting(storage: &Storage, task_id: &str) -> bool {
    let Some(h) = handovers(storage).remove(task_id) else { return false };
    let s = Settled { agent_id: h.agent_id, handed_at: h.at, live: None, verdict: Some("needs_ok".into()), why: None, seen: String::new(), at: crate::jobs::now_ms() as i64 };
    record(storage, task_id, Some(s));
    true
}

/// Who a loop was handed to, and when.
#[derive(Clone, Debug, PartialEq)]
pub struct Handover {
    pub agent_id: String,
    pub agent_name: String,
    pub at: i64,
    /// Dream's kind ("code", "docs", ...); empty for a job asked in chat.
    pub kind: String,
    /// What the agent was asked, in Jelly's words; empty for a chat job.
    pub what: String,
}

/// The loop's hand-over: Dream's, or a claim from a job asked in chat. A
/// Dream hand-over and its own claim are one; otherwise the newer counts.
/// Pure, for the tests.
pub fn handover_of(made: Option<&Made>, owner: Option<&Owner>) -> Option<Handover> {
    let m = made.filter(|m| m.state == "started").and_then(|m| {
        Some(Handover { agent_id: m.agent_id.clone()?, agent_name: m.agent_name.clone().unwrap_or_default(), at: m.at, kind: m.kind.clone(), what: m.what.clone() })
    });
    let o = owner.map(|o| Handover { agent_id: o.agent_id.clone(), agent_name: o.agent_name.clone(), at: o.at, kind: String::new(), what: String::new() });
    match (m, o) {
        (Some(m), Some(o)) if o.agent_id == m.agent_id && (o.at - m.at).abs() <= SAME_MS => Some(m),
        (Some(m), Some(o)) => Some(if o.at > m.at { o } else { m }),
        (m, o) => m.or(o),
    }
}

/// Every loop's hand-over, closed loops included (they still bound which
/// work was for which loop), from Dream's passes and the claims.
pub fn handovers(storage: &Storage) -> HashMap<String, Handover> {
    let report = crate::dream::report(storage);
    let earlier = crate::dream::history(storage);
    let owners = crate::loop_owner::owners(storage);
    let mut ids: Vec<String> = std::iter::once(&report).chain(earlier.iter()).flat_map(|r| r.made.iter().map(|m| m.task_id.clone())).collect();
    ids.extend(owners.keys().cloned());
    ids.sort();
    ids.dedup();
    ids.into_iter()
        .filter_map(|id| {
            let made = crate::dream::made_for(&report, &earlier, &id);
            let h = handover_of(made.as_ref(), owners.get(&id))?;
            Some((id, h))
        })
        .collect()
}

/// Whether this loop is the newest one its agent was given: only then is
/// the agent's own state about this loop. Pure, for the tests.
pub fn is_current(task_id: &str, h: &Handover, all: &HashMap<String, Handover>) -> bool {
    !all.iter().any(|(id, o)| id != task_id && o.agent_id == h.agent_id && o.at > h.at + SAME_MS)
}

/// The agent's next hand-over after this one: its work from then is for that loop.
fn next_handover(task_id: &str, h: &Handover, all: &HashMap<String, Handover>) -> Option<i64> {
    all.iter().filter(|(id, o)| id.as_str() != task_id && o.agent_id == h.agent_id && o.at > h.at + SAME_MS).map(|(_, o)| o.at).min()
}

/// What the work is doing now, while it runs: a job waiting for their yes or
/// their choice waits for them; anything else under way is working. None
/// once it has stopped. Pure, for the tests.
pub fn live_of(agent_state: Option<&str>, job_state: Option<&str>, code_state: Option<&str>) -> Option<&'static str> {
    match job_state {
        Some("waiting_yes" | "waiting_choice") => return Some("needs_ok"),
        Some(s) if s == "running" || s.starts_with("waiting_") => return Some("working"),
        _ => {}
    }
    if matches!(code_state, Some("waiting" | "starting" | "working" | "pushing")) {
        return Some("working");
    }
    match agent_state {
        Some("working") => Some("working"),
        Some("waiting") => Some("needs_ok"),
        _ => None,
    }
}

/// The model is asked again only for a new hand-over or new evidence. Pure.
pub fn needs_asking(prev: Option<&Settled>, h: &Handover, seen: &str) -> bool {
    match prev {
        Some(p) if p.is_for(h) && p.verdict.is_some() && p.live.is_none() => p.seen != seen,
        _ => true,
    }
}

/// The model's answer, read.
#[derive(Clone, Debug, PartialEq)]
pub struct Verdict {
    pub verdict: &'static str,
    pub line: String,
    pub quote: String,
}

/// One short line for a person: one line, no dashes, not too long.
pub fn plain_line(s: &str) -> String {
    let one = s.split_whitespace().collect::<Vec<_>>().join(" ");
    let one = one.replace(" \u{2014} ", ", ").replace(" \u{2013} ", ", ").replace(['\u{2014}', '\u{2013}'], ", ");
    let one = one.trim().trim_matches('"').trim().to_string();
    if one.chars().count() <= 220 {
        return one;
    }
    let cut: String = one.chars().take(217).collect();
    format!("{}...", cut.trim_end())
}

/// Reads `{"verdict", "line", "quote"}`; None for anything else. Pure.
pub fn parse_verdict(raw: &str) -> Option<Verdict> {
    let v: serde_json::Value = serde_json::from_str(raw.get(raw.find('{')?..=raw.rfind('}')?)?).ok()?;
    let verdict = match v.get("verdict")?.as_str()?.trim() {
        "completed" => "completed",
        "needs_ok" => "needs_ok",
        "not_done" => "not_done",
        _ => return None,
    };
    let s = |k: &str| v.get(k).and_then(|x| x.as_str()).map(plain_line).unwrap_or_default();
    let line = s("line");
    // A close needs its proof; the others say what they can.
    if verdict == "completed" && line.is_empty() {
        return None;
    }
    Some(Verdict { verdict, line, quote: s("quote") })
}

/// A job the agent ran, as the prompt and the fingerprint read it.
#[derive(Clone, Debug, PartialEq)]
pub struct JobSeen {
    pub id: String,
    pub title: String,
    pub state: String,
    pub started: i64,
    pub ended: Option<i64>,
    pub outcome: String,
}

/// A time on the wire, as ms: a number, or an RFC 3339 string.
fn ms(v: Option<&serde_json::Value>) -> Option<i64> {
    let v = v?;
    v.as_i64().or_else(|| v.as_f64().map(|f| f as i64)).or_else(|| chrono::DateTime::parse_from_rfc3339(v.as_str()?).ok().map(|t| t.timestamp_millis()))
}

fn job_of(v: &serde_json::Value) -> Option<JobSeen> {
    let s = |k: &str| v.get(k).and_then(|x| x.as_str()).unwrap_or("").trim().to_string();
    let title = if s("title").is_empty() { s("goal") } else { s("title") };
    Some(JobSeen { id: s("id"), title, state: s("state"), started: ms(v.get("started_at")).or_else(|| ms(v.get("job_started_at")))?, ended: ms(v.get("ended_at")), outcome: s("outcome") })
}

/// The agent's jobs for this hand-over, oldest first: the one live now and
/// its recent ones, started within the window. A job in both lists is one,
/// with its end where the list has it.
fn jobs_in(status: &crate::agents::AgentStatus, from: i64, to: i64) -> Vec<JobSeen> {
    let mut out: Vec<JobSeen> = Vec::new();
    for j in status.task.iter().chain(status.tasks.iter()).filter_map(job_of).filter(|j| j.started >= from && j.started < to) {
        match out.iter_mut().find(|o| !o.id.is_empty() && o.id == j.id) {
            Some(o) => {
                o.ended = o.ended.or(j.ended);
                if o.outcome.is_empty() {
                    o.outcome = j.outcome;
                }
            }
            None => out.push(j),
        }
    }
    out.sort_by_key(|j| j.started);
    out
}

/// The chat turns of the hand-over, oldest first: from Jelly's own message
/// for this loop when it can be found, else from a little before.
fn turns_in<'a>(turns: &'a [crate::agents::AgentTurn], title: &str, from: i64, to: i64) -> Vec<&'a crate::agents::AgentTurn> {
    let at = |t: &crate::agents::AgentTurn| chrono::DateTime::parse_from_rfc3339(&t.at).map(|x| x.timestamp_millis()).unwrap_or(0);
    // Every Dream hand-over names the loop this way (dream.rs `hand_to_agent`).
    let marker = format!("open loop \"{}\"", title.trim());
    let anchor = turns.iter().filter(|t| t.role == "user" && !title.trim().is_empty() && t.text.contains(&marker)).map(at).filter(|a| *a >= from && *a < to).max();
    let from = anchor.unwrap_or(from);
    turns.iter().filter(|t| t.step != Some(true) && t.ack != Some(true)).filter(|t| (from..to).contains(&at(t))).collect()
}

/// A coding job's line, from its card or the Code tab.
fn code_line(v: &serde_json::Value) -> String {
    let s = |k: &str| v.get(k).and_then(|x| x.as_str()).unwrap_or("").trim().to_string();
    let state = match s("state").as_str() {
        "review" => "made a change and waits for the person to push or discard it".to_string(),
        "pushed" => "the person approved it and it was pushed".to_string(),
        "discarded" => "the person discarded it".to_string(),
        "failed" => "stopped before it finished".to_string(),
        "stopped" => "was stopped".to_string(),
        other => other.to_string(),
    };
    let mut line = format!("coding job: {state}");
    for k in ["summary", "error", "url"] {
        let v = s(k);
        if !v.is_empty() {
            line.push_str(&format!("; {k}: {}", v.chars().take(400).collect::<String>()));
        }
    }
    line
}

/// What the model reads. Pure, for the tests.
pub fn prompt_for(loop_text: &str, h: &Handover, agent: &str, jobs: &[JobSeen], code: Option<&serde_json::Value>, on_this_mac: bool, turns: &[&crate::agents::AgentTurn]) -> String {
    let mut p = format!("THE TO-DO: {}\nHANDED TO: {agent}, on {}\n", loop_text.trim(), crate::episodes::clock_date(h.at));
    if !h.what.trim().is_empty() {
        p.push_str(&format!("WHAT IT WAS ASKED TO MAKE: {}\n", h.what.trim()));
    }
    p.push_str("\nJOBS:\n");
    if jobs.is_empty() {
        p.push_str("(none)\n");
    }
    for j in jobs {
        p.push_str(&format!("- \"{}\": {}{}\n", j.title, j.state, if j.outcome.is_empty() { String::new() } else { format!(", outcome: {}", j.outcome.chars().take(600).collect::<String>()) }));
    }
    if h.kind == "code" || code.is_some() {
        p.push_str(&format!("\nCODING: {}\n", code.map(code_line).unwrap_or_else(|| if on_this_mac { "a coding job ran on this computer".into() } else { "no coding job found".into() })));
    }
    p.push_str("\nTHE CHAT SINCE THE HAND-OVER (oldest first):\n");
    if turns.is_empty() {
        p.push_str("(nothing)\n");
    }
    // The newest thirty turns, each cut short: the end is what matters.
    let start = turns.len().saturating_sub(30);
    for t in &turns[start..] {
        let who = if t.role == "user" { "The person" } else { agent };
        let mut text: String = t.text.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(700).collect();
        if let Some(card) = &t.card {
            let kind = card.get("kind").and_then(|k| k.as_str()).unwrap_or("");
            if kind == "coding" {
                text.push_str(&format!(" [{}]", code_line(card)));
            } else if let Some(title) = card.get("title").and_then(|x| x.as_str()) {
                let status = card.get("status").or_else(|| card.get("state")).and_then(|x| x.as_str()).unwrap_or("");
                text.push_str(&format!(" [{title}{}]", if status.is_empty() { String::new() } else { format!(", {status}") }));
            }
        }
        if !text.trim().is_empty() {
            p.push_str(&format!("{who}: {}\n", text.trim()));
        }
    }
    p
}

/// What the verdict is given for. Pure.
fn fingerprint(h: &Handover, jobs: &[JobSeen], code: Option<&serde_json::Value>, turns: &[&crate::agents::AgentTurn]) -> String {
    let jobs: Vec<String> = jobs.iter().map(|j| format!("{}:{}:{}", j.id, j.state, j.ended.unwrap_or(0))).collect();
    let code = code.map(|c| format!("{}:{}:{}", c.get("id").and_then(|x| x.as_str()).unwrap_or(""), c.get("state").and_then(|x| x.as_str()).unwrap_or(""), c.get("updated_at").and_then(|x| x.as_str()).unwrap_or(""))).unwrap_or_default();
    let last = turns.last().map(|t| format!("{}@{}", t.id, t.at)).unwrap_or_default();
    format!("{}|{}|{code}|{}:{last}", h.at, jobs.join(","), turns.len())
}

static RUNNING: AtomicBool = AtomicBool::new(false);

/// One pass over every open loop handed to an agent. Never fails the job:
/// a loop that can't be read now is left as it was for the next pass.
pub fn run(app: &AppHandle) -> Result<(), String> {
    if RUNNING.swap(true, Ordering::SeqCst) {
        return Ok(());
    }
    let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| settle_all(app)));
    RUNNING.store(false, Ordering::SeqCst);
    r.map_err(|_| "the settle pass panicked".to_string())
}

fn settle_all(app: &AppHandle) {
    let storage = app.state::<Storage>();
    let given = handovers(&storage);
    let open: Vec<(crate::storage::Task, Handover)> = given
        .iter()
        .filter_map(|(id, h)| storage.get_task(id).filter(|t| t.status == "open" || t.status == "snoozed").map(|t| (t, h.clone())))
        .collect();
    if open.is_empty() {
        record_prune(&storage);
        return;
    }
    let now = crate::jobs::now_ms();
    // Each agent's status, chat and coding job are read once a pass, with no
    // lock held (the storage calls inside lock only for their own read).
    let mut status: HashMap<String, Option<crate::agents::AgentStatus>> = HashMap::new();
    let mut turns: HashMap<String, Vec<crate::agents::AgentTurn>> = HashMap::new();
    let mut code: HashMap<String, Option<serde_json::Value>> = HashMap::new();
    let mut changed = false;
    // A loop the default agent gave on is looked at again at once, with
    // the agent that has it now.
    let mut moved_on = false;
    for (task, h) in open {
        let st = status.entry(h.agent_id.clone()).or_insert_with(|| crate::rt::block_on(crate::agents::agent_status(h.agent_id.clone())).ok()).clone();
        // The agent can't be read now (offline, or it is gone): nothing is
        // decided on what can't be seen.
        let Some(mut st) = st else { continue };
        // The default agent gave this loop on (it can deploy
        // other agents): the loop is the other
        // agent's from then, and the next pass follows that agent's work.
        if crate::agents::default_agent_id().as_deref() == Some(h.agent_id.as_str()) {
            let until = next_handover(&task.id, &h, &given).unwrap_or(i64::MAX);
            let quoted = !h.kind.is_empty() || !h.what.is_empty();
            if let Some((g, at)) = crate::loop_owner::moved(&st.handoffs, &h.agent_id, &task.description, h.at - SLACK_MS, until, quoted) {
                // After the hand-over it replaces, whatever the two clocks say.
                let at = at.max(h.at + 1);
                let by = if st.agent.name.trim().is_empty() { "Jelly".to_string() } else { st.agent.name.clone() };
                println!("[settle] \"{}\": {by} gave it to {}", task.description.chars().take(60).collect::<String>(), g.to_name);
                crate::loop_owner::claim_at(&storage, &task.id, &g.to_id, &g.to_name, at);
                crate::loop_owner::note_given(&storage, &task.id, crate::loop_owner::Given { agent_id: g.to_id.clone(), by, why: g.why.clone(), at, from_at: h.at });
                crate::dream_work::given_on(&storage, &task.id, &h.agent_id, &g.to_id, &g.to_name, at, now);
                record(&storage, &task.id, None);
                changed = true;
                moved_on = true;
                continue;
            }
        }
        crate::coding::with_coding(&mut st.agent);
        let chat = turns.entry(h.agent_id.clone()).or_insert_with(|| crate::rt::block_on(crate::agents::agent_turns(app.clone(), h.agent_id.clone())).unwrap_or_default());
        let job = if h.kind == "code" || st.agent.name == crate::dream::agent_for_kind("code").0 {
            code.entry(h.agent_id.clone())
                .or_insert_with(|| crate::rt::block_on(crate::coding::agent_code(h.agent_id.clone())).ok().and_then(|v| v.get("job").cloned()).filter(|j| !j.is_null()))
                .clone()
        } else {
            None
        };
        let current = is_current(&task.id, &h, &given);
        let from = h.at - SLACK_MS;
        let to = next_handover(&task.id, &h, &given).unwrap_or(i64::MAX);
        let jobs = jobs_in(&st, from, to);
        let job = job.filter(|j| ms(j.get("started_at")).is_some_and(|s| s >= from && s < to));
        let said = turns_in(chat, &task.description, from, to);
        let name = if h.agent_name.is_empty() { st.agent.name.clone() } else { h.agent_name.clone() };
        let prev = all(&storage).remove(&task.id);
        let base = Settled { agent_id: h.agent_id.clone(), handed_at: h.at, at: now, ..Default::default() };

        // Still at it: the agent's state counts only while this is its newest loop.
        let live = live_of(current.then_some(st.agent.state.as_str()), jobs.last().map(|j| j.state.as_str()), job.as_ref().and_then(|j| j.get("state")).and_then(|s| s.as_str()));
        // The Dream page's record of this hand-over: its job, steps, skill
        // and whether it waits. Local only.
        crate::dream_work::handed_over(&storage, &task, &h.agent_id, &name, h.at, now);
        crate::dream_work::observe(
            &storage,
            &crate::dream_work::Seen { task_id: &task.id, title: &task.description, agent_id: &h.agent_id, from, to, status: &st, jobs: &jobs, code: job.as_ref(), chat: chat.as_slice(), live },
            now,
        );
        if let Some(live) = live {
            let next = Settled { live: Some(live.into()), ..base };
            if prev.as_ref().map(|p| (p.live.as_deref(), p.is_for(&h))) != Some((Some(live), true)) {
                record(&storage, &task.id, Some(next));
                changed = true;
            }
            continue;
        }
        let agent_said = said.iter().any(|t| t.role != "user");
        if jobs.is_empty() && job.is_none() && !agent_said {
            // Nothing came of it: no job and no reply. Given a moment first.
            if now - h.at < FRESH_MS {
                continue;
            }
            let seen = fingerprint(&h, &jobs, None, &said);
            if needs_asking(prev.as_ref(), &h, &seen) {
                let why = format!("{name} did not start on this, so nothing was made.");
                apply(&storage, &task, &h, &name, Verdict { verdict: "not_done", line: why, quote: String::new() }, Settled { seen, ..base });
                changed = true;
            }
            continue;
        }
        let seen = fingerprint(&h, &jobs, job.as_ref(), &said);
        if !needs_asking(prev.as_ref(), &h, &seen) {
            continue;
        }
        let on_this_mac = h.kind == "code" && crate::coding::job_for_loop(&task.id, &task.description, h.at);
        let prompt = prompt_for(&task.description, &h, &name, &jobs, job.as_ref(), on_this_mac, &said);
        let raw = match crate::deliberation::classify_loop_settles(&prompt) {
            Ok(raw) => raw,
            Err(e) => {
                println!("[settle] could not judge \"{}\": {}", task.description.chars().take(60).collect::<String>(), e.0);
                continue;
            }
        };
        let Some(mut v) = parse_verdict(&raw) else {
            println!("[settle] unreadable answer for \"{}\"", task.description.chars().take(60).collect::<String>());
            continue;
        };
        // A quote that is not in what the model read is not kept as one.
        if !v.quote.is_empty() && !prompt.contains(&v.quote) {
            v.quote.clear();
        }
        if v.line.is_empty() {
            v.line = match v.verdict {
                "needs_ok" => format!("{name} made something for this. Look before it goes anywhere."),
                _ => format!("{name} stopped before it made anything for this."),
            };
        }
        println!("[settle] \"{}\" -> {}: {}", task.description.chars().take(60).collect::<String>(), v.verdict, v.line);
        apply(&storage, &task, &h, &name, v, Settled { seen, ..base });
        changed = true;
    }
    if changed {
        let _ = app.emit("tasks-changed", ());
        let _ = app.emit("dream-changed", ());
    }
    if moved_on {
        enqueue(&storage, 5_000);
    }
}

fn record_prune(storage: &Storage) {
    let map = all(storage);
    if map.keys().any(|id| !storage.get_task(id).is_some_and(|t| t.status == "open" || t.status == "snoozed")) {
        record(storage, "", None);
    }
}

/// Acts on a verdict: a completed loop closes with its proof, one that
/// waits stays for their OK, one not done goes back to New and is free.
fn apply(storage: &Storage, task: &crate::storage::Task, h: &Handover, name: &str, v: Verdict, base: Settled) {
    if v.verdict == "completed" {
        let understanding = format!("Closed by {name}: {}", v.line);
        // The quote is the evidence, as for every other close; the proof
        // line stands in when there is none or it was used a moment ago.
        let quote = if v.quote.is_empty() { v.line.clone() } else { v.quote.clone() };
        let closed = storage.mark_task_auto_completed(&task.id, &quote, Some(&understanding))
            || (quote != v.line && storage.get_task(&task.id).is_some_and(|t| t.status == "open" || t.status == "snoozed") && storage.mark_task_auto_completed(&task.id, &v.line, Some(&understanding)));
        if closed {
            println!("[settle] closed \"{}\": {understanding}", task.description.chars().take(60).collect::<String>());
            record(storage, &task.id, None);
            crate::dream_work::settled(storage, &task.id, &h.agent_id, v.verdict, &v.line, crate::jobs::now_ms());
            return;
        }
    }
    crate::dream_work::settled(storage, &task.id, &h.agent_id, v.verdict, &v.line, crate::jobs::now_ms());
    if v.verdict == "not_done" {
        // Free for another agent or a later pass; never handed back in this one.
        crate::loop_owner::release(storage, &task.id, &h.agent_id);
        crate::dream::free_again(storage, &task.id);
    }
    record(storage, &task.id, Some(Settled { verdict: Some(v.verdict.into()), why: Some(v.line), ..base }));
}

/// Queues a settle pass unless one is waiting (the worker runs one at a time).
pub fn enqueue(storage: &Storage, after_ms: i64) {
    let payload = serde_json::json!({});
    if storage.has_queued_job(KIND, &payload.to_string()) {
        return;
    }
    storage.enqueue_job(KIND, &payload, Some(crate::jobs::now_ms() + after_ms));
}

static LAST_ASKED: AtomicI64 = AtomicI64::new(0);

/// An agent changed (a job ended, a reply came, a coding job stopped): a
/// pass soon. Called from the agents' socket, so it never waits on the
/// database there, and asks at most every twenty seconds.
pub fn soon(app: &AppHandle) {
    let now = crate::jobs::now_ms();
    let last = LAST_ASKED.load(Ordering::SeqCst);
    if now - last < 20_000 || LAST_ASKED.compare_exchange(last, now, Ordering::SeqCst, Ordering::SeqCst).is_err() {
        return;
    }
    let app = app.clone();
    std::thread::spawn(move || enqueue(&app.state::<Storage>(), 20_000));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn made(agent: &str, at: i64) -> Made {
        Made { task_id: "t".into(), title: "Cut the launch reel".into(), kind: "video".into(), state: "started".into(), agent_id: Some(agent.into()), agent_name: Some("Reels Editor".into()), what: "A reel".into(), at }
    }

    fn owner(agent: &str, at: i64) -> Owner {
        Owner { agent_id: agent.into(), agent_name: "Code Helper".into(), at }
    }

    fn turn(id: &str, role: &str, text: &str, at: &str) -> crate::agents::AgentTurn {
        crate::agents::AgentTurn { id: id.into(), role: role.into(), text: text.into(), chips: None, card: None, image: None, step: None, mark: None, ack: None, at: at.into() }
    }

    #[test]
    fn a_dream_hand_over_and_its_own_claim_are_one() {
        let m = made("a", 1_000_000);
        // Its claim lands a few minutes after the message went.
        let h = handover_of(Some(&m), Some(&owner("a", 1_000_000 + 3 * 60_000))).unwrap();
        assert_eq!((h.at, h.kind.as_str()), (1_000_000, "video"));
        // The claim gone (the agent took another loop): the same hand-over.
        assert_eq!(handover_of(Some(&m), None).unwrap().at, 1_000_000);
        // A job asked in chat days later is a new hand-over.
        let later = handover_of(Some(&m), Some(&owner("a", 1_000_000 + 3 * 86_400_000))).unwrap();
        assert_eq!(later.kind, "");
        // Another agent's newer claim wins; a draft is no hand-over.
        assert_eq!(handover_of(Some(&m), Some(&owner("b", 1_000_000 + 60 * 60_000))).unwrap().agent_id, "b");
        assert!(handover_of(Some(&Made { state: "drafted".into(), agent_id: None, ..m.clone() }), None).is_none());
    }

    #[test]
    fn only_the_agents_newest_loop_reads_its_state() {
        let h = |agent: &str, at: i64| Handover { agent_id: agent.into(), agent_name: String::new(), at, kind: String::new(), what: String::new() };
        let all: HashMap<String, Handover> = [("old".to_string(), h("a", 0)), ("new".to_string(), h("a", 86_400_000)), ("other".to_string(), h("b", 2 * 86_400_000))].into();
        assert!(!is_current("old", &all["old"], &all));
        assert!(is_current("new", &all["new"], &all));
        assert_eq!(next_handover("old", &all["old"], &all), Some(86_400_000));
        assert_eq!(next_handover("new", &all["new"], &all), None);
    }

    #[test]
    fn running_work_is_working_and_a_wait_for_a_yes_needs_the_person() {
        assert_eq!(live_of(Some("idle"), Some("running"), None), Some("working"));
        assert_eq!(live_of(Some("idle"), Some("waiting_yes"), None), Some("needs_ok"));
        assert_eq!(live_of(Some("idle"), Some("waiting_choice"), None), Some("needs_ok"));
        assert_eq!(live_of(Some("idle"), Some("waiting_signin"), None), Some("working"));
        assert_eq!(live_of(Some("idle"), None, Some("working")), Some("working"));
        assert_eq!(live_of(Some("working"), None, None), Some("working"));
        assert_eq!(live_of(Some("waiting"), None, None), Some("needs_ok"));
        // Stopped: idle, and every job ended.
        assert_eq!(live_of(Some("idle"), Some("done"), Some("review")), None);
        assert_eq!(live_of(None, Some("failed"), None), None);
        assert_eq!(live_of(Some("paused"), None, None), None);
    }

    #[test]
    fn the_models_answer_is_read_and_tidied() {
        let v = parse_verdict(r#"{"verdict":"completed","line":"The reel was exported — after you said yes.","quote":"Yes, export all"}"#).unwrap();
        assert_eq!(v.verdict, "completed");
        assert_eq!(v.line, "The reel was exported, after you said yes.");
        assert_eq!(v.quote, "Yes, export all");
        let v = parse_verdict("Sure: {\"verdict\": \"needs_ok\", \"line\": \"A draft reply\\nwaits for you.\"}").unwrap();
        assert_eq!((v.verdict, v.line.as_str(), v.quote.as_str()), ("needs_ok", "A draft reply waits for you.", ""));
        assert_eq!(parse_verdict(r#"{"verdict":"not_done","line":""}"#).unwrap().line, "");
        // A close with no proof, an unknown word, or no JSON at all is no answer.
        assert!(parse_verdict(r#"{"verdict":"completed","line":"  "}"#).is_none());
        assert!(parse_verdict(r#"{"verdict":"done","line":"x"}"#).is_none());
        assert!(parse_verdict("nonsense").is_none());
        assert_eq!(plain_line(&"a ".repeat(200)).chars().count(), 220);
    }

    #[test]
    fn the_model_is_asked_once_per_hand_over_and_evidence() {
        let h = Handover { agent_id: "a".into(), agent_name: "Code Helper".into(), at: 1_000, kind: "code".into(), what: String::new() };
        let settled = Settled { agent_id: "a".into(), handed_at: 1_000, verdict: Some("needs_ok".into()), why: Some("A change waits.".into()), seen: "s1".into(), at: 2_000, live: None };
        assert!(!needs_asking(Some(&settled), &h, "s1"), "the same evidence keeps its verdict");
        assert!(needs_asking(Some(&settled), &h, "s2"), "a new reply or a job's end asks again");
        assert!(needs_asking(None, &h, "s1"));
        let newer = Handover { at: 1_000 + 86_400_000, ..h.clone() };
        assert!(needs_asking(Some(&settled), &newer, "s1"), "a new hand-over starts afresh");
        let running = Settled { live: Some("working".into()), verdict: None, ..settled.clone() };
        assert!(needs_asking(Some(&running), &h, "s1"), "it ran last time: judged once it stops");
    }

    #[test]
    fn verdicts_are_kept_per_loop_and_dropped_when_it_closes() {
        let s = Storage::in_memory_for_tests();
        let a = s.insert_task("Cut the launch reel", None, None, "Smart Jelly", None, "", None, None, "high", None);
        let b = s.insert_task("Fix the inbox scroll", None, None, "Smart Jelly", None, "", None, None, "high", None);
        let v = Settled { agent_id: "x".into(), handed_at: 1, verdict: Some("needs_ok".into()), why: Some("A cut waits.".into()), seen: "s".into(), at: 2, live: None };
        record(&s, &a.id, Some(v.clone()));
        record(&s, &b.id, Some(v.clone()));
        assert_eq!(all(&s).get(&a.id), Some(&v));
        s.update_task_status(&a.id, "done");
        record(&s, &b.id, Some(Settled { why: Some("Changed.".into()), ..v.clone() }));
        assert!(!all(&s).contains_key(&a.id));
        assert_eq!(all(&s)[&b.id].why.as_deref(), Some("Changed."));
        record(&s, &b.id, None);
        assert!(all(&s).is_empty());
    }

    /// Done work closes with its proof; work that came to
    /// nothing goes back to New and is free for another agent.
    #[test]
    fn a_verdict_closes_with_proof_keeps_a_wait_or_frees_the_loop() {
        let s = Storage::in_memory_for_tests();
        let h = Handover { agent_id: "a".into(), agent_name: "Code Helper".into(), at: 1_000, kind: "code".into(), what: String::new() };
        let base = Settled { agent_id: "a".into(), handed_at: 1_000, seen: "s".into(), at: 2_000, ..Default::default() };
        let done = s.insert_task("Add infinite scrolling to the inbox", None, None, "Smart Jelly", None, "", None, None, "high", None);
        let v = Verdict { verdict: "completed", line: "The inbox change was pushed after you approved it.".into(), quote: "Pushed".into() };
        apply(&s, &done, &h, "Code Helper", v, base.clone());
        let t = s.get_task(&done.id).unwrap();
        assert_eq!((t.status.as_str(), t.completed_by.as_deref()), ("done", Some("auto")));
        assert_eq!(t.completion_understanding.as_deref(), Some("Closed by Code Helper: The inbox change was pushed after you approved it."));
        assert_eq!(t.completion_evidence.as_deref(), Some("Pushed"));
        assert!(!all(&s).contains_key(&done.id), "a closed loop keeps no verdict");

        let waits = s.insert_task("Draft the reply to Rowan", None, None, "Smart Jelly", None, "", None, None, "high", None);
        apply(&s, &waits, &h, "Inbox Helper", Verdict { verdict: "needs_ok", line: "A draft reply waits for you to send.".into(), quote: String::new() }, base.clone());
        assert_eq!(s.get_task(&waits.id).unwrap().status, "open");
        assert_eq!(all(&s)[&waits.id].word(), Some("needs_ok"));
        assert_eq!(all(&s)[&waits.id].why.as_deref(), Some("A draft reply waits for you to send."));

        let failed = s.insert_task("Fix the inbox scroll", None, None, "Smart Jelly", None, "", None, None, "high", None);
        crate::loop_owner::claim(&s, &failed.id, "a", "Code Helper");
        apply(&s, &failed, &h, "Code Helper", Verdict { verdict: "not_done", line: "The coding job stopped before it finished.".into(), quote: String::new() }, base);
        assert_eq!(s.get_task(&failed.id).unwrap().status, "open");
        assert_eq!(all(&s)[&failed.id].word(), Some("not_done"));
        assert!(!crate::loop_owner::owners(&s).contains_key(&failed.id), "free for another agent");
    }

    #[test]
    fn the_judge_is_told_the_three_answers_in_plain_words() {
        let p = crate::deliberation::LOOP_SETTLES_INSTRUCTIONS;
        assert!(p.contains("\"completed\"") && p.contains("\"needs_ok\"") && p.contains("\"not_done\""));
        assert!(p.contains("The person's replies matter most"));
        assert!(p.contains("When unsure between completed and needs_ok, answer needs_ok"));
        assert!(!p.contains('\u{2014}') && !p.contains('\u{2013}'));
    }

    #[test]
    fn the_hand_overs_chat_starts_at_jellys_message_for_the_loop() {
        let turns = vec![
            turn("1", "user", "Make two launch pictures", "2026-11-20T10:00:00Z"),
            turn("2", "agent", "Made them.", "2026-11-20T10:05:00Z"),
            turn("3", "user", "Cut the reel.\n\nThis is for my open loop \"Cut the launch reel\" (Dream, while I'm away).", "2026-11-20T10:08:00Z"),
            turn("4", "agent", "Cut it. Export?", "2026-11-20T10:20:00Z"),
            turn("5", "user", "Yes, export all", "2026-11-20T11:00:00Z"),
        ];
        let at = |s: &str| chrono::DateTime::parse_from_rfc3339(s).unwrap().timestamp_millis();
        let got = turns_in(&turns, "Cut the launch reel", at("2026-11-20T09:59:00Z"), i64::MAX);
        assert_eq!(got.iter().map(|t| t.id.as_str()).collect::<Vec<_>>(), vec!["3", "4", "5"]);
        // Up to the agent's next hand-over only.
        let got = turns_in(&turns, "Cut the launch reel", at("2026-11-20T09:59:00Z"), at("2026-11-20T10:30:00Z"));
        assert_eq!(got.len(), 2);
        let h = Handover { agent_id: "a".into(), agent_name: "Reels Editor".into(), at: at("2026-11-20T10:07:00Z"), kind: "video".into(), what: "A reel for X".into() };
        let all_turns = turns_in(&turns, "Cut the launch reel", at("2026-11-20T09:59:00Z"), i64::MAX);
        let p = prompt_for("Cut the launch reel", &h, "Reels Editor", &[], None, false, &all_turns);
        assert!(p.contains("The person: Yes, export all") && p.contains("Reels Editor: Cut it. Export?"), "{p}");
        assert!(!p.contains("CODING"), "{p}");
        // New evidence changes what the verdict is for.
        assert_ne!(fingerprint(&h, &[], None, &all_turns[..2]), fingerprint(&h, &[], None, &all_turns));
    }

    #[test]
    fn jobs_are_read_from_the_live_one_and_the_recent_rows() {
        let at = |s: &str| chrono::DateTime::parse_from_rfc3339(s).unwrap().timestamp_millis();
        let status = crate::agents::AgentStatus {
            agent: crate::agents::Agent {
                id: "a".into(),
                name: "Reels Editor".into(),
                mark: String::new(),
                may_google: false,
                may_inbox: false,
                may_card: false,
                may_memory: false,
                agent_email: None,
                state: "idle".into(),
                last_line: None,
                last_at: None,
                created_at: String::new(),
                updated_at: String::new(),
                brief: String::new(),
            },
            task: Some(serde_json::json!({ "id": "j2", "goal": "Export the reel", "state": "done", "started_at": at("2026-11-20T11:01:00Z"), "outcome": "Exported 2 cuts" })),
            logins: vec![],
            skills_read: vec![],
            handoffs: vec![],
            tasks: vec![
                serde_json::json!({ "id": "j2", "title": "Export the reel", "state": "done", "started_at": "2026-11-20T11:01:00Z", "ended_at": "2026-11-20T11:04:00Z", "outcome": "Exported 2 cuts" }),
                serde_json::json!({ "id": "j1", "title": "Cut the reel", "state": "done", "started_at": "2026-11-20T10:09:00Z", "ended_at": "2026-11-20T10:19:00Z", "outcome": "Cut 2" }),
                serde_json::json!({ "id": "j0", "title": "Launch pictures", "state": "done", "started_at": "2026-11-19T10:00:00Z", "ended_at": null, "outcome": null }),
            ],
        };
        let jobs = jobs_in(&status, at("2026-11-20T10:00:00Z"), i64::MAX);
        assert_eq!(jobs.iter().map(|j| j.id.as_str()).collect::<Vec<_>>(), vec!["j1", "j2"]);
        assert_eq!(jobs[1].outcome, "Exported 2 cuts");
    }
}
