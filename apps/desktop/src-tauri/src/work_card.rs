//! One card for each piece of work an agent, an outside app or Jelly has
//! running or waiting on the person, built from facts only: what it did,
//! the checks that really ran, what is still open, and the buttons that
//! are true for its state. The phone draws it (`phone.rs` sends it as
//! `work`), and the Mac's own screens read the same state and line
//! (`loop_owner.rs`, `coding_loop_change`).
//!
//! The rule that decides the state is `state_of`. A check that did not
//! run is not counted as passed, and a job cut short is never ready.

use serde::Serialize;
use serde_json::Value;

use crate::coding::JobFacts;
use crate::phone::Picture;

#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct Btn {
    pub label: &'static str,
    pub act: &'static str,
}

#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct Step {
    pub text: String,
    pub now: bool,
}

#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct CheckRow {
    pub name: String,
    pub passed: bool,
}

#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct DoneRow {
    pub text: String,
    pub met: bool,
}

/// The card, in the field names the phone page reads.
#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct Work {
    /// The job's id, else the task's: one card each.
    pub key: String,
    /// "code" | "browser" | "app" | "jelly"
    pub kind: &'static str,
    /// "working" | "plan" | "ready" | "stopped" | "empty"
    pub state: &'static str,
    pub title: String,
    pub did: Option<String>,
    pub facts: Option<String>,
    pub files: Option<u32>,
    pub checks: Vec<CheckRow>,
    pub done: Vec<DoneRow>,
    pub open: Vec<String>,
    pub steps: Vec<Step>,
    pub step_count: Option<i64>,
    pub started_at: Option<i64>,
    pub seen_at: Option<i64>,
    pub notes: Option<String>,
    pub pictures: Vec<Picture>,
    pub fine: String,
    pub main: Option<Btn>,
    pub more: Vec<Btn>,
    pub quiet: Vec<Btn>,
    pub job_id: Option<String>,
    pub task_id: Option<String>,
    pub agent_id: Option<String>,
}

const NOTES_MAX: usize = 1_500;
const STEPS_MAX: usize = 5;
const ROWS_MAX: usize = 8;
const LINE_MAX: usize = 240;

const CODE_FINE: &str = "Nothing was pushed. Nothing is sent without your OK.";
const PICTURES_FINE: &str = "Saving them also saves the pages behind these pictures to your project on GitHub. Nothing is pushed without your OK.";
const PLAIN_FINE: &str = "Nothing is sent without your OK.";
const WORKING_FINE: &str = crate::os_words::by_os!("Running on your Mac.", "Running on your PC.");

const DISCARD: Btn = Btn { label: "Discard", act: "discard" };
const TELL: Btn = Btn { label: "Tell it what to do", act: "tell" };
const CHANGE: Btn = Btn { label: "Change something", act: "change" };
const STOP: Btn = Btn { label: "Stop", act: "stop" };
const DONE: Btn = Btn { label: "Mark done", act: "done" };

fn cut(s: &str, max: usize) -> String {
    let s = s.trim();
    if s.chars().count() <= max {
        return s.to_string();
    }
    format!("{}…", s.chars().take(max).collect::<String>().trim_end())
}

fn some(s: &str, max: usize) -> Option<String> {
    Some(cut(s, max)).filter(|s| !s.is_empty())
}

fn count(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

// ---- the state rule ------------------------------------------------------------------------------

/// What the state rule reads of a job. Only facts on record.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Seen<'a> {
    pub running: bool,
    /// Its plan waits for the person before it starts.
    pub plan_waiting: bool,
    /// "review" | "empty" | "failed" | "pushed", None when no end was kept.
    pub ended: Option<&'a str>,
    pub files: u32,
    pub pictures: usize,
    /// The reviewer's verdict, when it was reviewed.
    pub verdict: Option<&'a str>,
    /// Checks that ran and failed. A check that did not run is not here,
    /// and is never counted as passed.
    pub checks_failed: usize,
    /// "Done means" items judged not met.
    pub unmet: usize,
    /// Why it was cut short, when it was.
    pub unfinished: Option<&'a str>,
}

/// The card's state from a job's facts, by the contract's rules:
/// working while it runs; plan while its plan waits; stopped when it ended
/// with an error, or left something to look at and the reviewer said fix,
/// a check failed, a "done means" is unmet or it was cut short; empty when
/// it changed nothing; ready only when none of that holds. None once it
/// is pushed: nothing waits. A job with no end on record is not done.
pub fn state_of(s: &Seen) -> Option<&'static str> {
    if s.running {
        return Some("working");
    }
    if s.plan_waiting {
        return Some("plan");
    }
    match s.ended {
        Some("pushed" | "discarded") => return None,
        Some("failed") => return Some("stopped"),
        _ => {}
    }
    if s.files == 0 && s.pictures == 0 {
        return Some("empty");
    }
    let open = s.verdict == Some("fix") || s.checks_failed > 0 || s.unmet > 0 || s.unfinished.is_some() || s.ended.is_none();
    Some(if open { "stopped" } else { "ready" })
}

fn verdict_of(f: &JobFacts) -> Option<&str> {
    f.check.as_ref().and_then(|c| c.get("verdict")).and_then(|v| v.as_str())
}

/// The checks that ran, each passed or failed.
pub fn checks_of(f: &JobFacts) -> Vec<CheckRow> {
    f.checks
        .iter()
        .filter_map(|c| Some(CheckRow { name: some(c.get("name")?.as_str()?, 120)?, passed: c.get("passed")?.as_bool()? }))
        .take(ROWS_MAX)
        .collect()
}

/// Each "done means" as the reviewer judged it (`{text, met, how}`).
pub fn done_of(f: &JobFacts) -> Vec<Value> {
    f.check
        .as_ref()
        .and_then(|c| c.get("done"))
        .and_then(|d| d.as_array())
        .cloned()
        .filter(|d| !d.is_empty())
        .unwrap_or_else(|| f.present.as_ref().map(|p| p.done.clone()).unwrap_or_default())
}

