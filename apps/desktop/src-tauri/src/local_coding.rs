//! Coding jobs for the build with no account, as the main app has them
//! (owner, 2026-12-13: "if they choose openapp or own subscription then
//! they should be able to do all the things they can do with main app").
//!
//! The agent's code tool starts the same job a hosted agent's does: a plan
//! first (job_trust.rs), then Jelly picks where it runs (coding_place.rs):
//! on this computer with Claude Code or Codex, in its own copy on a branch
//! of its own (coding.rs), or in the person's own cloud coding service
//! (cloud_coding.rs). What the server keeps for an account is kept here:
//! the job's record, its card in the agent's chat rewritten in place, and
//! the Code tab's view (the same shapes as the server's coding_jobs.ts).
//! Nothing is pushed or merged unless the person presses Push on the card,
//! and that press goes through the sealed yes (actions.rs `code_push`).

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tauri::{AppHandle, Emitter, Manager};

use crate::agents::AgentTurn;
use crate::coding::Folder;
use crate::storage::Storage;

/// The code tool waits this long for a job: an agent's run waits up to 35
/// minutes on one of its tools (own_engine.rs TOOL_WAIT_MS).
const LIMIT: Duration = Duration::from_secs(30 * 60);
const TASK_MAX: usize = 4_000;
const STEPS_MAX: usize = 40;
const LOG_MAX: usize = 400;
/// Jobs the agent reads about, newest first.
const LINES_MAX: usize = 5;

const GONE: &str = "This coding job isn't on this computer any more.";

fn ok(text: &str) -> Value {
    json!({ "ok": true, "text": text })
}

fn refused(why: &str) -> Value {
    json!({ "ok": false, "error": why })
}

fn now() -> String {
    chrono::Utc::now().to_rfc3339()
}

fn clip(s: &str, n: usize) -> String {
    s.chars().take(n).collect()
}

// ---- the record ------------------------------------------------------------------------------

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub(crate) struct Step {
    pub at: String,
    pub text: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub(crate) struct FileRow {
    pub path: String,
    pub plus: i64,
    pub minus: i64,
}

/// One job as this computer keeps it: what the server keeps for an account.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub(crate) struct CodeJob {
    pub id: String,
    pub agent_id: String,
    pub task: String,
    /// The project's name, as its card shows it.
    pub folder: String,
    /// The project as the job was started on: a path, a folder's name or a
    /// repository, as coding_place.rs resolves it.
    pub place: String,
    /// "claude" or "codex".
    pub tool: String,
    pub branch: Option<String>,
    /// planned | starting | working | review | pushing | pushed | failed |
    /// stopped | discarded
    pub state: String,
    pub steps: Vec<Step>,
    pub log: Vec<String>,
    pub summary: Option<String>,
    pub files: Vec<FileRow>,
    pub diff: Option<String>,
    pub seconds: Option<u64>,
    pub url: Option<String>,
    pub error: Option<String>,
    pub turn_id: String,
    /// Where its card sits in the chat: when it was last started or carried on.
    pub turn_at: String,
    pub started_at: String,
    pub updated_at: String,
    pub base: Option<Value>,
    pub check: Option<Value>,
    pub present: Option<Value>,
    pub plan: Option<Value>,
    pub pictures: Vec<String>,
    /// The fingerprint of the change as it came back for review: Push sends
    /// exactly that change (coding.rs `push_reviewed`).
    pub reviewed: Option<String>,
}

fn new_job(id: &str, agent_id: &str, task: &str, folder: &str, place: &str, tool: &str, at: &str) -> CodeJob {
    CodeJob {
        id: id.into(),
        agent_id: agent_id.into(),
        task: clip(task, TASK_MAX),
        folder: folder.into(),
        place: place.into(),
        tool: if tool == "codex" { "codex".into() } else { "claude".into() },
        state: "starting".into(),
        turn_id: uuid::Uuid::new_v4().to_string(),
        turn_at: at.into(),
        started_at: at.into(),
        updated_at: at.into(),
        ..Default::default()
    }
}

fn dir() -> PathBuf {
    crate::coding::jobs_dir().join("open")
}

fn path_of(job_id: &str) -> PathBuf {
    dir().join(format!("{job_id}.json"))
}

fn safe_id(job_id: &str) -> bool {
    !job_id.is_empty() && job_id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
}

pub(crate) fn load(job_id: &str) -> Option<CodeJob> {
    if !safe_id(job_id) {
        return None;
    }
    serde_json::from_str(&std::fs::read_to_string(path_of(job_id)).ok()?).ok()
}

fn save(job: &CodeJob) {
    let _ = std::fs::create_dir_all(dir());
    let _ = std::fs::write(path_of(&job.id), serde_json::to_string(job).unwrap_or_default());
}

/// Every job of one agent, newest card first.
fn jobs_of(agent_id: &str) -> Vec<CodeJob> {
    let mut all: Vec<CodeJob> = std::fs::read_dir(dir())
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| serde_json::from_str::<CodeJob>(&std::fs::read_to_string(e.path()).ok()?).ok())
        .filter(|j| j.agent_id == agent_id)
        .collect();
    all.sort_by(|a, b| b.turn_at.cmp(&a.turn_at));
    all
}

/// One change to a record at a time: events come from the job's thread,
/// a late card reading and the person's presses. Held only over the file.
static EDIT: Mutex<()> = Mutex::new(());

fn update(job_id: &str, change: impl FnOnce(&mut CodeJob)) -> Option<CodeJob> {
    let _one = EDIT.lock().unwrap_or_else(|e| e.into_inner());
    let mut job = load(job_id)?;
    change(&mut job);
    save(&job);
    Some(job)
}

// ---- what the job's events say (the server's coding_jobs.ts, here) -----------------------------

fn names(v: Option<&Value>) -> Vec<String> {
    v.and_then(|x| x.as_array()).into_iter().flatten().filter_map(|p| p.as_str()).filter(|p| !p.trim().is_empty()).map(|p| clip(p, 120)).take(12).collect()
}

fn str_of(o: &Value, k: &str, n: usize) -> String {
    clip(o.get(k).and_then(|x| x.as_str()).unwrap_or("").trim(), n)
}

fn list_of(o: &Value, k: &str, n: usize) -> Vec<String> {
    o.get(k).and_then(|x| x.as_array()).into_iter().flatten().filter_map(|x| x.as_str()).filter(|x| !x.trim().is_empty()).take(n).map(|x| clip(x, 300)).collect()
}

/// A plan as the job sent it, kept only when sound.
fn plan_of(p: Option<&Value>, waiting: bool) -> Option<Value> {
    let o = p.filter(|p| p.is_object())?;
    let change = str_of(o, "change", 600);
    let done_means = list_of(o, "done_means", 4);
    if change.is_empty() || done_means.is_empty() {
        return None;
    }
    Some(json!({ "asked": str_of(o, "asked", 400), "change": change, "untouched": str_of(o, "untouched", 300), "done_means": done_means, "projects": list_of(o, "projects", 6), "missing": list_of(o, "missing", 6), "waiting": waiting }))
}

