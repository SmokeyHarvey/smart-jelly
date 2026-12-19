//! Coding jobs the person can trust without reading code.
//!
//! - **A plan first** (`plan_for`, `gate`): before a job starts, Jelly says
//!   in the person's words what they asked, what it will change and in
//!   which projects, what it won't touch, and what "done" means. Small or
//!   familiar jobs start at once and say so; anything else waits for their
//!   OK or a one line change.
//! - **Fixed before they see it** (`fix_prompt`): Jelly's check judges the
//!   work against "done means" and their rules; a fix goes back to the same
//!   job, up to `FIX_ROUNDS` times.
//! - **Proof, not code** (`checks_in`, `shots`): the checks the job ran and
//!   how they ended, each "done means" met or not, and screenshots of the
//!   screens a person sees differently.
//! - **A record that grows trust** (`record`): per project and kind of job,
//!   how changes ended, read when deciding whether a plan needs their OK.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Manager};

use crate::storage::Storage;

/// Rounds of "Jelly found something, fix it" before the person is shown
/// what is left: fixed before they see it, up to 3.
pub const FIX_ROUNDS: u32 = 3;

// ---- the plan --------------------------------------------------------------------------------------

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct Plan {
    /// What they asked, in their words.
    pub asked: String,
    /// What Jelly will change, in plain words, naming the projects.
    pub change: String,
    /// What it won't touch.
    pub untouched: String,
    /// Concrete checks that say it is done.
    pub done_means: Vec<String>,
    /// The projects the job needs, by their names; the first is where it runs.
    #[serde(default)]
    pub projects: Vec<String>,
    /// Needed projects Jelly can't change from here, said before it starts.
    #[serde(default)]
    pub missing: Vec<String>,
    /// The kind of job ("copy change", "phone screen", "server"), for the record.
    #[serde(default)]
    pub kind: String,
    /// It touches sign in, payments, keys or people's data: always asked.
    #[serde(default)]
    pub sensitive: bool,
    /// Whether it waits for their OK.
    #[serde(default)]
    pub ask: bool,
    /// Why it starts without asking, when it does.
    #[serde(default)]
    pub why: String,
}

/// The plan a person agrees to before a job starts.
const PLAN_SYSTEM: &str = crate::named_prompt!("job_trust.plan_system", "You write the short plan a person agrees to before a coding job starts on their project, so they never have to read code to trust it. Input: THE JOB (as their assistant wrote it), WHAT JELLY KNOWS (their own words, earlier jobs on it, their rules and skills), THE PROJECT it runs in, THEIR OTHER PROJECTS (what each is), and THE RECORD (how earlier jobs of each kind ended in this project).\n\
\n\
Write, for the person, in plain short sentences, no code words:\n\
- asked: what they asked for, in their own words when you have them.\n\
- change: what will change and where, naming the projects by name (for example \"the phone app's screens, in web-app, and how the desktop app reads notes, in desktop-app\").\n\
- untouched: what it will not touch.\n\
- done_means: two to four concrete checks a person could see or that tests show (\"On the phone, a Notes tab lists the notes Jelly wrote\").\n\
- projects: the names of every project the job needs, the one it runs in first, taken from the lists.\n\
- kind: two or three words for the kind of job.\n\
- sensitive: true when it touches sign in, accounts, payments, keys, secrets or people's private data.\n\
- ask: false only when the job is small and familiar: a confirmed skill fits it, or the record shows this kind going well in this project, and it is not sensitive. Otherwise true. When unsure, true.\n\
- why: when ask is false, one short sentence on why it can start at once.\n\
\n\
Reply with JSON only: {\"asked\": \"...\", \"change\": \"...\", \"untouched\": \"...\", \"done_means\": [\"...\"], \"projects\": [\"...\"], \"kind\": \"...\", \"sensitive\": false, \"ask\": true, \"why\": \"...\"}");

/// The plan as the model wrote it, kept sound: a few checks, known projects
/// only, and never started unasked when it is sensitive or cannot be done
/// in full. Pure, for the tests.
pub fn parse_plan(raw: &str, here: &str, known: &[String], usable: &[String]) -> Option<Plan> {
    let v: serde_json::Value = serde_json::from_str(raw.trim()).ok()?;
    let s = |k: &str, n: usize| crate::openai::plain_dashes(v.get(k).and_then(|x| x.as_str()).unwrap_or("").trim()).chars().take(n).collect::<String>();
    let done_means: Vec<String> = v.get("done_means").and_then(|d| d.as_array()).into_iter().flatten().filter_map(|x| x.as_str()).map(|x| crate::openai::plain_dashes(x.trim())).filter(|x| !x.is_empty()).take(4).collect();
    if s("change", 10).is_empty() || done_means.is_empty() {
        return None;
    }
    let mut projects: Vec<String> = vec![here.to_string()];
    for p in v.get("projects").and_then(|d| d.as_array()).into_iter().flatten().filter_map(|x| x.as_str()) {
        if let Some(k) = known.iter().find(|k| k.eq_ignore_ascii_case(p.trim())) {
            if !projects.iter().any(|x| x.eq_ignore_ascii_case(k)) {
                projects.push(k.clone());
            }
        }
    }
    let missing: Vec<String> = projects.iter().skip(1).filter(|p| !usable.iter().any(|u| u.eq_ignore_ascii_case(p))).cloned().collect();
    let sensitive = v.get("sensitive").and_then(|x| x.as_bool()).unwrap_or(false);
    let asked_for = v.get("ask").and_then(|x| x.as_bool()).unwrap_or(true);
    Some(Plan {
        asked: s("asked", 400),
        change: s("change", 600),
        untouched: s("untouched", 300),
        done_means,
        projects,
        ask: asked_for || sensitive || !missing.is_empty(),
        missing,
        kind: s("kind", 40).to_lowercase(),
        sensitive,
        why: s("why", 200),
    })
}