fn done_rows(f: &JobFacts) -> Vec<DoneRow> {
    done_of(f).iter().filter_map(|d| Some(DoneRow { text: some(d.get("text")?.as_str()?, LINE_MAX)?, met: d.get("met").and_then(|m| m.as_bool()).unwrap_or(false) })).take(ROWS_MAX).collect()
}

fn seen(f: &JobFacts) -> Seen<'_> {
    Seen {
        running: f.running,
        plan_waiting: false,
        ended: f.ended.as_deref(),
        files: f.files.unwrap_or(0),
        pictures: f.pictures.len(),
        verdict: verdict_of(f),
        checks_failed: checks_of(f).iter().filter(|c| !c.passed).count(),
        unmet: done_rows(f).iter().filter(|d| !d.met).count(),
        unfinished: f.unfinished.as_deref(),
    }
}

/// A coding job's state, from its facts.
pub fn job_state(f: &JobFacts) -> Option<&'static str> {
    state_of(&seen(f))
}

// ---- what is open, in words ----------------------------------------------------------------------

/// Why it was cut short, as a sentence.
fn unfinished_words(why: &str) -> String {
    match why {
        "timed_out" => "It ran out of time before finishing.".into(),
        "slept" => crate::os_words::by_os!("Your Mac went to sleep before it finished.", "Your PC went to sleep before it finished.").into(),
        "stopped" => "It was stopped before it finished.".into(),
        "gave_up" => format!("It tried {} times and could not fix everything.", crate::job_trust::FIX_ROUNDS),
        "closed" => "Smart Jelly closed before it finished.".into(),
        _ => "It ended with an error before it finished.".into(),
    }
}

fn unfinished_short(why: &str) -> &'static str {
    match why {
        "timed_out" => "ran out of time",
        "slept" => "the computer went to sleep",
        "stopped" => "stopped before it finished",
        "gave_up" => "could not fix everything",
        "closed" => "the app closed under it",
        _ => "ended with an error",
    }
}

/// The reviewer's findings when its verdict is fix: its notes, else its
/// one instruction when nothing else says what is wrong.
fn findings(f: &JobFacts) -> Vec<String> {
    if verdict_of(f) != Some("fix") {
        return Vec::new();
    }
    let c = f.check.as_ref();
    let notes: Vec<String> = c.and_then(|c| c.get("notes")).and_then(|n| n.as_array()).into_iter().flatten().filter_map(|n| some(n.as_str()?, LINE_MAX)).collect();
    if !notes.is_empty() {
        return notes;
    }
    let unmet = done_rows(f).iter().any(|d| !d.met);
    c.and_then(|c| c.get("fix")).and_then(|x| x.as_str()).filter(|_| !unmet).and_then(|x| some(x, LINE_MAX)).into_iter().collect()
}

/// Why a job counts as cut short: what was kept, and "error" for one that
/// failed with no cause kept.
fn cause(f: &JobFacts) -> Option<&str> {
    f.unfinished.as_deref().or((f.ended.as_deref() == Some("failed")).then_some("error"))
}

/// What is still open on a job that stopped: failed checks by name, the
/// reviewer's findings, "done means" not met, and why it was cut short.
pub fn open_of(f: &JobFacts) -> Vec<String> {
    if job_state(f) != Some("stopped") {
        return Vec::new();
    }
    let mut out: Vec<String> = checks_of(f).into_iter().filter(|c| !c.passed).map(|c| format!("Check failed: {}", c.name)).collect();
    out.extend(findings(f));
    out.extend(done_rows(f).into_iter().filter(|d| !d.met).map(|d| format!("Not done yet: {}", d.text)));
    if let Some(why) = cause(f) {
        out.push(unfinished_words(why));
    }
    if out.is_empty() {
        out.push("It stopped before saying it was finished.".into());
    }
    out.truncate(ROWS_MAX);
    out
}

fn files_words(n: u32) -> String {
    count(n as usize, "file changed", "files changed")
}

fn visual(f: &JobFacts) -> bool {
    !f.pictures.is_empty() && f.present.as_ref().is_none_or(|p| p.visual)
}

/// The folded card's one line, from facts. Checks are said to have passed
/// only when at least one ran and all of them passed.
pub fn facts_of(f: &JobFacts) -> Option<String> {
    let files = f.files.unwrap_or(0);
    let checks = checks_of(f);
    match job_state(f)? {
        "empty" => Some("Changed nothing".into()),
        "ready" if visual(f) => Some(count(f.pictures.len(), "picture made", "pictures made")),
        "ready" => {
            let passed = !checks.is_empty() && checks.iter().all(|c| c.passed);
            Some(if passed { format!("{} · All checks passed", files_words(files)) } else { files_words(files) })
        }
        "stopped" => {
            let mut parts = Vec::new();
            let found = findings(f).len();
            if found > 0 {
                parts.push(count(found, "finding", "findings"));
            }
            let failed = checks.iter().filter(|c| !c.passed).count();
            if failed > 0 {
                parts.push(count(failed, "check failed", "checks failed"));
            }
            let unmet = done_rows(f).iter().filter(|d| !d.met).count();
            if unmet > 0 {
                parts.push(format!("{unmet} not done yet"));
            }
            if let Some(why) = cause(f) {
                parts.push(unfinished_short(why).into());
            }
            let mut said = parts.join(", ");
            if let Some(first) = said.chars().next() {
                said = format!("{}{}", first.to_uppercase(), &said[first.len_utf8()..]);
            }
            let lead = (files > 0).then(|| files_words(files));
            Some([lead, Some(said).filter(|s| !s.is_empty())].into_iter().flatten().collect::<Vec<_>>().join(" · ")).filter(|s| !s.is_empty())
        }
        _ => None,
    }
}