/// The card's words for the person, kept only when the model wrote them.
fn present_of(p: Option<&Value>) -> Option<Value> {
    let o = p.filter(|p| p.is_object())?;
    if o.get("asked") != Some(&Value::Bool(true)) {
        return None;
    }
    let checks: Vec<Value> = o.get("checks").and_then(|c| c.as_array()).into_iter().flatten().filter(|c| c.get("name").and_then(|n| n.as_str()).is_some()).take(8).map(|c| json!({ "name": str_of(c, "name", 120), "passed": c.get("passed") == Some(&Value::Bool(true)) })).collect();
    let done: Vec<Value> = o.get("done").and_then(|c| c.as_array()).into_iter().flatten().filter(|d| d.get("text").and_then(|n| n.as_str()).is_some()).take(4).map(|d| json!({ "text": str_of(d, "text", 300), "met": d.get("met") == Some(&Value::Bool(true)), "how": str_of(d, "how", 200) })).collect();
    let mut out = json!({ "visual": o.get("visual") == Some(&Value::Bool(true)), "title": str_of(o, "title", 120), "summary": str_of(o, "summary", 600), "made_with": str_of(o, "made_with", 60), "pictures": names(o.get("pictures")), "asked": true });
    if !checks.is_empty() {
        out["checks"] = checks.into();
    }
    if !done.is_empty() {
        out["done"] = done.into();
    }
    let shots: Vec<String> = names(o.get("shots")).into_iter().take(4).collect();
    if !shots.is_empty() {
        out["shots"] = shots.into();
    }
    if let Some(f) = o.get("fixed").and_then(|f| f.as_u64()).filter(|f| *f > 0) {
        out["fixed"] = f.into();
    }
    Some(out)
}

/// Jelly's check as the job sent it, kept only when sound.
fn check_of(c: Option<&Value>) -> Option<Value> {
    let o = c.filter(|c| c.is_object())?;
    let notes: Vec<String> = list_of(o, "notes", 4).into_iter().map(|n| clip(&n, 400)).collect();
    let fix = o.get("fix").and_then(|f| f.as_str()).map(str::trim).filter(|f| !f.is_empty()).map(|f| clip(f, 1_000));
    let verdict = if o.get("verdict").and_then(|v| v.as_str()) == Some("fix") && fix.is_some() { "fix" } else { "ready" };
    let mut out = json!({ "verdict": verdict, "notes": notes, "fix": if verdict == "fix" { json!(fix) } else { Value::Null } });
    if let Some(d) = o.get("done").filter(|d| d.is_array()) {
        out["done"] = d.clone();
    }
    Some(out)
}

/// The job with its events folded in, and whether its card changed (a
/// step, a new state) as opposed to its log. Pure, for the tests.
pub(crate) fn apply_events(mut j: CodeJob, events: &[Value], now: &str) -> (CodeJob, bool) {
    let mut card = false;
    for e in events.iter().take(200) {
        let text = clip(e.get("text").and_then(|t| t.as_str()).unwrap_or(""), 1_500);
        match e.get("kind").and_then(|k| k.as_str()).unwrap_or("") {
            "started" => {
                j.state = "working".into();
                if let Some(b) = e.get("branch").and_then(|b| b.as_str()).filter(|b| !b.is_empty()) {
                    j.branch = Some(clip(b, 120));
                }
                if let Some(t) = e.get("tool").and_then(|t| t.as_str()).filter(|t| *t == "claude" || *t == "codex") {
                    j.tool = t.into();
                }
                if let Some(f) = e.get("folder").and_then(|f| f.as_str()).filter(|f| !f.trim().is_empty()) {
                    j.folder = clip(f.trim(), 200);
                }
                let sha = e.pointer("/base/sha").and_then(|s| s.as_str()).unwrap_or("");
                if (4..=40).contains(&sha.len()) && sha.chars().all(|c| c.is_ascii_hexdigit()) {
                    let uncommitted = e.pointer("/base/uncommitted").and_then(|u| u.as_u64()).unwrap_or(0);
                    j.base = Some(json!({ "sha": clip(sha, 12), "subject": clip(e.pointer("/base/subject").and_then(|s| s.as_str()).unwrap_or(""), 80), "uncommitted": uncommitted }));
                }
                card = true;
            }
            "step" if !text.is_empty() => {
                j.steps.push(Step { at: now.into(), text: clip(&text, 200) });
                j.log.push(format!("› {text}"));
                card = true;
            }
            "say" | "log" if !text.is_empty() => j.log.extend(text.split('\n').map(|l| clip(l, 400))),
            "done" => {
                let ok = e.get("ok") != Some(&Value::Bool(false));
                j.state = if ok { "review".into() } else { "failed".into() };
                j.summary = Some(text.clone()).filter(|t| !t.is_empty());
                j.files = e
                    .get("files")
                    .and_then(|f| f.as_array())
                    .into_iter()
                    .flatten()
                    .take(200)
                    .map(|f| FileRow { path: clip(f.get("path").and_then(|p| p.as_str()).unwrap_or(""), 300), plus: f.get("plus").and_then(|n| n.as_i64()).unwrap_or(0), minus: f.get("minus").and_then(|n| n.as_i64()).unwrap_or(0) })
                    .collect();
                j.diff = e.get("diff").and_then(|d| d.as_str()).map(|d| clip(d, 24_000));
                j.seconds = e.get("seconds").and_then(|s| s.as_u64());
                j.check = check_of(e.get("check"));
                j.pictures = names(e.get("pictures"));
                j.present = present_of(e.get("present"));
                // A cloud job's work is on GitHub or the service's page already.
                if e.get("cloud") == Some(&Value::Bool(true)) && ok {
                    j.state = "pushed".into();
                    j.url = e.get("url").and_then(|u| u.as_str()).filter(|u| crate::coding::openable(u)).map(str::to_string);
                }
                card = true;
            }
            "failed" => {
                j.state = "failed".into();
                j.error = Some(if text.is_empty() { "It didn't start.".into() } else { text });
                card = true;
            }
            "pushed" => {
                j.state = "pushed".into();
                j.url = e.get("url").and_then(|u| u.as_str()).filter(|u| crate::coding::on_github(u)).map(str::to_string);
                j.error = None;
                card = true;
            }
            "push_failed" => {
                j.state = "review".into();
                j.error = Some(if text.is_empty() { "The push didn't go through.".into() } else { text });
                card = true;
            }
            "discarded" => {
                j.state = "discarded".into();
                card = true;
            }
            "plan" => {
                let waiting = e.get("waiting") == Some(&Value::Bool(true));
                if let Some(p) = plan_of(e.get("plan"), waiting) {
                    j.plan = Some(p);
                }
                if waiting && matches!(j.state.as_str(), "starting" | "waiting" | "planned") {
                    j.state = "planned".into();
                } else if e.get("waiting") == Some(&Value::Bool(false)) {
                    if let Some(p) = j.plan.as_mut() {
                        p["waiting"] = false.into();
                        if j.state == "planned" {
                            j.state = "starting".into();
                        }
                    }
                }
                card = true;
            }
            "present" => {
                if let Some(p) = present_of(e.get("present")).filter(|_| j.state == "review" || j.state == "pushed") {
                    j.present = Some(p);
                    if e.get("pictures").is_some_and(|p| p.is_array()) {
                        j.pictures = names(e.get("pictures"));
                    }
                    card = true;
                }
            }
            _ => {}
        }
    }
    let over = j.steps.len().saturating_sub(STEPS_MAX);
    j.steps.drain(..over);
    let over = j.log.len().saturating_sub(LOG_MAX);
    j.log.drain(..over);
    j.updated_at = now.into();
    (j, card)
}

