//! What each of an agent's runs did on this computer, for the build with
//! no account: what it was asked, how it ended, its steps in the browser,
//! the pages it read and the skills it read. The main app's server keeps
//! the same for an agent's panel ("Done lately" and its month line) and
//! the Dream page (the skill a hand-over followed); here the agent's
//! status answers from this log instead (owner, 2026-12-13: "if they choose
//! openapp or own subscription then they should be able to do all the
//! things they can do with main app").

use std::collections::HashSet;
use std::sync::Mutex;

use serde_json::{json, Value};

use crate::storage::Storage;

/// Runs kept per agent; the oldest go first.
const KEEP: usize = 200;
/// Skills read kept per agent.
const READ_KEEP: usize = 100;

fn key(agent_id: &str) -> String {
    format!("agent_job_log_{agent_id}")
}

fn read_key(agent_id: &str) -> String {
    format!("agent_skills_read_{agent_id}")
}

/// One write of a log at a time.
static EDIT: Mutex<()> = Mutex::new(());

fn iso(ms: i64) -> String {
    chrono::DateTime::from_timestamp_millis(ms).map(|d| d.to_rfc3339()).unwrap_or_default()
}

fn ms_of(v: Option<&Value>) -> Option<i64> {
    let v = v?;
    v.as_i64().or_else(|| v.as_f64().map(|f| f as i64)).or_else(|| chrono::DateTime::parse_from_rfc3339(v.as_str()?).ok().map(|t| t.timestamp_millis()))
}

/// A run as it started: when, and the browser job the agent had before,
/// so the job its run makes is told apart from an older one.
pub(crate) struct Began {
    at_ms: i64,
    job_before: Option<String>,
}

pub(crate) fn begin(storage: &Storage, agent_id: &str) -> Began {
    let job_before = crate::local_browser::last_job_record(storage, agent_id).and_then(|j| j.get("id").and_then(|i| i.as_str()).map(str::to_string));
    Began { at_ms: crate::jobs::now_ms(), job_before }
}

/// The run ended: its line in the log. `state` is "done", "failed" or
/// "stopped"; `title` what it was asked; `outcome` what it said.
pub(crate) fn end(storage: &Storage, agent_id: &str, began: &Began, title: &str, state: &str, outcome: &str) {
    let job = crate::local_browser::last_job_record(storage, agent_id).filter(|j| {
        let id = j.get("id").and_then(|i| i.as_str()).map(str::to_string);
        id.is_some() && id != began.job_before && ms_of(j.get("started_at")).is_some_and(|s| s >= began.at_ms - 1_000)
    });
    let skill = skills_read(storage, agent_id).into_iter().rev().find(|s| ms_of(s.get("at")).is_some_and(|at| at >= began.at_ms));
    let row = row_of(&uuid::Uuid::new_v4().to_string(), began.at_ms, crate::jobs::now_ms(), title, state, outcome, job.as_ref(), skill);
    let _one = EDIT.lock().unwrap_or_else(|e| e.into_inner());
    let mut all = rows(storage, agent_id);
    all.push(row);
    let over = all.len().saturating_sub(KEEP);
    all.drain(..over);
    storage.set_string_setting(&key(agent_id), &serde_json::to_string(&all).unwrap_or_else(|_| "[]".into()));
}

/// Every run kept, oldest first.
fn rows(storage: &Storage, agent_id: &str) -> Vec<Value> {
    serde_json::from_str(&storage.get_string_setting(&key(agent_id), "[]")).unwrap_or_default()
}

/// The runs that started this month (local time), newest first, as the
/// panel reads an agent's tasks (types.ts `LineTaskRow`).
pub(crate) fn this_month(storage: &Storage, agent_id: &str) -> Vec<Value> {
    month_of(rows(storage, agent_id), chrono::Local::now())
}

fn month_of(rows: Vec<Value>, now: chrono::DateTime<chrono::Local>) -> Vec<Value> {
    use chrono::{Datelike, TimeZone};
    let start = chrono::Local.with_ymd_and_hms(now.year(), now.month(), 1, 0, 0, 0).earliest().map(|d| d.timestamp_millis()).unwrap_or(0);
    let mut out: Vec<Value> = rows.into_iter().filter(|r| ms_of(r.get("started_at")).is_some_and(|s| s >= start)).collect();
    out.reverse();
    out
}