/// One plain line on where a job stands, for the Mac's lists: a job that
/// stopped says why and how much is open, a ready one what it changed.
pub fn why_of(f: &JobFacts) -> Option<String> {
    match job_state(f)? {
        "stopped" => {
            let lead = cause(f).map(unfinished_words).unwrap_or_else(|| "Stopped before it finished.".into());
            let mut parts = Vec::new();
            let found = findings(f).len();
            if found > 0 {
                parts.push(count(found, "finding", "findings"));
            }
            let failed = checks_of(f).iter().filter(|c| !c.passed).count();
            if failed > 0 {
                parts.push(count(failed, "failed check", "failed checks"));
            }
            let unmet = done_rows(f).iter().filter(|d| !d.met).count();
            if unmet > 0 {
                parts.push(count(unmet, "thing not done yet", "things not done yet"));
            }
            let total = found + failed + unmet;
            let open = match parts.split_last() {
                None => String::new(),
                Some((last, [])) => format!(" {last} {} open.", if total == 1 { "is" } else { "are" }),
                Some((last, rest)) => format!(" {} and {last} are open.", rest.join(", ")),
            };
            Some(format!("{lead}{open}"))
        }
        "ready" => facts_of(f).map(|l| format!("{}.", l.replace(" · ", ". "))),
        _ => None,
    }
}

// ---- the cards -----------------------------------------------------------------------------------

/// The last few steps on a job's card in its agent's chat, oldest first,
/// with how many there were and when the last one was (ms).
fn card_steps(card: Option<&Value>, working: bool) -> (Vec<Step>, Option<i64>, Option<i64>) {
    let Some(card) = card else { return (Vec::new(), None, None) };
    let list: Vec<&Value> = card.get("steps").and_then(|s| s.as_array()).map(|a| a.iter().collect()).unwrap_or_default();
    let at = list.last().and_then(|s| s.get("at")).and_then(|a| a.as_i64().or_else(|| chrono::DateTime::parse_from_rfc3339(a.as_str()?).ok().map(|d| d.timestamp_millis())));
    let mut steps: Vec<Step> = list.iter().filter_map(|s| some(s.get("text")?.as_str()?, 160)).map(|text| Step { text, now: false }).collect();
    if steps.len() > STEPS_MAX {
        steps.drain(..steps.len() - STEPS_MAX);
    }
    if working {
        if let Some(last) = steps.last_mut() {
            last.now = true;
        }
    }
    (steps, card.get("step_count").and_then(|n| n.as_i64()), at)
}

/// What the job was asked, as a title, when nothing better names it.
fn asked_title(asked: &str) -> String {
    let first = asked.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("A coding job");
    cut(first, 100)
}

/// A coding job's card. `card`: the job's card in its agent's chat as this
/// computer last read it (its steps and notes); `task`: the open task it
/// is for, with its title. None when nothing of it runs or waits.
pub fn code(f: &JobFacts, card: Option<&Value>, task: Option<(&str, &str)>) -> Option<Work> {
    let state = job_state(f)?;
    let working = state == "working";
    let pictures = visual(f);
    let (mut steps, step_count, stepped) = card_steps(card, working && !f.waiting_start);
    if f.waiting_start {
        // Sent back by the person, and its tool is not up yet.
        steps = vec![Step { text: "Asked to carry on. Starting.".into(), now: true }];
    }
    let written = f.present.as_ref();
    let title = written.map(|p| p.title.trim()).filter(|t| !t.is_empty()).map(|t| cut(t, 120)).or_else(|| task.map(|(_, t)| cut(t, 120))).unwrap_or_else(|| asked_title(&f.asked));
    let notes = f.notes.as_deref().or_else(|| card.and_then(|c| c.get("summary")).and_then(|s| s.as_str())).and_then(|n| some(n, NOTES_MAX));
    let (main, more, quiet) = match state {
        "working" => (None, vec![STOP], vec![]),
        "ready" if pictures => (Some(Btn { label: "Save them", act: "save" }), vec![CHANGE], vec![DISCARD]),
        "ready" => (Some(Btn { label: "Push it", act: "push" }), vec![CHANGE], vec![DISCARD]),
        "stopped" => (Some(TELL), vec![Btn { label: "Let it carry on", act: "carry_on" }], vec![DISCARD]),
        _ => (Some(TELL), vec![], vec![DISCARD]),
    };
    Some(Work {
        key: f.job_id.clone(),
        kind: "code",
        state,
        title,
        // What it did is said only of work that ended.
        did: if working { None } else { written.and_then(|p| some(&p.summary, 400)) },
        facts: if working { steps.iter().find(|s| s.now).map(|s| s.text.clone()) } else { facts_of(f) },
        files: if working { None } else { f.files },
        checks: if working { vec![] } else { checks_of(f) },
        done: if working { vec![] } else { done_rows(f) },
        open: open_of(f),
        steps,
        step_count: if f.waiting_start { None } else { step_count },
        started_at: f.started_at,
        seen_at: Some(stepped.map_or(f.seen_at, |s| s.max(f.seen_at))),
        notes: if working { None } else { notes },
        pictures: if pictures && !working { f.pictures.iter().take(ROWS_MAX).map(|n| Picture { name: n.clone(), item: None }).collect() } else { vec![] },
        fine: if working { WORKING_FINE } else if pictures && state == "ready" { PICTURES_FINE } else { CODE_FINE }.into(),
        main,
        more,
        quiet,
        job_id: Some(f.job_id.clone()),
        task_id: task.map(|(id, _)| id.to_string()),
        agent_id: Some(f.agent_id.clone()),
    })
}

/// A plan waiting for the person before its job starts, or, right after
/// they said start, the job on its way (`starting`).
pub fn plan(p: &crate::job_trust::Planned, task: Option<(&str, &str)>, at: i64, starting: bool) -> Work {
    let means = p.plan.done_means.len();
    Work {
        key: p.job_id.clone(),
        kind: "code",
        state: if starting { "working" } else { "plan" },
        title: task.map(|(_, t)| cut(t, 120)).unwrap_or_else(|| asked_title(&p.task)),
        did: some(&p.plan.change, 400),
        facts: Some(if starting { "Starting".to_string() } else { format!("A plan to read before it starts · Done means {}", count(means, "thing", "things")) }),
        files: None,
        checks: vec![],
        done: vec![],
        open: vec![],
        steps: if starting { vec![Step { text: "Starting.".into(), now: true }] } else { vec![] },
        step_count: None,
        started_at: starting.then_some(at),
        seen_at: Some(at),
        notes: some(&crate::job_trust::plan_words(&p.plan), NOTES_MAX),
        pictures: vec![],
        fine: if starting { WORKING_FINE } else { CODE_FINE }.into(),
        main: (!starting).then_some(Btn { label: "Start", act: "approve_plan" }),
        more: if starting { vec![STOP] } else { vec![Btn { label: "Change the plan", act: "change" }] },
        quiet: if starting { vec![] } else { vec![DISCARD] },
        job_id: Some(p.job_id.clone()),
        task_id: task.map(|(id, _)| id.to_string()),
        agent_id: Some(p.agent_id.clone()),
    }
}