fn tool_name(tool: &str) -> &'static str {
    if tool == "codex" { "Codex" } else { "Claude Code" }
}

/// The card the chat shows for a job: its last few steps; the rest is in
/// the Code tab. The shape of `CodingCardData` (types.ts).
pub(crate) fn coding_card(j: &CodeJob) -> Value {
    let plus: i64 = j.files.iter().map(|f| f.plus).sum();
    let minus: i64 = j.files.iter().map(|f| f.minus).sum();
    json!({
        "kind": "coding",
        "job_id": j.id,
        "tool": j.tool,
        "folder": j.folder,
        "branch": j.branch,
        "state": j.state,
        "steps": j.steps.iter().rev().take(6).rev().collect::<Vec<_>>(),
        "pictures": j.pictures,
        "step_count": j.steps.len(),
        "summary": j.summary,
        "files": j.files.len(),
        "plus": plus,
        "minus": minus,
        "seconds": j.seconds,
        "url": j.url,
        "error": j.error,
        "base": j.base,
        "check": j.check,
        "present": j.present,
        "plan": j.plan,
    })
}

/// What the Code tab reads (`CodingJobView`).
pub(crate) fn public_job(j: &CodeJob) -> Value {
    let mut v = coding_card(j);
    v["task"] = j.task.clone().into();
    v["log"] = json!(j.log);
    v["all_steps"] = json!(j.steps);
    v["file_list"] = json!(j.files);
    v["diff"] = json!(j.diff);
    v["started_at"] = j.started_at.clone().into();
    v["updated_at"] = j.updated_at.clone().into();
    v
}

fn first_sentence(s: &str) -> String {
    let one = s.split_whitespace().collect::<Vec<_>>().join(" ");
    let end = one.find(". ").or_else(|| one.find("! ")).or_else(|| one.find("? ")).map(|i| i + 1).unwrap_or(one.len());
    clip(&one[..end], 240)
}

/// What the chat says at the bottom when a job's state changes: the card
/// above changes in place, which nobody sees. Pure, for the tests.
pub(crate) fn end_line(before: &str, j: &CodeJob) -> Option<String> {
    // A push that didn't go through says why on the card itself.
    if before == j.state || (before == "pushing" && j.state == "review") {
        return None;
    }
    let p = |k: &str| j.present.as_ref().and_then(|p| p.get(k)).and_then(|v| v.as_str()).unwrap_or("").to_string();
    let visual = j.present.as_ref().and_then(|p| p.get("visual")).and_then(|v| v.as_bool());
    let said = if p("summary").is_empty() { j.summary.clone().unwrap_or_default() } else { p("summary") };
    let first = first_sentence(&said);
    let first = first.trim_end_matches(['.', '!', '?']);
    match j.state.as_str() {
        "review" if visual == Some(true) && !p("title").is_empty() => Some(format!("Done: {}. They are in the Library, and on the card above.", p("title").trim_end_matches(['.', '!', '?']))),
        "review" if !j.pictures.is_empty() && visual != Some(false) => {
            let n = j.pictures.len();
            Some(format!("Done: {} in the Library: {}.", if n == 1 { "the picture is".to_string() } else { format!("{n} pictures are") }, j.pictures.join(", ")))
        }
        "review" => {
            let n = j.files.len();
            let verdict = j.check.as_ref().and_then(|c| c.get("verdict")).and_then(|v| v.as_str());
            let notes = j.check.as_ref().and_then(|c| c.get("notes")).and_then(|v| v.as_array()).map(|a| a.len()).unwrap_or(0);
            let check = match verdict {
                Some("fix") => format!(" Jelly checked it and found {} to fix first; they are on the card.", if notes == 1 { "one thing".to_string() } else { format!("{notes} things") }),
                Some(_) => " Jelly checked it against the job and your rules: ready.".to_string(),
                None => String::new(),
            };
            Some(format!("Done: {} ({n} file{} changed).{check} Review it on the card above, then push it or discard it.", if first.is_empty() { "the change is made" } else { first }, if n == 1 { "" } else { "s" }))
        }
        "failed" => Some(format!("The coding job stopped: {}", clip(j.error.as_deref().filter(|e| !e.is_empty()).unwrap_or(if first.is_empty() { "it didn't finish" } else { first }), 240))),
        "pushed" => Some(match j.url.as_deref() {
            Some(u) if crate::coding::on_github(u) => "Pushed. Open the pull request from the card above.".to_string(),
            Some(_) => "Pushed. Open it from the card above.".to_string(),
            None => "Pushed.".to_string(),
        }),
        _ => None,
    }
}

/// One line on a job, as the agent reads it: a follow-up carries on the
/// right one by its id. Pure, for the tests.
pub(crate) fn job_line(j: &CodeJob) -> String {
    let task = clip(&j.task, 160);
    let who = tool_name(&j.tool);
    if j.state == "planned" {
        let change = j.plan.as_ref().and_then(|p| p.get("change")).and_then(|c| c.as_str()).unwrap_or("");
        return format!("job {} ({who} in {}): \"{task}\", waiting for the person's OK on its plan (shown in the chat): {}. When they answer about the plan (an OK, or a change), call code with this job_id and their exact words as task; do not start another job", j.id, j.folder, clip(change, 200));
    }
    let summary = j.summary.as_deref().map(|s| format!("; {}", clip(s, 300))).unwrap_or_default();
    let checked = match (j.check.as_ref().and_then(|c| c.get("verdict")).and_then(|v| v.as_str()), j.check.as_ref().and_then(|c| c.get("fix")).and_then(|f| f.as_str())) {
        (Some("fix"), Some(fix)) => format!("; Jelly's check found something to fix: {}", clip(fix, 300)),
        (Some(_), _) => "; Jelly's check: ready".to_string(),
        _ => String::new(),
    };
    let what = match j.state.as_str() {
        "review" if !j.pictures.is_empty() => format!("ended: its pictures are in your Library ({}), ready to use; do not run it again unless the person asks for a change{summary}", j.pictures.join(", ")),
        "review" => format!("ready for the person's review: {} file(s) changed{summary}{checked}. Only the person pushes it, with Push on its card", j.files.len()),
        "pushed" => format!("pushed{}", j.url.as_deref().map(|u| format!(" ({u})")).unwrap_or_default()),
        "failed" => format!("failed: {}", clip(j.error.as_deref().or(j.summary.as_deref()).unwrap_or(""), 200)),
        other => other.to_string(),
    };
    format!("job {} ({who} in {}{}): \"{task}\", {what}", j.id, j.folder, j.branch.as_deref().map(|b| format!(", branch {b}")).unwrap_or_default())
}