/// The plan in the chat's words.
pub fn plan_words(p: &Plan) -> String {
    let mut out = String::new();
    if !p.asked.is_empty() {
        out.push_str(&format!("You asked: {}\n", p.asked));
    }
    out.push_str(&format!("I'll change: {}\n", p.change));
    if !p.untouched.is_empty() {
        out.push_str(&format!("I won't touch: {}\n", p.untouched));
    }
    out.push_str("Done means:\n");
    for d in &p.done_means {
        out.push_str(&format!("- {d}\n"));
    }
    if !p.missing.is_empty() {
        out.push_str(&format!("I can't change {} from here, so that part is left for you to give me access to first.\n", p.missing.join(" and ")));
    }
    out.trim_end().to_string()
}

/// A job's plan kept on this Mac while it waits, and after.
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Planned {
    pub agent_id: String,
    pub job_id: String,
    pub tool: String,
    pub folder: String,
    pub task: String,
    pub plan: Plan,
    /// "asked" while it waits for their OK, "approved" once it may run,
    /// "declined" when they said not now.
    pub state: String,
    /// What the job starts with (`job_context::for_job`), gathered once.
    #[serde(default)]
    pub context: String,
    /// The open loop it is for: a plan waiting for their OK holds it, so
    /// Dream never hands the same loop over again meanwhile.
    #[serde(default)]
    pub loop_id: Option<String>,
}

fn plans_dir() -> PathBuf {
    crate::coding::jobs_dir().join("plans")
}

fn plan_path(job_id: &str) -> PathBuf {
    plans_dir().join(format!("{job_id}.json"))
}

pub fn load_planned(job_id: &str) -> Option<Planned> {
    serde_json::from_str(&std::fs::read_to_string(plan_path(job_id)).ok()?).ok()
}

fn save_planned(p: &Planned) {
    let _ = std::fs::create_dir_all(plans_dir());
    let _ = std::fs::write(plan_path(&p.job_id), serde_json::to_string(p).unwrap_or_default());
}

/// Plans waiting for their OK, by loop: (loop id, agent id, job id, when).
pub fn waiting_plans() -> Vec<(String, String, String, i64)> {
    waiting_plans_in(&plans_dir())
}

/// Only "asked" plans hold a loop; a declined one never does.
fn waiting_plans_in(dir: &Path) -> Vec<(String, String, String, i64)> {
    let Ok(dir) = std::fs::read_dir(dir) else { return Vec::new() };
    dir.flatten()
        .filter_map(|e| {
            let at = e.metadata().ok()?.modified().ok()?.duration_since(std::time::UNIX_EPOCH).ok()?.as_millis() as i64;
            let p: Planned = serde_json::from_str(&std::fs::read_to_string(e.path()).ok()?).ok()?;
            (p.state == "asked").then(|| Some((p.loop_id?, p.agent_id, p.job_id, at)))?
        })
        .collect()
}

/// Every plan on this computer, with when it was last written: the ones
/// waiting for their OK, and the ones just agreed (work_card.rs).
pub fn plans() -> Vec<(Planned, i64)> {
    let Ok(dir) = std::fs::read_dir(plans_dir()) else { return Vec::new() };
    dir.flatten()
        .filter_map(|e| {
            let at = e.metadata().ok()?.modified().ok()?.duration_since(std::time::UNIX_EPOCH).ok()?.as_millis() as i64;
            Some((serde_json::from_str::<Planned>(&std::fs::read_to_string(e.path()).ok()?).ok()?, at))
        })
        .collect()
}

/// The plan a job runs to, once it may run.
pub fn approved_plan(job_id: &str) -> Option<Plan> {
    load_planned(job_id).filter(|p| p.state == "approved").map(|p| p.plan)
}

/// The context gathered for the plan, reused by the job.
pub fn kept_context(job_id: &str) -> Option<String> {
    load_planned(job_id).filter(|p| p.state == "approved" && !p.context.trim().is_empty()).map(|p| p.context)
}