/// The distinct pages a run's browser trace was on ("12. at <address>: ...").
fn pages_in(trace: &[Value]) -> usize {
    let mut seen: HashSet<String> = HashSet::new();
    for line in trace.iter().filter_map(|l| l.as_str()) {
        let Some((_, rest)) = line.split_once(". at ") else { continue };
        let Some((url, _)) = rest.split_once(": ") else { continue };
        let url = url.split('#').next().unwrap_or(url).trim();
        if url.starts_with("http") {
            seen.insert(url.to_string());
        }
    }
    seen.len()
}

/// One run as the panel and the Dream page read it. Pure, for the tests.
#[allow(clippy::too_many_arguments)]
fn row_of(fallback_id: &str, started_ms: i64, ended_ms: i64, title: &str, state: &str, outcome: &str, job: Option<&Value>, skill: Option<Value>) -> Value {
    let one = |s: &str, n: usize| crate::openai::plain_dashes(&s.split_whitespace().collect::<Vec<_>>().join(" ")).chars().take(n).collect::<String>();
    let steps: Vec<Value> = job.and_then(|j| j.get("steps")).and_then(|s| s.as_array()).map(|a| a.iter().map(|s| json!({ "at": s.get("at").cloned().unwrap_or(Value::Null), "what": s.get("what").cloned().unwrap_or(Value::Null) })).collect()).unwrap_or_default();
    let trace: Vec<Value> = job.and_then(|j| j.get("trace")).and_then(|t| t.as_array()).cloned().unwrap_or_default();
    let site = job.and_then(|j| j.get("site")).and_then(|s| s.as_str()).filter(|s| !s.is_empty()).map(str::to_string);
    // A browser job's own id, so the settle step finds it by the id it saw.
    let id = job.and_then(|j| j.get("id")).and_then(|i| i.as_str()).filter(|i| !i.is_empty()).unwrap_or(fallback_id).to_string();
    let started = job.and_then(|j| ms_of(j.get("started_at"))).map(|s| s.min(started_ms).max(0)).unwrap_or(started_ms);
    let state = if matches!(state, "done" | "failed" | "stopped") { state } else { "done" };
    json!({
        "id": id,
        "state": state,
        "title": one(title, 160),
        "site": site,
        "step": steps.len(),
        "steps": steps,
        "started_at": iso(started),
        "ended_at": iso(ended_ms),
        "outcome": one(outcome, 300),
        "pages": pages_in(&trace),
        "receipt": Value::Null,
        "skill": skill.unwrap_or(Value::Null),
    })
}

/// A skill the agent read for a run: one of its own it followed, another
/// agent's, or one brought in from the person's other AI apps. For the
/// Dream page, which names the skill a hand-over's work followed.
pub(crate) fn note_skill_read(storage: &Storage, agent_id: &str, skill: &crate::agents::AgentSkill, from: Option<(&str, &str)>) {
    let mut v = json!({ "id": skill.id, "title": skill.title, "version": skill.version, "at": chrono::Utc::now().to_rfc3339() });
    if let Some((id, name)) = from {
        v["from_agent_id"] = json!(id);
        v["from_agent_name"] = json!(name);
    }
    let _one = EDIT.lock().unwrap_or_else(|e| e.into_inner());
    let mut all = skills_read(storage, agent_id);
    all.push(v);
    let over = all.len().saturating_sub(READ_KEEP);
    all.drain(..over);
    storage.set_string_setting(&read_key(agent_id), &serde_json::to_string(&all).unwrap_or_else(|_| "[]".into()));
}