/// The agent's coding jobs for its prompt, newest first, so "fix it" or
/// "carry on" goes to the right job. Empty when it has none.
pub(crate) fn for_prompt(agent_id: &str) -> String {
    let lines: Vec<String> = jobs_of(agent_id).into_iter().filter(|j| j.state != "discarded").take(LINES_MAX).map(|j| format!("- {}", job_line(&j))).collect();
    if lines.is_empty() {
        return String::new();
    }
    format!("YOUR CODING JOBS (newest first; carry one on with code and its job_id):\n{}", lines.join("\n"))
}

// ---- the card in the chat ------------------------------------------------------------------

fn turn(text: &str, at: &str) -> AgentTurn {
    AgentTurn { id: uuid::Uuid::new_v4().to_string(), role: "agent".into(), text: text.into(), chips: None, card: None, image: None, step: None, mark: None, ack: None, at: at.into() }
}

fn card_turn(j: &CodeJob) -> AgentTurn {
    AgentTurn { id: j.turn_id.clone(), card: Some(coding_card(j)), ..turn(&format!("{} · {}", tool_name(&j.tool), j.folder), &j.turn_at) }
}

/// The card rewritten in place, and a line under it when the state changed.
fn show(j: &CodeJob, card: bool, before: &str) {
    let Some(app) = crate::agents::app() else { return };
    let storage = app.state::<Storage>();
    let end = end_line(before, j).map(|t| turn(&t, &now()));
    let mut turns = Vec::new();
    if card {
        turns.push(card_turn(j));
    }
    turns.extend(end.clone());
    if turns.is_empty() {
        return;
    }
    crate::agents::merge_turns(&storage, &j.agent_id, turns);
    if let Some(e) = &end {
        if let Some(a) = crate::local_agents::list(&storage).into_iter().find(|a| a.id == j.agent_id) {
            crate::agents::notice_local(app, &j.agent_id, &a.name, e);
        }
    }
    let _ = app.emit("agent-turns-changed", &j.agent_id);
    let _ = app.emit("agent-changed", json!({ "id": j.agent_id }));
    let _ = app.emit("agents-changed", ());
}

/// A job's events, as the server takes them for an account (coding.rs
/// `send`). A job not started here (one the app picked up again after a
/// restart) gets a record and a card of its own.
pub(crate) fn apply(agent_id: &str, job_id: &str, events: &[Value]) {
    if !safe_id(job_id) || agent_id.is_empty() {
        return;
    }
    let at = now();
    let (job, before, card) = {
        let _one = EDIT.lock().unwrap_or_else(|e| e.into_inner());
        let job = load(job_id).unwrap_or_else(|| {
            let planned = crate::job_trust::load_planned(job_id);
            let (task, place, tool) = planned.map(|p| (p.task, p.folder, p.tool)).unwrap_or_default();
            new_job(job_id, agent_id, &task, Path::new(&place).file_name().map(|n| n.to_string_lossy().to_string()).as_deref().unwrap_or(&place), &place, &tool, &at)
        });
        let before = job.state.clone();
        let (job, card) = apply_events(job, events, &at);
        save(&job);
        (job, before, card)
    };
    // The change as it came back for review: what Push sends.
    let job = if job.state == "review" && before != "review" {
        let print = crate::coding::change_print(job_id);
        update(job_id, |j| j.reviewed = print).unwrap_or(job)
    } else {
        job
    };
    show(&job, card, &before);
}

/// What the Code tab and the agent's page read: its newest job.
pub(crate) fn view(agent_id: &str) -> Value {
    let newest = jobs_of(agent_id).into_iter().next().map(|j| if cut_short(&j, &now()) { heal(j) } else { j });
    json!({ "job": newest.as_ref().map(public_job) })
}

/// A job left "at work" with nothing working on it for ten minutes: Smart
/// Jelly closed under it before it got going. Pure, for the tests.
fn cut_short(j: &CodeJob, now: &str) -> bool {
    let idle = match (chrono::DateTime::parse_from_rfc3339(&j.updated_at), chrono::DateTime::parse_from_rfc3339(now)) {
        (Ok(a), Ok(b)) => (b - a).num_minutes() >= 10,
        _ => false,
    };
    idle && matches!(j.state.as_str(), "starting" | "working" | "pushing") && !crate::coding::at_work(&j.id) && !crate::cloud_coding::is_cloud_job(&j.id) && crate::coding::waiting_start(&j.id).is_none()
}

/// Its card says so, never left working forever.
fn heal(j: CodeJob) -> CodeJob {
    let event = if j.state == "pushing" { json!({ "kind": "push_failed", "text": "The push was cut short when Smart Jelly closed. Press Push again." }) } else { json!({ "kind": "failed", "text": "Stopped when Smart Jelly closed. Ask again to start it." }) };
    apply(&j.agent_id, &j.id, &[event]);
    load(&j.id).unwrap_or(j)
}

// ---- the person's presses ------------------------------------------------------------------

/// Push, Discard or Stop from the job's card.
pub(crate) fn act(app: &AppHandle, agent_id: &str, job_id: &str, action: &str) -> Result<(), String> {
    let job = load(job_id).filter(|j| j.agent_id == agent_id).ok_or(GONE)?;
    match action {
        "stop" => {
            stop_job(&job);
            Ok(())
        }
        "discard" => {
            discard_job(&job);
            Ok(())
        }
        "push" => {
            if job.state != "review" {
                return Err("This change isn't ready to push yet.".into());
            }
            if let Some(j) = update(job_id, |j| {
                j.state = "pushing".into();
                j.error = None;
            }) {
                show(&j, true, "pushing");
            }
            let event = push_on_press(job_id);
            crate::coding::post(agent_id, job_id, vec![event]);
            let _ = app.emit("tasks-changed", ());
            Ok(())
        }
        _ => Err("That isn't something a coding job can do.".into()),
    }
}

fn stop_job(job: &CodeJob) {
    if job.state == "planned" {
        if crate::job_trust::decline(&job.id) {
            apply(&job.agent_id, &job.id, &[json!({ "kind": "discarded" })]);
        }
        return;
    }
    if crate::cloud_coding::is_cloud_job(&job.id) {
        crate::cloud_coding::stop(&job.id);
        return;
    }
    crate::coding::stop_here(&job.id);
    // Never got going (still being planned or placed): it ends here, and a
    // start that comes later finds the stop and does not run.
    if !crate::coding::at_work(&job.id) && matches!(job.state.as_str(), "starting" | "waiting") {
        apply(&job.agent_id, &job.id, &[json!({ "kind": "failed", "text": "Stopped before it started." })]);
    }
}

fn discard_job(job: &CodeJob) {
    if crate::coding::job_kept(&job.id) {
        // Its copy and branch go, and the card says so (coding.rs).
        crate::coding::discard_by_id(&job.id);
    } else {
        crate::job_trust::decline(&job.id);
        apply(&job.agent_id, &job.id, &[json!({ "kind": "discarded" })]);
    }
}