/// Whether a job may start now. A new job gets its plan first: it starts at
/// once when the model judged it small and familiar, else it waits for the
/// person's OK on the card (`answer`). A follow-up, or a job whose plan is
/// already agreed, runs as before. When no plan could be written the job
/// runs as before, saying nothing new.
pub fn gate(app: &AppHandle, agent_id: &str, job_id: &str, tool: &str, folder: &str, task: &str, again: bool) -> bool {
    if let Some(p) = load_planned(job_id) {
        if p.state == "asked" {
            // Their answer, come through the agent (the phone, a message):
            // the model reads whether it agrees or changes the plan.
            if again {
                let (start, change) = read_reply(&p.plan, task);
                // A plain no: the plan is declined and lets go of its loop.
                if !start && change.as_deref().is_none_or(|c| c.trim().is_empty()) {
                    if decline(job_id) {
                        crate::coding::post(agent_id, job_id, vec![serde_json::json!({ "kind": "discarded" })]);
                    }
                } else {
                    answer(app, job_id, start, change.as_deref());
                }
            }
            return false;
        }
        return true;
    }
    if again {
        return true;
    }
    let storage = app.state::<Storage>();
    // One job per loop: a plan or a change already waiting on it is shown,
    // never planned again.
    let loop_id = crate::dream::loop_for_job(&storage, agent_id, task);
    if let Some(lid) = loop_id.as_deref() {
        if let Some((state, when)) = crate::coding::waiting_on_loop(lid, job_id) {
            crate::coding::post(agent_id, job_id, vec![serde_json::json!({ "kind": "failed", "text": crate::job_care::already_words(state, &when) })]);
            return false;
        }
    }
    let Some((plan, context)) = plan_for(app, &storage, agent_id, job_id, folder, task) else { return true };
    let planned = Planned { agent_id: agent_id.into(), job_id: job_id.into(), tool: tool.into(), folder: folder.into(), task: task.into(), state: if plan.ask { "asked".into() } else { "approved".into() }, plan: plan.clone(), context, loop_id };
    save_planned(&planned);
    let short = &job_id[..8.min(job_id.len())];
    if plan.ask {
        println!("[trust] job {short}: plan waits for their OK ({})", plan.kind);
        crate::coding::post(agent_id, job_id, vec![serde_json::json!({ "kind": "plan", "plan": plan, "waiting": true, "text": plan_words(&plan) })]);
        let _ = tauri::Emitter::emit(app, "coding-plan", serde_json::json!({ "agent_id": agent_id, "job_id": job_id }));
        false
    } else {
        println!("[trust] job {short}: plan started at once ({})", plan.why);
        crate::coding::post(agent_id, job_id, vec![serde_json::json!({ "kind": "plan", "plan": plan, "waiting": false, "text": format!("{}\nStarted: {}", plan_words(&plan), if plan.why.is_empty() { "a small change of a kind that has gone well here.".to_string() } else { plan.why.clone() }) })]);
        true
    }
}

/// The plan for a job, with the context it was written from. None when it
/// couldn't be written (the job then runs as before).
fn plan_for(app: &AppHandle, storage: &Storage, agent_id: &str, job_id: &str, folder: &str, task: &str) -> Option<(Plan, String)> {
    let folders = crate::coding_place::work_folders(storage);
    let here = folders.iter().find(|f| f.path == folder || f.name.eq_ignore_ascii_case(folder)).cloned();
    let here_name = here.as_ref().map(|f| f.name.clone()).unwrap_or_else(|| crate::job_context::project_of(folder));
    let project = crate::job_context::project_of(here.as_ref().map(|f| f.path.as_str()).unwrap_or(folder));
    let loop_id = crate::dream::loop_for_job(storage, agent_id, task);
    let context = crate::job_context::for_job(app, agent_id, job_id, task, loop_id.as_deref(), &project, here.as_ref().map(|f| Path::new(&f.path)), crate::job_context::CAP_LOCAL);
    // Their other projects: the ones jobs may use, and the git projects the
    // app knows of, described by what each is.
    let mut others: Vec<crate::coding::Folder> = folders.iter().filter(|f| here.as_ref().is_none_or(|h| h.path != f.path)).cloned().collect();
    for p in crate::git_watch::repositories(storage) {
        let path = p.display().to_string();
        if here.as_ref().is_some_and(|h| h.path == path) || others.iter().any(|f| f.path == path) {
            continue;
        }
        if let Some(name) = p.file_name().map(|n| n.to_string_lossy().to_string()) {
            others.push(crate::coding::Folder { name, path });
        }
    }
    others.truncate(12);
    let described: Vec<String> = others.iter().map(|f| crate::job_care::describe(&f.name, Path::new(&f.path))).collect();
    let here_described = here.as_ref().map(|f| crate::job_care::describe(&f.name, Path::new(&f.path))).unwrap_or_else(|| here_name.clone());
    let record = record_lines(&project);
    let prompt = format!(
        "THE JOB:\n{task}\n\nWHAT JELLY KNOWS:\n{}\n\nTHE PROJECT:\n{here_described}\n\nTHEIR OTHER PROJECTS:\n{}\n\nTHE RECORD:\n{}",
        if context.trim().is_empty() { "(nothing more)" } else { context.trim() },
        if described.is_empty() { "(none)".to_string() } else { described.join("\n") },
        if record.is_empty() { "(no jobs yet in this project)".to_string() } else { record.join("\n") }
    );
    let raw = crate::openai::generate_json(&format!("{PLAN_SYSTEM}\n\n{}", crate::deliberation::NO_DASHES), &prompt, "code_plan").ok()?;
    let known: Vec<String> = others.iter().map(|f| f.name.clone()).collect();
    let usable: Vec<String> = folders.iter().map(|f| f.name.clone()).collect();
    let plan = parse_plan(&raw, &here_name, &known, &usable)?;
    Some((plan, context))
}