/// The skills the agent read, oldest first, each `{id, title, version, at}`.
pub(crate) fn skills_read(storage: &Storage, agent_id: &str) -> Vec<Value> {
    serde_json::from_str(&storage.get_string_setting(&read_key(agent_id), "[]")).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn skill(id: &str, title: &str) -> crate::agents::AgentSkill {
        crate::agents::AgentSkill { id: id.into(), title: title.into(), when: String::new(), sites: Vec::new(), version: 3, runs: 3, updated_at: String::new(), text: String::new(), used_by: Vec::new(), derived_from: None }
    }

    #[test]
    fn a_run_with_the_browser_is_kept_with_its_steps_pages_and_skill() {
        let job = json!({
            "id": "k1", "site": "search.google.com", "started_at": 1_765_000_000_000i64,
            "steps": [{ "at": "2026-12-06T05:46:40Z", "what": "Opened search.google.com", "mark": "ok" }, { "at": "2026-12-06T05:47:00Z", "what": "Clicked \"Add property\"" }],
            "trace": ["1. at https://search.google.com/: Opened https://search.google.com/", "2. at https://search.google.com/#x: looked at the page", "3. at https://search.google.com/add: Clicked \"Add property\"", "4. Plan: a | b"],
        });
        let r = row_of("fallback", 1_765_000_000_500, 1_765_000_090_000, "Set up  Search Console \u{2014} for the site", "done", "It is set up.", Some(&job), Some(json!({ "id": "s1", "title": "Search Console" })));
        assert_eq!((r["id"].as_str(), r["state"].as_str(), r["site"].as_str(), r["step"].as_u64(), r["pages"].as_u64()), (Some("k1"), Some("done"), Some("search.google.com"), Some(2), Some(2)));
        assert_eq!(r["title"], "Set up Search Console, for the site");
        assert!(r["steps"][0].get("mark").is_none(), "the panel's rows carry at and what");
        assert_eq!(r["started_at"].as_str().unwrap(), iso(1_765_000_000_000));
        assert_eq!(r["skill"]["title"], "Search Console");
        assert!(r["receipt"].is_null());
        // A run with no browser: its own id, no site, nothing read.
        let plain = row_of("r2", 10, 20, "Draft the post", "failed", "", None, None);
        assert_eq!((plain["id"].as_str(), plain["site"].is_null(), plain["pages"].as_u64(), plain["state"].as_str()), (Some("r2"), true, Some(0), Some("failed")));
        assert_eq!(row_of("r3", 10, 20, "x", "weird", "", None, None)["state"], "done");
    }

    #[test]
    fn the_month_line_counts_only_this_months_runs_newest_first() {
        use chrono::TimeZone;
        let now = chrono::Local.with_ymd_and_hms(2026, 12, 13, 12, 0, 0).unwrap();
        let at = |d: u32| chrono::Local.with_ymd_and_hms(2026, if d == 0 { 11 } else { 12 }, if d == 0 { 30 } else { d }, 9, 0, 0).unwrap().timestamp_millis();
        let rows = vec![row_of("old", at(0), at(0), "November", "done", "", None, None), row_of("a", at(2), at(2), "First", "done", "", None, None), row_of("b", at(10), at(10), "Second", "stopped", "", None, None)];
        let got = month_of(rows, now);
        assert_eq!(got.iter().map(|r| r["id"].as_str().unwrap()).collect::<Vec<_>>(), vec!["b", "a"]);
    }

    #[test]
    fn skills_read_are_kept_for_the_dream_page_and_a_run_names_the_one_it_read() {
        let s = Storage::in_memory_for_tests();
        let began = begin(&s, "a1");
        note_skill_read(&s, "a1", &skill("s1", "Post on X"), Some(("a2", "Launch")));
        let read = skills_read(&s, "a1");
        assert_eq!((read[0]["id"].as_str(), read[0]["version"].as_u64(), read[0]["from_agent_name"].as_str()), (Some("s1"), Some(3), Some("Launch")));
        end(&s, "a1", &began, "Post the launch", "done", "Posted.");
        let rows = this_month(&s, "a1");
        assert_eq!(rows.len(), 1);
        assert_eq!((rows[0]["title"].as_str(), rows[0]["skill"]["id"].as_str()), (Some("Post the launch"), Some("s1")));
        assert!(this_month(&s, "a2").is_empty() && skills_read(&s, "a2").is_empty());
    }
}