/// The person's press on Push: the change they reviewed goes to GitHub on
/// the job's own branch, through the sealed yes (actions.rs). Returns the
/// event for the card: pushed, or why not.
pub(crate) fn push_on_press(job_id: &str) -> Value {
    let job = load(job_id);
    // A change reviewed in Tasks (no card here) is the change as it is now.
    let reviewed = job.as_ref().and_then(|j| j.reviewed.clone()).or_else(|| crate::coding::change_print(job_id)).unwrap_or_default();
    let (folder, branch, files) = job.as_ref().map(|j| (j.folder.clone(), j.branch.clone().unwrap_or_default(), j.files.len())).unwrap_or_default();
    let Some(app) = crate::agents::app() else {
        return json!({ "kind": "push_failed", "text": "Smart Jelly isn't ready yet. Try again in a moment." });
    };
    let proposal = crate::actions::propose_code_push(job_id, &folder, &branch, files, &reviewed);
    match crate::actions::approve_sealed(&app.state::<Storage>(), &proposal.id, &proposal.seal) {
        Ok(a) if a.state == "done" => json!({ "kind": "pushed", "branch": branch, "url": a.link }),
        Ok(a) => json!({ "kind": "push_failed", "text": a.result.filter(|r| !r.trim().is_empty()).unwrap_or(a.card.failed) }),
        Err(e) => json!({ "kind": "push_failed", "text": e }),
    }
}

// ---- the agent's code tool -----------------------------------------------------------------

/// The agent's run ended (Stop in its Computer tab, or it finished).
fn run_over(agent_id: &str, key: &str) -> bool {
    crate::local_browser::ran(agent_id, key).is_none_or(|r| r.state == "done" || r.state == "stopped")
}

/// States a job rests in: the tool answers once its job is in one.
fn resting(state: &str) -> bool {
    matches!(state, "planned" | "review" | "pushed" | "failed" | "stopped" | "discarded")
}

/// The agent's code tool (agent_tools.rs): {task, folder, tool, job_id,
/// stop}. Blocking while the job runs, on the relay's own connection
/// thread, never the socket's loop; no database lock is held meanwhile.
pub(crate) fn tool(app: &AppHandle, key: &str, agent_id: &str, args: &Value) -> Value {
    let arg = |k: &str| args.get(k).and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
    let storage = app.state::<Storage>();
    let prev = Some(arg("job_id")).filter(|j| !j.is_empty()).and_then(|j| load(&j)).filter(|j| j.agent_id == agent_id);
    if args.get("stop").and_then(|s| s.as_bool()) == Some(true) {
        let job = prev.or_else(|| jobs_of(agent_id).into_iter().find(|j| matches!(j.state.as_str(), "starting" | "working" | "planned")));
        return match job {
            Some(j) => {
                stop_job(&j);
                ok(&format!("The coding job \"{}\" was told to stop; its card says so when it has ended.", clip(&j.task, 80)))
            }
            None => ok("No coding job of yours is running, so there is nothing to stop."),
        };
    }
    let task = clip(&arg("task"), TASK_MAX);
    if task.is_empty() {
        return refused("Say what the coding job is: the whole job, with everything the coder needs.");
    }
    let asked_tool = arg("tool");
    let asked_tool = if asked_tool == "claude" || asked_tool == "codex" { asked_tool } else { String::new() };
    let at = now();
    // A job carried on: their answer to its plan, or more on the same change.
    let (job, again) = match prev {
        Some(p) if matches!(p.state.as_str(), "starting" | "working" | "pushing") => {
            return ok(&format!("That coding job is still at work on \"{}\". Its card in your chat shows its progress; carry it on with its job_id once it has ended.", clip(&p.task, 80)));
        }
        Some(p) if p.state == "planned" => (p, true),
        Some(p) if !matches!(p.state.as_str(), "pushed" | "discarded") => {
            let job = update(&p.id, |j| {
                j.state = "starting".into();
                j.task = task.clone();
                j.summary = None;
                j.error = None;
                j.reviewed = None;
                j.turn_at = at.clone();
            })
            .unwrap_or(p);
            show(&job, true, "starting");
            (job, true)
        }
        _ => {
            if !can_code(&storage) {
                return refused(NO_CODER);
            }
            let (place, folder) = match where_to(&storage, &arg("folder")) {
                Ok(w) => w,
                // Not started: the agent finds the folder, or asks for it.
                Err(words) => return ok(&words),
            };
            let job = new_job(&uuid::Uuid::new_v4().to_string(), agent_id, &task, &folder, &place, &asked_tool, &at);
            save(&job);
            show(&job, true, "");
            (job, false)
        }
    };
    let first: String = clip(task.lines().next().unwrap_or(""), 80);
    crate::local_browser::step_note(app, agent_id, &format!("Started a coding job in {}: {first}", job.folder));
    crate::local_browser::trace_line(agent_id, &format!("coding job {} in {}: {}", &job.id[..8], job.place, clip(&task, 300)));
    let _ = app.emit("agent-changed", json!({ "id": agent_id }));
    // Stop in the agent's Computer tab stops the job too.
    let over = Arc::new(AtomicBool::new(false));
    {
        let (over, agent_id, key, job) = (over.clone(), agent_id.to_string(), key.to_string(), job.clone());
        std::thread::spawn(move || {
            while !over.load(Ordering::SeqCst) {
                if run_over(&agent_id, &key) {
                    stop_job(&load(&job.id).unwrap_or(job));
                    break;
                }
                std::thread::sleep(Duration::from_millis(500));
            }
        });
    }
    let tool_for = if asked_tool.is_empty() { job.tool.clone() } else { asked_tool };
    let started = Instant::now();
    // The plan first; a small or familiar job starts at once, anything else
    // waits for their OK on the card. Then Jelly picks where it runs.
    if crate::job_trust::gate(app, agent_id, &job.id, &tool_for, &job.place, &task, again) {
        crate::coding_place::route(app, agent_id, &job.id, &tool_for, &job.place, &task, again);
    }
    // A job on this computer has ended by now; a cloud job, or one started
    // from the plan's card, is followed until it rests.
    let mut pending = false;
    let end = loop {
        let now_job = load(&job.id).unwrap_or_else(|| job.clone());
        // Their answer to a plan was read before `gate` returned, so a plan
        // still waiting here is one that waits for them.
        if resting(&now_job.state) {
            break now_job;
        }
        if crate::coding_place::coding_pending(agent_id.to_string()).is_some_and(|p| p.job_id == job.id) {
            pending = true;
            break now_job;
        }
        if started.elapsed() > LIMIT || run_over(agent_id, key) {
            break now_job;
        }
        std::thread::sleep(Duration::from_millis(1_000));
    };
    over.store(true, Ordering::SeqCst);
    crate::local_browser::step_note(app, agent_id, &format!("The coding job in {} is {}", end.folder, state_words(&end.state)));
    println!("[local-coding] job {} rests: {}", &end.id[..8], end.state);
    ok(&answer(&end, pending))
}