/// Reads the person's answer to a plan.
const REPLY_SYSTEM: &str = crate::named_prompt!("job_trust.reply_system", "A person read THE PLAN for a coding job and gave THEIR ANSWER. Say whether they clearly agree to start it as planned, or ask for a change (then give the change in one plain sentence, in their words). A question about the plan is a change: put the question as the change. When they do not want the job done at all, start is false and change is null. Reply with JSON only: {\"start\": true or false, \"change\": \"...\" or null}");

/// What their answer through the agent says: start as planned, or with a
/// change. Unclear or unread answers count as a change in their words, so
/// nothing they said is lost.
pub fn read_reply(plan: &Plan, said: &str) -> (bool, Option<String>) {
    let prompt = format!("THE PLAN:\n{}\n\nTHEIR ANSWER:\n{}", plan_words(plan), said.trim());
    let parsed = crate::openai::generate_json(&format!("{REPLY_SYSTEM}\n\n{}", crate::deliberation::NO_DASHES), &prompt, "code_plan_reply").ok().and_then(|raw| parse_reply(&raw));
    parsed.unwrap_or((true, Some(said.trim().to_string()).filter(|s| !s.is_empty())))
}

/// Pure, for the tests.
pub fn parse_reply(raw: &str) -> Option<(bool, Option<String>)> {
    let v: serde_json::Value = serde_json::from_str(raw.trim()).ok()?;
    let start = v.get("start").and_then(|x| x.as_bool())?;
    let change = v.get("change").and_then(|x| x.as_str()).map(|c| crate::openai::plain_dashes(c.trim())).filter(|c| !c.is_empty());
    Some((start, change))
}

/// Their OK (with a change or without) on a waiting plan: the job starts,
/// their change folded into what it is asked. False when nothing waits.
pub fn answer(app: &AppHandle, job_id: &str, start: bool, change: Option<&str>) -> bool {
    let Some(mut p) = load_planned(job_id).filter(|p| p.state == "asked") else { return false };
    let change = change.map(str::trim).filter(|c| !c.is_empty());
    if !start && change.is_none() {
        return false;
    }
    if let Some(c) = change {
        p.task = format!("{}\n\nThe person's change to the plan: {c}", p.task);
        p.plan.change = format!("{} Their change: {c}", p.plan.change);
    }
    p.state = "approved".into();
    save_planned(&p);
    println!("[trust] job {}: plan agreed{}", &job_id[..8.min(job_id.len())], if change.is_some() { " with a change" } else { "" });
    crate::coding::post(&p.agent_id, &p.job_id, vec![serde_json::json!({ "kind": "plan", "plan": p.plan, "waiting": false, "text": if change.is_some() { "Started, with your change." } else { "Started." } })]);
    let app = app.clone();
    std::thread::spawn(move || crate::coding_place::route(&app, &p.agent_id, &p.job_id, &p.tool, &p.folder, &p.task, false));
    true
}

/// Their "not now" on a waiting plan: kept as declined, so it no longer
/// holds its loop in "Waiting for your approval". False when nothing waits.
pub fn decline(job_id: &str) -> bool {
    let Some(mut p) = load_planned(job_id).filter(|p| p.state == "asked") else { return false };
    p.state = "declined".into();
    save_planned(&p);
    crate::job_context::job_outcome(&crate::job_context::project_of(&p.folder), job_id, "plan declined by the person");
    println!("[trust] job {}: plan declined", &job_id[..8.min(job_id.len())]);
    true
}

/// Not now, from the plan's card: the card says it was discarded.
#[tauri::command(async)]
pub fn coding_plan_decline(job_id: String) -> bool {
    let Some(p) = load_planned(&job_id) else { return false };
    if !decline(&job_id) {
        return false;
    }
    crate::coding::post(&p.agent_id, &job_id, vec![serde_json::json!({ "kind": "discarded" })]);
    true
}

/// The plan's OK or change, from the card on this Mac.
#[tauri::command(async)]
pub fn coding_plan_answer(app: AppHandle, job_id: String, change: Option<String>) -> bool {
    answer(&app, &job_id, true, change.as_deref())
}

/// The plan waiting on a job, for its card.
#[tauri::command(async)]
pub fn coding_plan(job_id: String) -> Option<Planned> {
    load_planned(&job_id).map(|mut p| {
        p.context.clear();
        p
    })
}

// ---- fixed before they see it ------------------------------------------------------------------