/// A plan on record: waiting for the person, or just agreed and on its
/// way (`starting`: when they said start).
#[derive(Clone, Debug)]
pub struct PlanSeen {
    pub plan: crate::job_trust::Planned,
    pub at: i64,
    pub starting: Option<i64>,
}

/// The most cards one answer carries.
const CARDS_MAX: usize = 12;
/// A job that left nothing to look at (it changed nothing, or failed with
/// nothing changed) is shown this long, and only while it is its agent's
/// newest job: the person learns how it ended, and old ones do not pile up.
const NOTHING_SHOWN_MS: i64 = 3 * 24 * 3_600_000;

/// Whether a job has a card: at work, or ended with something waiting.
fn shown(f: &JobFacts, newest: bool, now: i64) -> bool {
    if f.running {
        return true;
    }
    let left_something = f.copy_kept && (f.files.unwrap_or(0) > 0 || !f.pictures.is_empty());
    match job_state(f) {
        Some("ready") => left_something,
        Some("stopped") if left_something => true,
        Some("stopped" | "empty") => newest && now - f.ended_at.unwrap_or(f.seen_at) < NOTHING_SHOWN_MS,
        _ => false,
    }
}

/// Every coding job that runs or waits and every plan waiting, as cards,
/// the newest first: all of an agent's jobs, not only its newest. `cards`:
/// each job's card in its agent's chat as last read; `titles`: the open
/// task each loop id names. Pure, for the tests.
pub fn code_works(facts: &[JobFacts], plans: &[PlanSeen], cards: &std::collections::HashMap<String, Value>, titles: &std::collections::HashMap<String, String>, now: i64) -> Vec<Work> {
    fn task<'a>(titles: &'a std::collections::HashMap<String, String>, id: Option<&'a String>) -> Option<(&'a str, &'a str)> {
        let id = id?;
        Some((id.as_str(), titles.get(id)?.as_str()))
    }
    let newest_of = |agent: &str| facts.iter().filter(|f| f.agent_id == agent).map(|f| f.seen_at).max();
    let mut out: Vec<(i64, Work)> = facts
        .iter()
        .filter(|f| shown(f, newest_of(&f.agent_id) == Some(f.seen_at), now))
        .filter_map(|f| Some((f.seen_at, code(f, cards.get(&f.job_id), task(titles, f.loop_id.as_ref()))?)))
        .collect();
    for p in plans {
        // Once its job is on record here, the job's own card stands for it.
        if facts.iter().any(|f| f.job_id == p.plan.job_id) {
            continue;
        }
        out.push((p.starting.unwrap_or(p.at), plan(&p.plan, task(titles, p.plan.loop_id.as_ref()), p.starting.unwrap_or(p.at), p.starting.is_some())));
    }
    out.sort_by(|a, b| b.0.cmp(&a.0));
    out.into_iter().map(|(_, w)| w).take(CARDS_MAX).collect()
}

/// What a card of another kind is built from: only what is on record.
#[derive(Clone, Debug, Default)]
pub struct Other<'a> {
    pub task_id: &'a str,
    pub title: &'a str,
    pub agent_id: Option<&'a str>,
    /// One line on what was done, when a record says it.
    pub did: Option<&'a str>,
    /// The result itself, for Details.
    pub result: Option<&'a str>,
    /// Its steps, oldest first: (text, being done now).
    pub steps: Vec<(String, bool)>,
    pub step_count: Option<i64>,
    pub started_at: Option<i64>,
    pub seen_at: Option<i64>,
    /// Stop can reach it: its agent or its app is running here now.
    pub can_stop: bool,
}

fn other(kind: &'static str, state: &'static str, o: &Other, facts: Option<String>, main: Option<Btn>, more: Vec<Btn>, quiet: Vec<Btn>) -> Work {
    let mut steps: Vec<Step> = o.steps.iter().filter_map(|(t, now)| Some(Step { text: some(t, 160)?, now: *now && state == "working" })).collect();
    if steps.len() > STEPS_MAX {
        steps.drain(..steps.len() - STEPS_MAX);
    }
    Work {
        key: o.task_id.to_string(),
        kind,
        state,
        title: cut(o.title, 120),
        did: if state == "working" { None } else { o.did.and_then(|d| some(d, 400)) },
        facts,
        files: None,
        checks: vec![],
        done: vec![],
        open: vec![],
        steps,
        step_count: o.step_count,
        started_at: o.started_at,
        seen_at: o.seen_at,
        notes: if state == "working" { None } else { o.result.and_then(|r| some(r, NOTES_MAX)) },
        pictures: vec![],
        fine: if state == "working" { WORKING_FINE } else { PLAIN_FINE }.into(),
        main,
        more,
        quiet,
        job_id: None,
        task_id: Some(o.task_id.to_string()),
        agent_id: o.agent_id.map(str::to_string),
    }
}

fn now_step(o: &Other) -> Option<String> {
    o.steps.iter().find(|(_, now)| *now).map(|(t, _)| cut(t, 160))
}

/// What an outside app handed in, or is working on. Its result is the
/// work, so Mark done is true there; no reply reaches its maker from here.
pub fn app(o: &Other, name: &str, working: bool) -> Work {
    if working {
        return other("app", "working", o, Some(format!("{name} is working on this")), None, if o.can_stop { vec![STOP] } else { vec![] }, vec![]);
    }
    other("app", "ready", o, Some(format!("Handed in by {name}")), Some(DONE), vec![], vec![DISCARD])
}