fn state_words(state: &str) -> &'static str {
    match state {
        "review" => "ready for review",
        "pushed" => "on GitHub",
        "failed" => "stopped without finishing",
        "planned" => "waiting for the plan's OK",
        "discarded" => "discarded",
        _ => "still at work",
    }
}

const NO_CODER: &str = "No coding tool is set up yet, so no coding job can start. The person can install Claude Code or Codex and sign in, or connect a cloud coding service, in Settings, Connected apps, Coding.";

/// A coding tool signed in here, or a cloud service connected.
fn can_code(storage: &Storage) -> bool {
    crate::coding::tools().iter().any(|t| t.found && t.signed_in != Some(false)) || crate::cloud_coding::options(storage).iter().any(|o| o.connected)
}

/// Where a job runs, as (what coding_place resolves, the name its card
/// shows). A path is checked and its git project allowed, as Add a folder
/// does; a name is one of the projects Jelly may work on. Err is the
/// agent's answer when there is none.
fn where_to(storage: &Storage, asked: &str) -> Result<(String, String), String> {
    let folders = crate::coding_place::work_folders(storage);
    let ticks = crate::coding_place::ticked(storage);
    let home = dirs::home_dir().ok_or("The home folder could not be found, so no coding job can start.")?;
    let is_path = asked.starts_with('/') || asked.starts_with('~') || Path::new(asked).is_absolute();
    if is_path {
        let real = pick(asked, &folders, &home, &[crate::accounts::data_dir()])?;
        let root = crate::coding::git_root(&real).ok_or_else(|| format!("{} isn't a git project. A coding job works on a branch of its own in a git project, so the person's own files are never touched. Ask them to make it one, or name another folder.", real.display()))?;
        // Only a project folder, never the home folder or a system one.
        let root = check(Path::new(&root), &home, &[crate::accounts::data_dir()])?;
        let f = crate::coding::allow_folder(storage, &root.display().to_string());
        return Ok((f.path, f.name));
    }
    match crate::coding_place::resolve(asked, &ticks, &folders, &crate::coding_place::local_map(storage)) {
        Some(t) => {
            let name = t.folder.as_ref().map(|f| f.name.clone()).or_else(|| t.repo.as_ref().map(|r| r.rsplit('/').next().unwrap_or(r).to_string())).unwrap_or_else(|| asked.to_string());
            let place = if asked.is_empty() { t.repo.clone().or_else(|| t.folder.as_ref().map(|f| f.path.clone())).unwrap_or_default() } else { asked.to_string() };
            Ok((place, name))
        }
        None => Err(ask_words(Some(asked).filter(|a| !a.is_empty()), &folders, &ticks)),
    }
}

fn answer(j: &CodeJob, pending: bool) -> String {
    if pending {
        return "Nothing has started yet: the job needs GitHub connected or the project's folder on this computer. A card in your chat asks the person to connect GitHub; Not now runs it here when its folder is here. Tell them in one line.".into();
    }
    let at = format!("{} ({})", j.folder, j.id);
    match j.state.as_str() {
        "planned" => format!("Nothing has started yet: the plan for the coding job in {at} waits for the person's OK on its card in your chat. Tell them in one line. When they answer you about it, call code again with job_id {} and their exact words as task.", j.id),
        "review" => {
            let present = |k: &str| j.present.as_ref().and_then(|p| p.get(k)).and_then(|v| v.as_str()).unwrap_or("").to_string();
            let mut out = format!("The coding job in {at} finished, on the branch {}.", j.branch.as_deref().unwrap_or("of its own"));
            if !present("title").is_empty() {
                out.push_str(&format!(" {}. {}", present("title").trim_end_matches('.'), present("summary")));
            }
            if j.files.is_empty() {
                out.push_str(" It changed no files.");
            } else {
                let more = if j.files.len() > 20 { format!(", and {} more", j.files.len() - 20) } else { String::new() };
                out.push_str(&format!(" Files changed ({}): {}{more}.", j.files.len(), j.files.iter().take(20).map(|f| f.path.as_str()).collect::<Vec<_>>().join(", ")));
            }
            if !j.pictures.is_empty() {
                out.push_str(&format!(" Pictures, kept in your Library: {}. look_at shows one.", j.pictures.join(", ")));
            }
            match (j.check.as_ref().and_then(|c| c.get("verdict")).and_then(|v| v.as_str()), j.check.as_ref().and_then(|c| c.get("fix")).and_then(|f| f.as_str())) {
                (Some("fix"), Some(fix)) => out.push_str(&format!(" Jelly's check still found something to fix: {fix}")),
                (Some(_), _) => out.push_str(" Jelly checked it against the job and their rules: ready."),
                _ => {}
            }
            if let Some(s) = j.summary.as_deref().map(|s| crate::openai::plain_dashes(s.trim())).filter(|s| !s.is_empty()) {
                out.push_str(&format!("\n\nWhat it says it did:\n{s}"));
            }
            out.push_str("\n\nNothing was pushed: the change waits on its card in your chat, where only the person can push it or discard it.");
            out
        }
        "pushed" => format!("The coding job in {at} ran in the cloud. {}{}", j.summary.as_deref().unwrap_or(""), j.url.as_deref().map(|u| format!(" Its page: {u}")).unwrap_or_default()),
        "failed" => format!("The coding job in {at} did not finish: {}", j.error.as_deref().or(j.summary.as_deref()).unwrap_or("it ended without a result.")),
        "discarded" => format!("The coding job in {at} was discarded."),
        _ => format!("The coding job in {at} is still at work. Its card in your chat shows its progress, and a line there says when it ends."),
    }
}

// ---- which folder ---------------------------------------------------------------------------

/// A folder named by its path, or the name of one jobs may use. Err is the
/// agent's answer when there is none. Pure, for the tests.
pub(crate) fn pick(asked: &str, known: &[Folder], home: &Path, off_limits: &[PathBuf]) -> Result<PathBuf, String> {
    if asked.is_empty() {
        return Err(ask_words(None, known, &[]));
    }
    let expanded = if asked == "~" {
        home.to_path_buf()
    } else if let Some(rest) = asked.strip_prefix("~/") {
        home.join(rest)
    } else {
        PathBuf::from(asked)
    };
    if expanded.is_absolute() {
        return check(&expanded, home, off_limits);
    }
    let trimmed = asked.trim_end_matches('/');
    match known.iter().find(|f| f.name.eq_ignore_ascii_case(trimmed) || Path::new(&f.path).file_name().is_some_and(|n| n.to_string_lossy().eq_ignore_ascii_case(trimmed))) {
        Some(f) => check(Path::new(&f.path), home, off_limits),
        None => Err(ask_words(Some(asked), known, &[])),
    }
}