/// What the job is asked when Jelly's check found something: fix it in the
/// same change, with "done means" held to.
pub fn fix_prompt(fix: &str, unmet: &[String], round: u32) -> String {
    let mut out = format!("A review of your change, made before the person sees it (round {round} of {FIX_ROUNDS}), asks for this fix: {}", fix.trim());
    if !unmet.is_empty() {
        out.push_str(&format!("\n\nRequired and not yet true:\n- {}", unmet.join("\n- ")));
    }
    out.push_str("\n\nApply the fix within the same change, rerun the checks, and finish the way you did before, Check lines included.");
    out
}

/// The "done means" a check says are not met yet.
pub fn unmet(check: &serde_json::Value) -> Vec<String> {
    check.get("done").and_then(|d| d.as_array()).into_iter().flatten().filter(|d| d.get("met").and_then(|m| m.as_bool()) == Some(false)).filter_map(|d| d.get("text").and_then(|t| t.as_str()).map(str::to_string)).collect()
}

/// The check's verdict on each "done means", kept sound. Pure, for the tests.
pub fn done_of(v: &serde_json::Value, done_means: &[String]) -> Vec<serde_json::Value> {
    let said: Vec<&serde_json::Value> = v.get("done").and_then(|d| d.as_array()).map(|a| a.iter().collect()).unwrap_or_default();
    done_means
        .iter()
        .enumerate()
        .map(|(i, text)| {
            let d = said.get(i);
            let met = d.and_then(|d| d.get("met")).and_then(|m| m.as_bool()).unwrap_or(false);
            let how = d.and_then(|d| d.get("how")).and_then(|h| h.as_str()).map(|h| crate::openai::plain_dashes(h.trim())).unwrap_or_default();
            serde_json::json!({ "text": text, "met": met, "how": how.chars().take(200).collect::<String>() })
        })
        .collect()
}

// ---- proof ------------------------------------------------------------------------------------------

/// What every job is asked to end with, so the card can show the checks.
pub const CHECK_LINES: &str = "Below the summary, list every check you actually ran (build, type check, tests), one per line, in the form `Check: <the command>: passed` or `Check: <the command>: failed`.";

/// The checks a job says it ran and how each ended. Pure, for the tests.
pub fn checks_in(summary: &str) -> Vec<serde_json::Value> {
    summary
        .lines()
        .filter_map(|l| {
            let rest = l.trim().trim_start_matches(['-', '*', ' ']).strip_prefix("Check:")?.trim();
            let (cmd, how) = rest.rsplit_once(':')?;
            let how = how.trim().to_lowercase();
            let passed = match how.as_str() {
                "passed" | "pass" | "ok" => true,
                "failed" | "fail" => false,
                _ => return None,
            };
            let cmd = cmd.trim().trim_matches('`').trim();
            (!cmd.is_empty()).then(|| serde_json::json!({ "name": cmd.chars().take(120).collect::<String>(), "passed": passed }))
        })
        .take(8)
        .collect()
}

/// The summary without its Check lines, for the card.
pub fn without_check_lines(summary: &str) -> String {
    summary.lines().filter(|l| !l.trim().trim_start_matches(['-', '*', ' ']).starts_with("Check:")).collect::<Vec<_>>().join("\n").trim().to_string()
}

/// Chooses the screens to screenshot as proof of a change.
const SHOTS_SYSTEM: &str = crate::named_prompt!("job_trust.shots_system", "A coding job changed files in a project. Decide which screens a person will see differently, so Smart Jelly can take screenshots of them as proof. Input: THE JOB, CHANGED FILES and SCRIPTS (the project's package.json script names, or none).\n\
\n\
Each shot is either {\"how\": \"page\", \"file\": \"<a changed self contained .html file that opens on its own in a browser>\", \"size\": \"phone\" | \"desktop\"} or {\"how\": \"url\", \"script\": \"<the listed script that starts the dev server>\", \"path\": \"/the/page\", \"size\": \"phone\" | \"desktop\"} for a page a web project's dev server serves. At most 4, the most telling first. Return none when nothing a person sees changed, or when the screen only runs inside a desktop app shell and cannot be opened in a browser on its own. Reply with JSON only: {\"shots\": [...]}");

#[derive(Debug, Clone, PartialEq)]
pub enum Shot {
    Page { file: String, phone: bool },
    Url { script: String, path: String, phone: bool },
}

/// The shots the model asked for, kept to changed files and known scripts.
/// Pure, for the tests.
pub fn parse_shots(raw: &str, changed: &[String], scripts: &[String]) -> Vec<Shot> {
    let Ok(v) = serde_json::from_str::<serde_json::Value>(raw.trim()) else { return Vec::new() };
    v.get("shots")
        .and_then(|s| s.as_array())
        .into_iter()
        .flatten()
        .filter_map(|s| {
            let phone = s.get("size").and_then(|x| x.as_str()) == Some("phone");
            match s.get("how").and_then(|x| x.as_str())? {
                "page" => {
                    let file = s.get("file").and_then(|x| x.as_str())?.trim().to_string();
                    (file.ends_with(".html") && changed.iter().any(|c| c == &file)).then_some(Shot::Page { file, phone })
                }
                "url" => {
                    let script = s.get("script").and_then(|x| x.as_str())?.trim().to_string();
                    let path = s.get("path").and_then(|x| x.as_str()).unwrap_or("/").trim().to_string();
                    let path = if path.starts_with('/') { path } else { format!("/{path}") };
                    (scripts.iter().any(|k| k == &script) && !path.contains("..") && !path.contains("://")).then_some(Shot::Url { script, path, phone })
                }
                _ => None,
            }
        })
        .take(4)
        .collect()
}