/// What Jelly itself drafted: the result is the work, and a change goes to
/// the task's chat with Jelly.
pub fn jelly(o: &Other) -> Work {
    other("jelly", "ready", o, Some("Drafted by Jelly".into()), Some(DONE), vec![CHANGE], vec![DISCARD])
}

/// An agent's work in the browser or in the person's apps: running, or
/// with a result waiting. A change goes to that agent.
pub fn browser(o: &Other, working: bool) -> Work {
    if working {
        return other("browser", "working", o, now_step(o), None, if o.can_stop { vec![STOP] } else { vec![] }, vec![]);
    }
    other("browser", "ready", o, o.did.and_then(|d| some(d, 160)), Some(DONE), vec![CHANGE], vec![DISCARD])
}

// ---- what a tap sends ----------------------------------------------------------------------------

/// The words put before a message about one job, so its agent knows which
/// job is meant: the task it is for, else what the job was asked.
pub fn about_job(f: &JobFacts, task: Option<&crate::storage::Task>) -> String {
    match task {
        Some(t) => format!("About my task “{}”{}: ", t.description, t.contact.as_ref().map(|c| format!(" (with {c})")).unwrap_or_default()),
        None => format!("About the coding job “{}”: ", asked_title(&f.asked)),
    }
}

/// "Let it carry on": the message the Mac's own "ask it to fix" button
/// sends, from the reviewer's fix when there is one, else from what is
/// open. None when nothing is open to go back for.
pub fn carry_on_message(f: &JobFacts) -> Option<String> {
    let fix = f.check.as_ref().filter(|_| verdict_of(f) == Some("fix")).and_then(|c| c.get("fix")).and_then(|x| x.as_str()).map(str::trim).filter(|x| !x.is_empty());
    if let Some(fix) = fix {
        return Some(format!("Please fix this in the same change before I review it: {fix}"));
    }
    let open = open_of(f);
    (!open.is_empty()).then(|| format!("Please carry on and finish this in the same change before I review it. Still open:\n- {}", open.join("\n- ")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    pub(crate) fn job(ended: Option<&str>, files: u32) -> JobFacts {
        JobFacts { job_id: "j1".into(), agent_id: "a1".into(), asked: "Fix the sign-in loop\n\nThis is for my open loop".into(), ended: ended.map(str::to_string), files: Some(files), copy_kept: true, seen_at: 1_000, ..Default::default() }
    }

    fn checks(list: &[(&str, bool)]) -> Vec<Value> {
        list.iter().map(|(n, p)| json!({ "name": n, "passed": p })).collect()
    }

    #[test]
    fn the_state_follows_the_contract_rule_by_rule() {
        let base = Seen { ended: Some("review"), files: 2, ..Default::default() };
        // Ended with something to approve and nothing against it.
        assert_eq!(state_of(&base), Some("ready"));
        assert_eq!(state_of(&Seen { files: 0, pictures: 2, ..base.clone() }), Some("ready"));
        assert_eq!(state_of(&Seen { verdict: Some("ready"), ..base.clone() }), Some("ready"));
        // Running, or its plan waiting, whatever an earlier run left.
        assert_eq!(state_of(&Seen { running: true, ..base.clone() }), Some("working"));
        assert_eq!(state_of(&Seen { running: true, ended: None, files: 0, ..Default::default() }), Some("working"));
        assert_eq!(state_of(&Seen { plan_waiting: true, ..Default::default() }), Some("plan"));
        // Each reason it is not finished.
        assert_eq!(state_of(&Seen { verdict: Some("fix"), ..base.clone() }), Some("stopped"));
        assert_eq!(state_of(&Seen { checks_failed: 1, ..base.clone() }), Some("stopped"));
        assert_eq!(state_of(&Seen { unmet: 1, ..base.clone() }), Some("stopped"));
        for why in ["timed_out", "slept", "stopped", "gave_up", "closed"] {
            assert_eq!(state_of(&Seen { unfinished: Some(why), ..base.clone() }), Some("stopped"), "{why}");
        }
        // An error is stopped, with or without anything changed.
        assert_eq!(state_of(&Seen { ended: Some("failed"), files: 0, ..Default::default() }), Some("stopped"));
        assert_eq!(state_of(&Seen { ended: Some("failed"), files: 3, ..Default::default() }), Some("stopped"));
        // Changed nothing.
        assert_eq!(state_of(&Seen { ended: Some("empty"), ..Default::default() }), Some("empty"));
        assert_eq!(state_of(&Seen { ended: Some("review"), ..Default::default() }), Some("empty"));
        // No end on record is not done: never ready.
        assert_eq!(state_of(&Seen { ended: None, files: 2, ..Default::default() }), Some("stopped"));
        assert_eq!(state_of(&Seen { ended: None, ..Default::default() }), Some("empty"));
        // Pushed: nothing waits.
        assert_eq!(state_of(&Seen { ended: Some("pushed"), files: 2, ..Default::default() }), None);
    }

    #[test]
    fn a_missing_check_is_not_checked_and_never_passed() {
        // Nothing ran: ready, and the line says nothing of checks.
        let none = job(Some("review"), 2);
        assert_eq!(job_state(&none), Some("ready"));
        assert_eq!(facts_of(&none).as_deref(), Some("2 files changed"));
        // All that ran passed.
        let passed = JobFacts { checks: checks(&[("npx tsc --noEmit", true), ("cargo test --lib", true)]), ..job(Some("review"), 2) };
        assert_eq!(facts_of(&passed).as_deref(), Some("2 files changed · All checks passed"));
        // One failed: stopped, and never "passed".
        let failed = JobFacts { checks: checks(&[("npx tsc --noEmit", true), ("cargo test --lib", false)]), ..job(Some("review"), 1) };
        assert_eq!(job_state(&failed), Some("stopped"));
        let line = facts_of(&failed).unwrap();
        assert_eq!(line, "1 file changed · 1 check failed");
        assert!(!line.contains("passed"));
        // A check row that does not say how it ended is not a check.
        let odd = JobFacts { checks: vec![json!({ "name": "cargo test" })], ..job(Some("review"), 2) };
        assert!(checks_of(&odd).is_empty());
        assert_eq!(facts_of(&odd).as_deref(), Some("2 files changed"));
    }

    #[test]
    fn a_ready_job_offers_push_and_says_what_it_did() {
        let f = JobFacts {
            checks: checks(&[("npx tsc --noEmit", true)]),
            check: Some(json!({ "verdict": "ready", "notes": ["Small and contained."], "fix": null, "done": [{ "text": "Signing in lands on Today", "met": true, "how": "The redirect is fixed." }] })),
            present: Some(crate::coding::Present { title: "Sign-in no longer loops".into(), summary: "Signing in now goes straight to Today.".into(), asked: true, ..Default::default() }),
            notes: Some("Found the cause in the session store.".into()),
            started_at: Some(500),
            ..job(Some("review"), 2)
        };
        let card = json!({ "kind": "coding", "job_id": "j1", "steps": [{ "at": 900, "text": "Read session.ts" }, { "at": 2_000, "text": "Edited session.ts" }], "step_count": 14 });
        let w = code(&f, Some(&card), Some(("t1", "Fix the sign-in loop"))).unwrap();
        assert_eq!((w.key.as_str(), w.kind, w.state), ("j1", "code", "ready"));
        assert_eq!(w.title, "Sign-in no longer loops");
        assert_eq!(w.did.as_deref(), Some("Signing in now goes straight to Today."));
        assert_eq!(w.facts.as_deref(), Some("2 files changed · All checks passed"));
        assert_eq!(w.files, Some(2));
        assert_eq!(w.checks, vec![CheckRow { name: "npx tsc --noEmit".into(), passed: true }]);
        assert_eq!(w.done, vec![DoneRow { text: "Signing in lands on Today".into(), met: true }]);
        assert!(w.open.is_empty());
        assert_eq!(w.main, Some(Btn { label: "Push it", act: "push" }));
        assert_eq!(w.more, vec![Btn { label: "Change something", act: "change" }]);
        assert_eq!(w.quiet, vec![Btn { label: "Discard", act: "discard" }]);
        assert_eq!(w.fine, "Nothing was pushed. Nothing is sent without your OK.");
        assert_eq!(w.notes.as_deref(), Some("Found the cause in the session store."));
        assert_eq!((w.step_count, w.started_at, w.seen_at), (Some(14), Some(500), Some(2_000)));
        assert!(w.steps.iter().all(|s| !s.now));
        assert_eq!((w.job_id.as_deref(), w.task_id.as_deref(), w.agent_id.as_deref()), (Some("j1"), Some("t1"), Some("a1")));
        // The contract's field names, as the page reads them.
        let v = serde_json::to_value(&w).unwrap();
        for k in ["key", "kind", "state", "title", "did", "facts", "files", "checks", "done", "open", "steps", "step_count", "started_at", "seen_at", "notes", "pictures", "fine", "main", "more", "quiet", "job_id", "task_id", "agent_id"] {
            assert!(v.get(k).is_some(), "{k}");
        }
        assert_eq!(v["main"], json!({ "label": "Push it", "act": "push" }));
    }

    #[test]
    fn pictures_ready_are_saved_not_pushed_as_code() {
        let f = JobFacts { pictures: vec!["a.png".into(), "b.png".into()], ..job(Some("review"), 2) };
        let w = code(&f, None, None).unwrap();
        assert_eq!(w.main, Some(Btn { label: "Save them", act: "save" }));
        assert_eq!(w.facts.as_deref(), Some("2 pictures made"));
        assert_eq!(w.pictures.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(), vec!["a.png", "b.png"]);
        assert_eq!(w.title, "Fix the sign-in loop", "named by what was asked when nothing better is known");
    }

    #[test]
    fn a_job_that_stopped_says_each_cause_and_never_offers_done_or_push() {
        // The reviewer said fix.
        let fix = JobFacts { check: Some(json!({ "verdict": "fix", "notes": ["The retry never stops.", "A test was deleted."], "fix": "Cap the retries and restore the test." })), unfinished: Some("gave_up".into()), ..job(Some("review"), 6) };
        let w = code(&fix, None, None).unwrap();
        assert_eq!(w.state, "stopped");
        assert_eq!(w.open, vec!["The retry never stops.".to_string(), "A test was deleted.".into(), "It tried 3 times and could not fix everything.".into()]);
        assert_eq!(w.facts.as_deref(), Some("6 files changed · 2 findings, could not fix everything"));
        assert_eq!(w.main, Some(Btn { label: "Tell it what to do", act: "tell" }));
        assert_eq!(w.more, vec![Btn { label: "Let it carry on", act: "carry_on" }]);
        assert_eq!(w.quiet, vec![DISCARD]);
        let acts: Vec<&str> = w.main.iter().chain(&w.more).chain(&w.quiet).map(|b| b.act).collect();
        assert!(!acts.contains(&"done") && !acts.contains(&"push"));
        // Failed checks, by name, with the findings counted beside them.
        let failed = JobFacts { checks: checks(&[("npx tsc --noEmit", false), ("cargo test --lib", false), ("npm run build", false), ("eslint", true)]), check: fix.check.clone(), ..job(Some("review"), 6) };
        assert_eq!(facts_of(&failed).as_deref(), Some("6 files changed · 2 findings, 3 checks failed"));
        assert_eq!(open_of(&failed)[..3], ["Check failed: npx tsc --noEmit".to_string(), "Check failed: cargo test --lib".into(), "Check failed: npm run build".into()]);
        assert_eq!(why_of(&failed).as_deref(), Some("Stopped before it finished. 2 findings and 3 failed checks are open."));
        // A "done means" not met.
        let unmet = JobFacts { check: Some(json!({ "verdict": "fix", "notes": [], "fix": "Make these hold: The list keeps its place", "done": [{ "text": "The list keeps its place", "met": false, "how": "It still jumps." }, { "text": "No new control", "met": true, "how": "" }] })), ..job(Some("review"), 1) };
        assert_eq!(open_of(&unmet), vec!["Not done yet: The list keeps its place".to_string()]);
        assert_eq!(why_of(&unmet).as_deref(), Some("Stopped before it finished. 1 thing not done yet is open."));
        // Cut short: out of time, asleep, stopped by them, the app closed.
        for (why, said) in [("timed_out", "It ran out of time before finishing."), ("stopped", "It was stopped before it finished."), ("closed", "Smart Jelly closed before it finished.")] {
            let f = JobFacts { unfinished: Some(why.into()), ..job(Some("review"), 2) };
            assert_eq!(job_state(&f), Some("stopped"), "{why}");
            assert_eq!(open_of(&f), vec![said.to_string()]);
            assert_eq!(why_of(&f).as_deref(), Some(said));
        }
        let slept = JobFacts { unfinished: Some("slept".into()), ..job(Some("review"), 2) };
        assert!(open_of(&slept)[0].contains("went to sleep before it finished"));
        assert_eq!(facts_of(&JobFacts { unfinished: Some("timed_out".into()), ..job(Some("review"), 2) }).as_deref(), Some("2 files changed · Ran out of time"));
        // An error with nothing changed is still stopped, and says so.
        let error = job(Some("failed"), 0);
        let w = code(&error, None, None).unwrap();
        assert_eq!((w.state, w.facts.as_deref()), ("stopped", Some("Ended with an error")));
        assert_eq!(w.open, vec!["It ended with an error before it finished.".to_string()]);
    }

    #[test]
    fn a_running_job_shows_its_last_steps_and_only_stop() {
        let f = JobFacts { running: true, started_at: Some(700), ended: Some("review".into()), check: Some(json!({ "verdict": "fix", "notes": ["x"], "fix": "y" })), ..job(None, 3) };
        let steps: Vec<Value> = (1..=7).map(|i| json!({ "at": 1_000 + i, "text": format!("Step {i}") })).collect();
        let card = json!({ "steps": steps, "step_count": 23 });
        let w = code(&f, Some(&card), None).unwrap();
        assert_eq!(w.state, "working");
        assert_eq!(w.steps.iter().map(|s| s.text.as_str()).collect::<Vec<_>>(), vec!["Step 3", "Step 4", "Step 5", "Step 6", "Step 7"]);
        assert_eq!(w.steps.iter().filter(|s| s.now).map(|s| s.text.as_str()).collect::<Vec<_>>(), vec!["Step 7"]);
        assert_eq!((w.step_count, w.started_at, w.seen_at), (Some(23), Some(700), Some(1_007)));
        assert_eq!((w.main.clone(), w.more.clone(), w.quiet.clone()), (None, vec![STOP], vec![]));
        // Nothing of an earlier run is claimed while it runs again.
        assert!(w.did.is_none() && w.open.is_empty() && w.checks.is_empty() && w.files.is_none());
        // Sent back a moment ago: working, with that as its one step.
        let sent = JobFacts { waiting_start: true, ..f.clone() };
        let w = code(&sent, Some(&card), None).unwrap();
        assert_eq!(w.steps, vec![Step { text: "Asked to carry on. Starting.".into(), now: true }]);
    }

    #[test]
    fn an_empty_job_says_it_changed_nothing() {
        let w = code(&job(Some("empty"), 0), None, None).unwrap();
        assert_eq!((w.state, w.facts.as_deref()), ("empty", Some("Changed nothing")));
        assert_eq!((w.main.clone(), w.more.len(), w.quiet.clone()), (Some(TELL), 0, vec![DISCARD]));
        // Pushed: no card at all.
        assert!(code(&job(Some("pushed"), 2), None, None).is_none());
    }

    #[test]
    fn a_waiting_plan_is_read_before_it_starts() {
        let p = crate::job_trust::Planned {
            agent_id: "a1".into(),
            job_id: "j9".into(),
            tool: "claude".into(),
            folder: "app".into(),
            task: "Add an export button".into(),
            plan: crate::job_trust::Plan { asked: "An export button".into(), change: "Adds Export to the Notes toolbar.".into(), untouched: "The editor".into(), done_means: vec!["Export saves a file".into(), "Nothing else moves".into()], ..Default::default() },
            state: "asked".into(),
            context: String::new(),
            loop_id: None,
        };
        let w = plan(&p, None, 5_000, false);
        assert_eq!((w.key.as_str(), w.kind, w.state), ("j9", "code", "plan"));
        assert_eq!(w.title, "Add an export button");
        assert_eq!(w.did.as_deref(), Some("Adds Export to the Notes toolbar."));
        assert_eq!(w.facts.as_deref(), Some("A plan to read before it starts · Done means 2 things"));
        assert!(w.notes.as_deref().is_some_and(|n| n.contains("Done means:") && n.contains("Export saves a file")));
        assert_eq!(w.main, Some(Btn { label: "Start", act: "approve_plan" }));
        assert_eq!(w.more, vec![Btn { label: "Change the plan", act: "change" }]);
        assert_eq!(w.quiet, vec![DISCARD]);
        assert_eq!(w.started_at, None);
        // They said start: on its way, with Stop.
        let w = plan(&p, None, 6_000, true);
        assert_eq!((w.state, w.main.clone(), w.more.clone()), ("working", None, vec![STOP]));
    }

    #[test]
    fn an_apps_hand_in_and_jellys_draft_offer_mark_done() {
        let o = Other { task_id: "t7", title: "Write the launch post", did: Some("Drafted the post"), result: Some("# Post\n\nHello."), ..Default::default() };
        let w = app(&o, "Notes Helper", false);
        assert_eq!((w.key.as_str(), w.kind, w.state), ("t7", "app", "ready"));
        assert_eq!((w.did.as_deref(), w.notes.as_deref(), w.facts.as_deref()), (Some("Drafted the post"), Some("# Post\n\nHello."), Some("Handed in by Notes Helper")));
        // No reply reaches an outside app, so none is offered.
        assert_eq!((w.main.clone(), w.more.len(), w.quiet.clone()), (Some(DONE), 0, vec![DISCARD]));
        assert_eq!((w.job_id.clone(), w.task_id.as_deref()), (None, Some("t7")));
        // At work: Stop only where it can reach.
        assert!(app(&o, "Notes Helper", true).more.is_empty());
        assert_eq!(app(&Other { can_stop: true, ..o.clone() }, "Claude", true).more, vec![STOP]);
        let w = jelly(&o);
        assert_eq!((w.kind, w.state, w.main.clone(), w.more.clone()), ("jelly", "ready", Some(DONE), vec![CHANGE]));
        // An agent's browser work, running: its steps, the one in progress marked.
        let b = Other { steps: vec![("Opened the form".into(), false), ("Filling in the listing".into(), true)], agent_id: Some("a2"), can_stop: true, ..o.clone() };
        let w = browser(&b, true);
        assert_eq!((w.kind, w.state, w.facts.as_deref()), ("browser", "working", Some("Filling in the listing")));
        assert_eq!(w.steps, vec![Step { text: "Opened the form".into(), now: false }, Step { text: "Filling in the listing".into(), now: true }]);
        assert_eq!(w.more, vec![STOP]);
        assert_eq!(browser(&b, false).main, Some(DONE));
    }

    #[test]
    fn every_job_of_an_agent_has_its_card_not_only_the_newest() {
        let at = |f: JobFacts, id: &str, seen: i64| JobFacts { job_id: id.into(), seen_at: seen, ended_at: Some(seen), ..f };
        let now = 10_000_000;
        let facts = vec![
            at(job(Some("review"), 2), "old-ready", now - 9 * 24 * 3_600_000),
            at(JobFacts { unfinished: Some("timed_out".into()), ..job(Some("review"), 4) }, "stopped", now - 5_000),
            at(JobFacts { running: true, ..job(None, 0) }, "running", now - 1_000),
            // Changed nothing a while ago, and not the newest: no card.
            at(job(Some("empty"), 0), "old-empty", now - 60_000),
            // Pushed, or ready with its copy gone: nothing waits.
            at(job(Some("pushed"), 2), "pushed", now - 2_000),
            at(JobFacts { copy_kept: false, ..job(Some("review"), 2) }, "gone", now - 3_000),
            // Another agent's job.
            JobFacts { agent_id: "a2".into(), ..at(job(Some("empty"), 0), "other-empty", now - 4_000) },
        ];
        let titles: std::collections::HashMap<String, String> = Default::default();
        let works = code_works(&facts, &[], &Default::default(), &titles, now);
        let mine: Vec<(&str, &str)> = works.iter().filter(|w| w.agent_id.as_deref() == Some("a1")).map(|w| (w.key.as_str(), w.state)).collect();
        assert_eq!(mine, vec![("running", "working"), ("stopped", "stopped"), ("old-ready", "ready")]);
        // The other agent's newest job changed nothing: said once, on its card.
        assert_eq!(works.iter().filter(|w| w.agent_id.as_deref() == Some("a2")).map(|w| (w.key.as_str(), w.state)).collect::<Vec<_>>(), vec![("other-empty", "empty")]);
        // A plan waits beside them, until its job is on record.
        let p = PlanSeen { plan: crate::job_trust::Planned { agent_id: "a1".into(), job_id: "planned".into(), tool: "claude".into(), folder: "app".into(), task: "Add export".into(), plan: crate::job_trust::Plan { change: "Adds Export.".into(), done_means: vec!["It saves".into()], ..Default::default() }, state: "asked".into(), context: String::new(), loop_id: Some("t1".into()) }, at: now - 10, starting: None };
        let titles: std::collections::HashMap<String, String> = [("t1".to_string(), "Add an export button".to_string())].into();
        let works = code_works(&facts, &[p.clone()], &Default::default(), &titles, now);
        assert_eq!((works[0].key.as_str(), works[0].state, works[0].title.as_str(), works[0].task_id.as_deref()), ("planned", "plan", "Add an export button", Some("t1")));
        let started = PlanSeen { plan: crate::job_trust::Planned { job_id: "running".into(), ..p.plan.clone() }, ..p };
        assert_eq!(code_works(&facts, &[started], &Default::default(), &titles, now).iter().filter(|w| w.key == "running").count(), 1);
    }

    #[test]
    fn notes_and_lists_stay_small() {
        let long = "x".repeat(4_000);
        let f = JobFacts { notes: Some(long.clone()), checks: (0..20).map(|i| json!({ "name": format!("check {i}"), "passed": false })).collect(), ..job(Some("review"), 2) };
        let w = code(&f, None, None).unwrap();
        assert!(w.notes.unwrap().chars().count() <= NOTES_MAX + 1);
        assert!(w.checks.len() <= ROWS_MAX && w.open.len() <= ROWS_MAX);
        let o = Other { task_id: "t", title: "T", result: Some(&long), ..Default::default() };
        assert!(jelly(&o).notes.unwrap().chars().count() <= NOTES_MAX + 1);
    }

    #[test]
    fn carry_on_sends_the_fix_or_what_is_open() {
        let fix = JobFacts { check: Some(json!({ "verdict": "fix", "notes": ["The retry never stops."], "fix": "Cap the retries." })), ..job(Some("review"), 2) };
        assert_eq!(carry_on_message(&fix).as_deref(), Some("Please fix this in the same change before I review it: Cap the retries."));
        let cut = JobFacts { unfinished: Some("timed_out".into()), checks: checks(&[("cargo test --lib", false)]), ..job(Some("review"), 2) };
        assert_eq!(carry_on_message(&cut).as_deref(), Some("Please carry on and finish this in the same change before I review it. Still open:\n- Check failed: cargo test --lib\n- It ran out of time before finishing."));
        // A ready job has nothing to go back for.
        assert_eq!(carry_on_message(&job(Some("review"), 2)), None);
        // The job is named by its task, else by what it was asked.
        assert_eq!(about_job(&fix, None), "About the coding job “Fix the sign-in loop”: ");
    }
}