fn ask_words(asked: Option<&str>, known: &[Folder], repos: &[String]) -> String {
    let mut out = String::from("No coding job started: it needs the project, as its folder on this computer or a repository Jelly may work on. ");
    if let Some(a) = asked {
        out.push_str(&format!("\"{a}\" is not one this computer knows. "));
    }
    let mut list: Vec<String> = known.iter().take(12).map(|f| format!("{} ({})", f.name, f.path)).collect();
    list.extend(repos.iter().filter(|r| !known.iter().any(|f| r.rsplit('/').next().is_some_and(|n| n.eq_ignore_ascii_case(&f.name)))).take(12).cloned());
    if !list.is_empty() {
        out.push_str(&format!("Projects coding jobs may use: {}. If the job is for one of them, call code again with it as folder. ", list.join("; ")));
    }
    out.push_str("Otherwise look in the person's memory for where this project lives, or ask the person for the folder's full path, then call code again with it as folder.");
    out
}

/// Only a project folder inside the home folder: never the home folder
/// itself, one of the folders the system keeps there, a hidden one, or
/// Smart Jelly's own data.
fn check(path: &Path, home: &Path, off_limits: &[PathBuf]) -> Result<PathBuf, String> {
    let Ok(real) = path.canonicalize() else {
        return Err(format!("There is no folder at {}. Check the path, then call code again.", path.display()));
    };
    if !real.is_dir() {
        return Err(format!("{} is a file, not a folder. Give the project's folder.", path.display()));
    }
    const NOT: &str = "That folder can't be used for coding. Give a project's own folder inside the home folder, not the home folder itself, Desktop, Documents, Downloads or a system folder.";
    let home = home.canonicalize().unwrap_or_else(|_| home.to_path_buf());
    let Ok(inside) = real.strip_prefix(&home) else { return Err(NOT.into()) };
    let parts: Vec<String> = inside.components().map(|c| c.as_os_str().to_string_lossy().into_owned()).collect();
    let Some(top) = parts.first() else { return Err(NOT.into()) };
    const CONTAINERS: [&str; 8] = ["Desktop", "Documents", "Downloads", "Pictures", "Movies", "Music", "Public", "Applications"];
    if top.starts_with('.') || top == "Library" || top == "AppData" || (parts.len() == 1 && CONTAINERS.contains(&top.as_str())) {
        return Err(NOT.into());
    }
    if off_limits.iter().any(|o| o.canonicalize().map(|o| real.starts_with(&o) || o.starts_with(&real)).unwrap_or(false)) {
        return Err(NOT.into());
    }
    Ok(real)
}