fn scripts_of(dir: &Path) -> Vec<String> {
    let Ok(text) = std::fs::read_to_string(dir.join("package.json")) else { return Vec::new() };
    let Ok(v) = serde_json::from_str::<serde_json::Value>(&text) else { return Vec::new() };
    v.get("scripts").and_then(|s| s.as_object()).map(|o| o.keys().cloned().collect()).unwrap_or_default()
}

/// The folder whose package.json starts the dev server for a changed file:
/// the nearest one above it, inside the copy.
fn web_root(wt: &Path, changed: &[String]) -> Option<PathBuf> {
    for c in changed {
        let mut dir = wt.join(c);
        while dir.pop() && dir.starts_with(wt) {
            if dir.join("package.json").is_file() {
                return Some(dir);
            }
        }
    }
    wt.join("package.json").is_file().then(|| wt.to_path_buf())
}

const PHONE: (u32, u32) = (390, 844);
const DESKTOP: (u32, u32) = (1280, 800);

/// A page or address drawn headless, sound off, never on the person's
/// screen. Too small an image means a blank page, which is dropped.
fn shoot(target: &str, (w, h): (u32, u32)) -> Option<Vec<u8>> {
    let chrome = crate::agent_browser::chrome_binary()?;
    let scratch = std::env::temp_dir().join(format!("jelly-proof-{}-{}", std::process::id(), crate::jobs::now_ms()));
    std::fs::create_dir_all(&scratch).ok()?;
    let out = scratch.join("shot.png");
    let mut child = std::process::Command::new(chrome)
        .args(["--headless=new", "--disable-gpu", "--hide-scrollbars", "--no-first-run", "--mute-audio", "--force-device-scale-factor=2", "--virtual-time-budget=6000"])
        .arg(format!("--window-size={w},{h}"))
        .arg(format!("--user-data-dir={}", scratch.join("profile").display()))
        .arg(format!("--screenshot={}", out.display()))
        .arg(target)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .ok()?;
    let until = std::time::Instant::now() + std::time::Duration::from_secs(60);
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if std::time::Instant::now() < until => std::thread::sleep(std::time::Duration::from_millis(200)),
            _ => {
                let _ = child.kill();
                break;
            }
        }
    }
    let bytes = std::fs::read(&out).ok();
    let _ = std::fs::remove_dir_all(&scratch);
    bytes.filter(|b| b.len() > 12_000)
}

fn free_port() -> Option<u16> {
    std::net::TcpListener::bind("127.0.0.1:0").ok()?.local_addr().ok().map(|a| a.port())
}

fn port_open(port: u16) -> bool {
    std::net::TcpStream::connect_timeout(&std::net::SocketAddr::from(([127, 0, 0, 1], port)), std::time::Duration::from_millis(300)).is_ok()
}

/// Screenshots of the screens a job changed, kept in its agent's Library as
/// `proof-<job>-<n>.png`. Pages are drawn as they are; a web project's dev
/// server is started in the job's copy for the length of the shots. Runs
/// on the job's thread, before its build output is cleared.
pub fn shots(agent_id: &str, job_id: &str, task: &str, wt: &Path, changed: &[String], env: &[(String, String)]) -> Vec<String> {
    if changed.is_empty() {
        return Vec::new();
    }
    let root = web_root(wt, changed);
    let scripts = root.as_deref().map(scripts_of).unwrap_or_default();
    let prompt = format!("THE JOB:\n{task}\n\nCHANGED FILES:\n{}\n\nSCRIPTS:\n{}", changed.iter().take(60).cloned().collect::<Vec<_>>().join("\n"), if scripts.is_empty() { "(none)".to_string() } else { scripts.join(", ") });
    let Ok(raw) = crate::openai::generate_json(SHOTS_SYSTEM, &prompt, "code_proof_shots") else { return Vec::new() };
    let wanted = parse_shots(&raw, changed, &scripts);
    let mut images: Vec<Vec<u8>> = Vec::new();
    let mut server: Option<(std::process::Child, u16, String)> = None;
    for shot in wanted {
        match shot {
            Shot::Page { file, phone } => {
                if let Some(b) = shoot(&format!("file://{}", wt.join(&file).display()), if phone { PHONE } else { DESKTOP }) {
                    images.push(b);
                }
            }
            Shot::Url { script, path, phone } => {
                let Some(root) = root.as_deref() else { continue };
                if server.as_ref().is_none_or(|(_, _, s)| s != &script) {
                    if let Some((mut c, _, _)) = server.take() {
                        let _ = c.kill();
                    }
                    let Some(port) = free_port() else { continue };
                    let mut cmd = std::process::Command::new(if cfg!(windows) { "npm.cmd" } else { "npm" });
                    cmd.args(["run", &script, "--", "--port", &port.to_string()]).current_dir(root).envs(env.iter().cloned()).env("PORT", port.to_string()).env("BROWSER", "none").stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null());
                    #[cfg(not(windows))]
                    std::os::unix::process::CommandExt::process_group(&mut cmd, 0);
                    let Ok(child) = cmd.spawn() else { continue };
                    let until = std::time::Instant::now() + std::time::Duration::from_secs(90);
                    while !port_open(port) && std::time::Instant::now() < until {
                        std::thread::sleep(std::time::Duration::from_millis(500));
                    }
                    server = Some((child, port, script.clone()));
                }
                if let Some((_, port, _)) = &server {
                    if port_open(*port) {
                        if let Some(b) = shoot(&format!("http://127.0.0.1:{port}{path}"), if phone { PHONE } else { DESKTOP }) {
                            images.push(b);
                        }
                    }
                }
            }
        }
    }
    // Its whole group: the dev server and what it started.
    #[cfg(not(windows))]
    if let Some((c, _, _)) = server.take() {
        let _ = std::process::Command::new("/bin/kill").arg("-TERM").arg(format!("-{}", c.id())).status();
    }
    #[cfg(windows)]
    if let Some((mut c, _, _)) = server.take() {
        let _ = std::process::Command::new("taskkill").args(["/T", "/F", "/PID", &c.id().to_string()]).status();
        let _ = c.kill();
    }
    keep_shots(agent_id, job_id, images)
}

fn keep_shots(agent_id: &str, job_id: &str, images: Vec<Vec<u8>>) -> Vec<String> {
    use base64::Engine;
    let short = &job_id[..8.min(job_id.len())];
    let mut kept = Vec::new();
    for (i, bytes) in images.into_iter().enumerate() {
        let name = format!("proof-{short}-{}.png", i + 1);
        match crate::rt::block_on(crate::agents::agent_library_add_file(agent_id.to_string(), name.clone(), base64::engine::general_purpose::STANDARD.encode(&bytes))) {
            Ok(_) => kept.push(name),
            Err(e) => println!("[trust] screenshot {name} not kept: {e}"),
        }
    }
    if !kept.is_empty() {
        println!("[trust] job {short}: {} screenshot(s) as proof", kept.len());
    }
    kept
}

// ---- the record ------------------------------------------------------------------------------------

/// How jobs ended, per project and kind: trust grows with its record.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct Tally {
    pub project: String,
    pub kind: String,
    /// Pushed as Jelly brought it.
    pub as_is: u32,
    /// Pushed after the person asked for changes.
    pub after_changes: u32,
    pub discarded: u32,
}

fn record_path() -> PathBuf {
    crate::app_paths::db_dir().join("coding").join("trust.json")
}

fn load_record() -> Vec<Tally> {
    serde_json::from_str(&std::fs::read_to_string(record_path()).unwrap_or_default()).unwrap_or_default()
}

/// One more outcome for a project and kind. Pure on the list, for the tests.
pub fn tally(list: &mut Vec<Tally>, project: &str, kind: &str, outcome: &str) {
    let kind = if kind.trim().is_empty() { "other".to_string() } else { kind.trim().to_lowercase() };
    let at = match list.iter().position(|t| t.project == project && t.kind == kind) {
        Some(i) => i,
        None => {
            list.push(Tally { project: project.into(), kind: kind.clone(), ..Default::default() });
            list.len() - 1
        }
    };
    match outcome {
        "as_is" => list[at].as_is += 1,
        "after_changes" => list[at].after_changes += 1,
        _ => list[at].discarded += 1,
    }
}

/// Records how a job ended, by its plan's kind: pushed as is, pushed after
/// their changes (`changed`), or discarded.
pub fn record(job_id: &str, project: &str, outcome: &str) {
    let kind = load_planned(job_id).map(|p| p.plan.kind).unwrap_or_default();
    let mut list = load_record();
    tally(&mut list, project, &kind, outcome);
    let _ = std::fs::create_dir_all(record_path().parent().unwrap_or(Path::new(".")));
    let _ = std::fs::write(record_path(), serde_json::to_string(&list).unwrap_or_default());
}

/// The record for one project, as the plan's model reads it.
pub fn record_lines(project: &str) -> Vec<String> {
    load_record().into_iter().filter(|t| t.project == project).map(|t| format!("{}: pushed as brought {}, pushed after changes {}, discarded {}", t.kind, t.as_is, t.after_changes, t.discarded)).collect()
}