/// Every named prompt in this file, for the registry test: the job's own
/// instructions are coding.rs's, as for an account.
#[cfg(test)]
pub(crate) fn named_prompts() -> Vec<String> {
    Vec::new()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("jelly-local-coding-{name}-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&d).unwrap();
        d.canonicalize().unwrap()
    }

    fn plain(words: &str) {
        assert!(!words.contains('\u{2014}') && !words.contains('\u{2013}'), "{words}");
        for inside in ["server", "proxy", "status code", "localhost", "api."] {
            assert!(!words.to_lowercase().contains(inside), "{inside} in {words}");
        }
    }

    fn job() -> CodeJob {
        new_job("job-1", "agent-1", "Make the settings page scroll", "site", "/w/site", "", "2026-12-13T10:00:00Z")
    }

    #[test]
    fn a_job_runs_in_a_project_folder_named_or_used_before_and_otherwise_asks() {
        let home = scratch("home");
        let site = home.join("Projects").join("site");
        std::fs::create_dir_all(&site).unwrap();
        std::fs::create_dir_all(home.join("Documents").join("app")).unwrap();
        std::fs::create_dir_all(home.join(".ssh")).unwrap();
        std::fs::create_dir_all(home.join("Downloads")).unwrap();
        let data = home.join("Library").join("Smart Jelly");
        std::fs::create_dir_all(&data).unwrap();
        let known = vec![Folder { name: "site".into(), path: site.display().to_string() }];
        assert_eq!(pick(&site.display().to_string(), &[], &home, &[data.clone()]).unwrap(), site);
        assert_eq!(pick("~/Projects/site", &[], &home, &[]).unwrap(), site);
        assert_eq!(pick("Site", &known, &home, &[]).unwrap(), site);
        assert_eq!(pick("~/Documents/app", &[], &home, &[]).unwrap(), home.join("Documents/app"), "a project inside Documents is fine");
        let asked = pick("", &known, &home, &[]).unwrap_err();
        assert!(asked.starts_with("No coding job started") && asked.contains(&site.display().to_string()) && asked.contains("memory"), "{asked}");
        assert!(pick("blog", &known, &home, &[]).unwrap_err().contains("\"blog\" is not one"));
        assert!(pick("~/nothing-here", &known, &home, &[]).unwrap_err().contains("There is no folder"));
        for bad in ["~", "~/Documents", "~/Downloads", "~/.ssh", "~/Library/Smart Jelly", "/"] {
            assert!(pick(bad, &known, &home, &[data.clone()]).unwrap_err().contains("can't be used for coding"), "{bad}");
        }
        assert!(pick("~/Projects", &[], &home, &[site.clone()]).is_err(), "a folder holding Jelly's data");
        let words = ask_words(None, &known, &["me/site".into(), "me/blog".into()]);
        assert!(words.contains("me/blog") && !words.contains("me/site"), "a repository whose folder is listed is named once: {words}");
        let _ = std::fs::remove_dir_all(&home);
    }

    /// The same states and card the server keeps for an account.
    #[test]
    fn events_build_the_card_as_the_server_does() {
        let at = "2026-12-13T10:01:00Z";
        let (j, card) = apply_events(job(), &[json!({ "kind": "plan", "waiting": true, "plan": { "asked": "Scroll", "change": "The settings page scrolls", "done_means": ["It scrolls on a small window"], "projects": ["site"] } })], at);
        assert!(card);
        assert_eq!(j.state, "planned");
        assert_eq!(j.plan.as_ref().unwrap()["waiting"], true);
        let (j, _) = apply_events(j, &[json!({ "kind": "plan", "waiting": false, "plan": { "change": "The settings page scrolls", "done_means": ["It scrolls"] } })], at);
        assert_eq!(j.state, "starting", "agreed: it starts");
        let (j, card) = apply_events(j, &[json!({ "kind": "started", "tool": "codex", "folder": "site", "branch": "jelly/settings-page-scroll-abc123", "base": { "sha": "a1b2c3d", "subject": "Last work", "uncommitted": 2 } })], at);
        assert!(card);
        assert_eq!((j.state.as_str(), j.tool.as_str(), j.branch.as_deref()), ("working", "codex", Some("jelly/settings-page-scroll-abc123")));
        assert_eq!(j.base.as_ref().unwrap()["uncommitted"], 2);
        let (j, card) = apply_events(j, &[json!({ "kind": "say", "text": "Looking at it" })], at);
        assert!(!card, "words go to the log, not the card");
        let (j, _) = apply_events(j, &[json!({ "kind": "step", "text": "Edited src/settings.tsx" })], at);
        let (j, _) = apply_events(
            j,
            &[json!({ "kind": "done", "ok": true, "text": "Made it scroll. Checks passed.", "files": [{ "path": "src/settings.tsx", "plus": 4, "minus": 1 }], "diff": "+overflow: auto", "seconds": 61, "check": { "verdict": "ready", "notes": [], "fix": null }, "present": { "asked": true, "visual": false, "title": "The settings page scrolls", "summary": "It scrolls now.", "made_with": "Made with Codex", "pictures": [] } })],
            at,
        );
        assert_eq!(j.state, "review");
        let c = coding_card(&j);
        assert_eq!((c["kind"].as_str(), c["files"].as_u64(), c["plus"].as_i64(), c["minus"].as_i64()), (Some("coding"), Some(1), Some(4), Some(1)));
        assert_eq!(c["step_count"], 1);
        let v = public_job(&j);
        assert_eq!(v["file_list"][0]["path"], "src/settings.tsx");
        assert!(v["log"].as_array().unwrap().iter().any(|l| l == "Looking at it"));
        let line = end_line("working", &j).unwrap();
        assert!(line.starts_with("Done: It scrolls now (1 file changed).") && line.contains("ready") && line.contains("push it or discard it"), "{line}");
        plain(&line);
        let (failed, _) = apply_events(j.clone(), &[json!({ "kind": "push_failed", "text": "GitHub refused access." })], at);
        assert_eq!((failed.state.as_str(), failed.error.as_deref()), ("review", Some("GitHub refused access.")));
        let (pushed, _) = apply_events(j.clone(), &[json!({ "kind": "pushed", "url": "https://github.com/me/site/pull/7" })], at);
        assert_eq!((pushed.state.as_str(), pushed.url.as_deref()), ("pushed", Some("https://github.com/me/site/pull/7")));
        assert_eq!(end_line("pushing", &pushed).unwrap(), "Pushed. Open the pull request from the card above.");
        let (odd, _) = apply_events(j, &[json!({ "kind": "pushed", "url": "https://elsewhere.example/x" })], at);
        assert_eq!(odd.url, None, "only a GitHub page is kept");
    }

    #[test]
    fn a_cloud_job_ends_on_its_own_page_and_never_offers_push() {
        let (j, _) = apply_events(job(), &[json!({ "kind": "started", "tool": "copilot", "folder": "me/site", "cloud": true })], "t");
        assert_eq!(j.tool, "claude", "a cloud service is not a tool on this computer");
        let (j, _) = apply_events(j, &[json!({ "kind": "done", "ok": true, "cloud": true, "text": "GitHub Copilot opened a pull request.", "url": "https://github.com/me/site/pull/9", "files": [] })], "t");
        assert_eq!((j.state.as_str(), j.url.as_deref()), ("pushed", Some("https://github.com/me/site/pull/9")));
        let (f, _) = apply_events(job(), &[json!({ "kind": "failed", "text": "Cursor didn't accept the saved key. Paste it again in Settings, Connected apps." })], "t");
        let line = end_line("working", &f).unwrap();
        assert!(line.starts_with("The coding job stopped: Cursor didn't accept"), "{line}");
    }

    #[test]
    fn a_job_that_made_pictures_says_so_and_the_agent_reads_its_jobs() {
        let (j, _) = apply_events(job(), &[json!({ "kind": "done", "ok": true, "text": "Made two.", "pictures": ["a.png", "b.png"], "files": [{ "path": "a.html", "plus": 9, "minus": 0 }] })], "t");
        assert_eq!(end_line("working", &j).unwrap(), "Done: 2 pictures are in the Library: a.png, b.png.");
        assert!(job_line(&j).contains("pictures are in your Library (a.png, b.png)"));
        let (p, _) = apply_events(job(), &[json!({ "kind": "plan", "waiting": true, "plan": { "change": "Scroll", "done_means": ["It scrolls"] } })], "t");
        let line = job_line(&p);
        assert!(line.contains("job job-1") && line.contains("waiting for the person's OK") && line.contains("job_id"), "{line}");
        let (r, _) = apply_events(job(), &[json!({ "kind": "done", "ok": true, "text": "Done.", "files": [{ "path": "x.rs", "plus": 1, "minus": 1 }], "check": { "verdict": "fix", "notes": ["A debug line is left in."], "fix": "Take the debug line out." } })], "t");
        let line = job_line(&r);
        assert!(line.contains("Only the person pushes it") && line.contains("Take the debug line out."), "{line}");
        plain(&line);
    }

    #[test]
    fn a_record_and_its_card_are_kept_on_this_computer() {
        crate::coding::test_jobs_dir("open-records");
        let j = job();
        save(&j);
        apply("agent-1", "job-1", &[json!({ "kind": "started", "branch": "jelly/x-1" }), json!({ "kind": "step", "text": "Read the page" })]);
        let kept = load("job-1").unwrap();
        assert_eq!((kept.state.as_str(), kept.steps.len()), ("working", 1));
        let v = view("agent-1");
        assert_eq!(v["job"]["job_id"], "job-1");
        assert_eq!(v["job"]["task"], "Make the settings page scroll");
        assert!(view("agent-2")["job"].is_null(), "another agent's job is not shown");
        assert!(for_prompt("agent-1").contains("job job-1"));
        assert!(load("../escape").is_none(), "only a job id names a record");
    }

    #[test]
    fn only_a_job_left_idle_is_called_cut_short() {
        let j = CodeJob { state: "working".into(), updated_at: "2026-12-13T10:00:00Z".into(), ..job() };
        assert!(!cut_short(&j, "2026-12-13T10:05:00Z"), "five quiet minutes is still work");
        assert!(!cut_short(&CodeJob { state: "review".into(), ..j.clone() }, "2026-12-13T11:00:00Z"), "a change waiting is not cut short");
        let (pushed_back, _) = apply_events(CodeJob { state: "pushing".into(), ..j }, &[json!({ "kind": "push_failed", "text": "GitHub refused access." })], "t");
        assert_eq!(end_line("pushing", &pushed_back), None, "a failed push says why on the card, not as a new Done line");
    }

    #[test]
    fn answers_say_what_happened_in_plain_words() {
        let (p, _) = apply_events(job(), &[json!({ "kind": "plan", "waiting": true, "plan": { "change": "Scroll", "done_means": ["It scrolls"] } })], "t");
        let a = answer(&p, false);
        assert!(a.contains("waits for the person's OK") && a.contains("job_id job-1"), "{a}");
        let (r, _) = apply_events(job(), &[json!({ "kind": "done", "ok": true, "text": "Made it scroll.", "files": [{ "path": "x.tsx", "plus": 1, "minus": 0 }] }), json!({ "kind": "started", "branch": "jelly/b" })], "t");
        let r = CodeJob { state: "review".into(), ..r };
        let a = answer(&r, false);
        assert!(a.contains("Files changed (1): x.tsx.") && a.contains("Nothing was pushed") && a.contains("only the person can push it"), "{a}");
        for a in [a, answer(&job(), true), answer(&CodeJob { state: "failed".into(), error: Some("Codex isn't on this Mac.".into()), ..job() }, false)] {
            plain(&a);
        }
        plain(NO_CODER);
    }
}