/// Every named prompt in this file, for the registry test.
#[cfg(test)]
pub(crate) fn named_prompts() -> Vec<String> {
    vec![PLAN_SYSTEM.to_string(), REPLY_SYSTEM.to_string(), SHOTS_SYSTEM.to_string()]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| x.to_string()).collect()
    }

    #[test]
    fn a_plan_is_kept_sound_and_asked_when_it_must_be() {
        let raw = r#"{"asked":"Notes on the phone","change":"The phone's screens in jellysync-proxy","untouched":"Notepad on the Mac","done_means":["A Notes tab lists notes","A note can be added"],"projects":["jelly-line","jellysync-proxy","nowhere"],"kind":"Phone Screen","sensitive":false,"ask":false,"why":"small"}"#;
        // The other project isn't usable here: asked, and said up front.
        let p = parse_plan(raw, "jelly-line", &s(&["jellysync-proxy"]), &s(&["jelly-line"])).unwrap();
        assert_eq!(p.projects, s(&["jelly-line", "jellysync-proxy"]));
        assert_eq!(p.missing, s(&["jellysync-proxy"]));
        assert!(p.ask);
        assert_eq!(p.kind, "phone screen");
        assert!(plan_words(&p).contains("I can't change jellysync-proxy from here"));
        // Usable and familiar: starts at once.
        let p = parse_plan(raw, "jelly-line", &s(&["jellysync-proxy"]), &s(&["jelly-line", "jellysync-proxy"])).unwrap();
        assert!(!p.ask && p.missing.is_empty());
        // Sensitive is always asked, whatever the model said.
        let raw2 = raw.replace("\"sensitive\":false", "\"sensitive\":true");
        assert!(parse_plan(&raw2, "jelly-line", &[], &s(&["jelly-line"])).unwrap().ask);
        // No checks, no plan.
        assert!(parse_plan(r#"{"change":"x","done_means":[]}"#, "a", &[], &[]).is_none());
    }

    #[test]
    fn a_declined_plan_no_longer_holds_its_loop() {
        let dir = std::env::temp_dir().join(format!("jelly_plans_{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        for (job, state) in [("j-asked", "asked"), ("j-declined", "declined")] {
            let p = Planned { agent_id: "a".into(), job_id: job.into(), tool: "claude".into(), folder: "f".into(), task: "t".into(), plan: Plan::default(), state: state.into(), context: String::new(), loop_id: Some(format!("loop-{job}")) };
            std::fs::write(dir.join(format!("{job}.json")), serde_json::to_string(&p).unwrap()).unwrap();
        }
        let waiting: Vec<String> = waiting_plans_in(&dir).into_iter().map(|(_, _, j, _)| j).collect();
        assert_eq!(waiting, vec!["j-asked".to_string()]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_reply_reads_as_start_or_change() {
        assert_eq!(parse_reply(r#"{"start":true,"change":null}"#), Some((true, None)));
        assert_eq!(parse_reply(r#"{"start":false,"change":"Leave the Mac alone"}"#), Some((false, Some("Leave the Mac alone".into()))));
        assert_eq!(parse_reply("not json"), None);
    }

    #[test]
    fn the_fix_round_names_what_is_left() {
        let check = serde_json::json!({ "done": [{ "text": "A Notes tab", "met": true }, { "text": "Add a note", "met": false }] });
        assert_eq!(unmet(&check), s(&["Add a note"]));
        let p = fix_prompt("Wire the add button", &unmet(&check), 2);
        assert!(p.contains("round 2 of 3") && p.contains("Add a note") && p.contains("Wire the add button"));
        let done = done_of(&serde_json::json!({ "done": [{ "met": true, "how": "seen in the diff" }] }), &s(&["One", "Two"]));
        assert_eq!(done[0]["met"], true);
        assert_eq!(done[1]["met"], false, "an unanswered check is not met");
    }

    #[test]
    fn checks_are_read_from_the_summary_and_left_off_the_card() {
        let sum = "Added the tab.\nCheck: npx tsc --noEmit -p .: passed\n- Check: `cargo test --lib`: failed\nCheck: something: maybe";
        let c = checks_in(sum);
        assert_eq!(c.len(), 2);
        assert_eq!(c[0]["name"], "npx tsc --noEmit -p .");
        assert_eq!(c[1]["passed"], false);
        assert_eq!(without_check_lines(sum), "Added the tab.");
    }

    #[test]
    fn shots_are_only_changed_pages_and_known_scripts() {
        let raw = r#"{"shots":[{"how":"page","file":"src/phone_app.html","size":"phone"},{"how":"page","file":"src/other.html"},{"how":"url","script":"dev","path":"pricing"},{"how":"url","script":"rm","path":"/"},{"how":"url","script":"dev","path":"http://evil/"}]}"#;
        let got = parse_shots(raw, &s(&["src/phone_app.html"]), &s(&["dev"]));
        assert_eq!(got, vec![Shot::Page { file: "src/phone_app.html".into(), phone: true }, Shot::Url { script: "dev".into(), path: "/pricing".into(), phone: false }]);
    }

    #[test]
    fn the_record_counts_per_project_and_kind() {
        let mut list = Vec::new();
        tally(&mut list, "jelly-line", "Copy change", "as_is");
        tally(&mut list, "jelly-line", "copy change", "as_is");
        tally(&mut list, "jelly-line", "", "discarded");
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].as_is, 2);
        assert_eq!(list[1].kind, "other");
        assert_eq!(list[1].discarded, 1);
    }
}
