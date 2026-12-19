//! The agents' own tools on this computer, beside the browser, for the
//! build with no account: a plan with what counts as done, results kept as
//! they are found, a look back every twelve steps, skills saved and read,
//! notes to self, routines, coding jobs and pictures. The main app's agents
//! have these on the server (agent_brain.ts, job_runner.ts); here they run
//! through the same relay key as the browser (owner, 2026-12-11: "The open
//! app should not lack with anything").

use crate::storage::Storage;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use tauri::{AppHandle, Manager};

pub(crate) const PLAN: &str = "plan";
pub(crate) const FOUND: &str = "found";
pub(crate) const SAVE_SKILL: &str = "save_skill";
pub(crate) const READ_SKILL: &str = "read_skill";
pub(crate) const NOTE: &str = "note";
pub(crate) const CHECK_BACK: &str = "check_back";
pub(crate) const ROUTINE: &str = "routine";
pub(crate) const CODE: &str = "code";
pub(crate) const MAKE_IMAGE: &str = "make_image";
pub(crate) const LOOK_AT: &str = "look_at";
pub(crate) const STOP_ROUTINE: &str = "stop_routine";
pub(crate) const SET_IDENTITY: &str = "set_identity";

/// Every tool here; the relay lists the same names (bin/jellysync_mcp.rs).
pub(crate) const NAMES: &[&str] = &[PLAN, FOUND, SAVE_SKILL, READ_SKILL, NOTE, CHECK_BACK, ROUTINE, CODE, MAKE_IMAGE, LOOK_AT, STOP_ROUTINE, SET_IDENTITY, crate::local_actions::GOOGLE, crate::local_actions::JELLY, crate::local_actions::CONNECTOR];

/// Browser steps between two looks back at the plan.
const STOCK_EVERY: usize = 12;
const FOUND_MAX: usize = 200;
const NOTES_MAX: usize = 40;
const NOTE_MAX: usize = 400;
const PLAN_MAX: usize = 3_000;

/// What every run with these tools is told, after the browser's rules.
pub(crate) const RULES: &str = crate::named_prompt!("agent_tools.rules", "YOUR OWN TOOLS, beside the browser.

Work from a plan. Before your first step on any job longer than a quick answer, call plan with its lines (each one a sub-goal and how you will do it), done_when (one sentence that says what counts as finished: for a job that finds or lists things, when more searching stops turning up new ones, or the number they asked for) and avoid (what wastes steps). Follow it line by line; when a line fails twice, do it another way and call plan again with the new lines. The moment you have a result in hand (a name and its link, a figure, a draft) call found with it, once, so nothing is lost. Every twelve steps you are shown the plan and what you have found: when the way you are going is not working, change it then; when done_when is met, finish.

Skills. YOUR SKILLS at the start are what you worked out before: follow the one that fits. OTHER AGENTS' SKILLS lists theirs by title: read_skill {id} reads one in full before you start a task it covers. When the person asks you to make, save or write a skill of a process or of what you just did, call save_skill with a title, when it is for, and the steps as markdown (where it lives, the route, what does not work, done when). Never say you cannot make a skill.

Your name. While you are still called New agent and YOUR BRIEF is None yet, the first task the person gives you is what you are for: before your first step on it, call set_identity with a name of one to three words drawn from that task (Inbox watcher, LinkedIn outreach, Food orders) and a brief of what you do, drawn from it. They see both and can change them; never wait to be asked for a name. When the person says what to call you or what you are for, call set_identity with that.

Notes. note {text} keeps one line you should remember for this person on every later job (a preference, a decision, a correction they made). browser_learn is for how a website behaves, for every agent.

Later and again. check_back {when, what} comes back to this job yourself at that time (tomorrow at 9, in 2 hours, Monday). routine {what, schedule} sets work you do on a schedule from now on, when the person asks for something regular (every morning, each Friday, every 2 hours); it runs while this computer is on and Smart Jelly is open. stop_routine {name} ends one when they ask you to stop it.

Code. code {task, folder} starts a coding job on one of the person's projects for anything that needs a program written or changed, or pictures built from a product's real screens. Jelly writes its plan first, and a plan that needs their OK waits for it on the job's card; it picks where the job runs, on this computer on a branch of its own or in their own cloud coding service. It answers when the job ends, with what it made. code {job_id, task} carries one of YOUR CODING JOBS on: more on the same change, or the person's answer to its plan in their exact words. code {stop: true} stops it. Only the person pushes a change, with Push on its card: never say it was pushed until its answer says so.

Pictures. make_image {prompt, size} makes a picture and saves it in the agent's Library: a diagram, chart, card or poster is drawn with every word exact, and a photo or rich scene is generated. Write the prompt like a designer's brief: subject, layout, style and every word that must appear. look_at {name} opens a file from your Library by its name: a picture to see, or a text file (a skill, notes, a list the person gave you) to read; a long one comes in parts, and from gives where the next part starts. A message that starts with Pictures given or Files given comes with those files, kept in your Library under those names: open each with look_at before you answer, and answer from what it says. When a file cannot be opened, say so in one line and ask for it another way; never describe or guess what it holds from memory or anywhere else.

Their apps. google {app, query} reads the person's Google apps connected on this computer, live: mail with Gmail's own search (from:name after:2026/09/01, any date), calendar between start_date and end_date, contacts by name, drive by a document's name. Use it, never the browser, for their mail, calendar, contacts and documents. jelly {tool, args} uses Smart Jelly's own tools for them: their open loops, people and notes, and draft_email (send: true to send it), create_calendar_event, change_calendar_event, create_document, create_spreadsheet, create_presentation, add_open_loop, write_note, message_agent and the rest; jelly with no tool lists them all. What stays inside Smart Jelly is done at once, with no question: message_agent gives one of their other agents a job (when they say to hand something to another agent, do it, then tell them it is done), make_agent, add_open_loop, write_note, close_open_loop. Whatever goes out, mail, a calendar change, a document, typing into another app, shows the person exactly what it will do and asks for their yes in your chat by itself, so do not ask first with browser_ask_person; say it happened only when its answer says so. When the answer says Google is off or not connected, tell the person in one line and carry on without it. connector {connector, tool, args} uses the other apps the person connected in Settings, Connected apps (Notion, Linear, GitHub and any they added), each by its own tools: connector with no connector lists the apps you may use and their tools. Use it, never the browser, for an app listed there. A tool that changes something in that app shows the person what it will do and asks for their yes by itself, the same way.");

#[derive(Default, Clone)]
struct Run {
    plan: String,
    found: Vec<String>,
    steps: usize,
}

fn runs() -> &'static Mutex<HashMap<String, Run>> {
    static R: OnceLock<Mutex<HashMap<String, Run>>> = OnceLock::new();
    R.get_or_init(|| Mutex::new(HashMap::new()))
}

fn ok(text: &str) -> Value {
    json!({ "ok": true, "text": text })
}

fn refused(why: &str) -> Value {
    json!({ "ok": false, "error": why })
}

fn s(args: &Value, k: &str, max: usize) -> String {
    args.get(k).and_then(|v| v.as_str()).map(|v| v.trim().chars().take(max).collect()).unwrap_or_default()
}

/// One of these tools, for the run whose relay key is `key`.
pub(crate) fn call(app: &AppHandle, key: &str, agent_id: &str, tool: &str, args: &Value) -> Value {
    match tool {
        PLAN => plan(app, key, agent_id, args),
        FOUND => found(app, key, agent_id, args),
        SAVE_SKILL => save_skill(app, agent_id, args),
        READ_SKILL => read_skill(&app.state::<Storage>(), agent_id, args),
        NOTE => note(app, agent_id, args),
        CHECK_BACK | ROUTINE => crate::local_routines::tool(app, agent_id, tool, args),
        CODE => crate::local_coding::tool(app, key, agent_id, args),
        MAKE_IMAGE => crate::local_images::tool(app, agent_id, args),
        LOOK_AT => crate::local_images::look(app, agent_id, args),
        STOP_ROUTINE => stop_routine(app, agent_id, args),
        SET_IDENTITY => set_identity(app, agent_id, args),
        crate::local_actions::GOOGLE | crate::local_actions::JELLY | crate::local_actions::CONNECTOR => crate::local_actions::call(app, key, agent_id, tool, args),
        _ => refused(&format!("There is no tool called {tool:?}.")),
    }
}

/// The agent names itself from its first task (local_agents.rs). The
/// sidebar and its panel show the new name at once.
fn set_identity(app: &AppHandle, agent_id: &str, args: &Value) -> Value {
    match crate::local_agents::set_identity(&app.state::<Storage>(), agent_id, &s(args, "name", 80), &s(args, "brief", 1_000)) {
        Ok(a) => {
            let _ = tauri::Emitter::emit(app, "agents-changed", ());
            crate::local_browser::step_note(app, agent_id, &format!("Took the name {}", a.name));
            ok(&format!("You are now {}. The person sees the name and the brief and can change them. Carry on with the task.", a.name))
        }
        Err(e) => refused(&e),
    }
}

/// The agent ends one of its own routines or check-backs, by name or id,
/// when the person asks it to stop one.
fn stop_routine(app: &AppHandle, agent_id: &str, args: &Value) -> Value {
    let name = s(args, "name", 200);
    let storage = app.state::<Storage>();
    let all = crate::local_routines::of_agent(&storage, agent_id);
    let Some(r) = all.iter().find(|r| r.id == name || r.label.eq_ignore_ascii_case(&name)) else {
        let names = all.iter().map(|r| r.label.as_str()).collect::<Vec<_>>().join(", ");
        return refused(&if names.is_empty() { "You have no routines.".to_string() } else { format!("No routine has that name. Yours: {names}.") });
    };
    match crate::local_routines::delete(&storage, agent_id, &r.id) {
        Ok(()) => {
            let _ = tauri::Emitter::emit(app, "agents-changed", ());
            crate::local_browser::step_note(app, agent_id, &format!("Stopped the routine {}", r.label));
            ok(&format!("Stopped. \"{}\" will not run again.", r.label))
        }
        Err(e) => refused(&e),
    }
}

fn plan(app: &AppHandle, key: &str, agent_id: &str, args: &Value) -> Value {
    let lines: Vec<String> = match args.get("lines") {
        Some(Value::Array(a)) => a.iter().filter_map(|l| l.as_str()).map(|l| l.trim().to_string()).filter(|l| !l.is_empty()).take(12).collect(),
        Some(Value::String(t)) => t.lines().map(|l| l.trim().to_string()).filter(|l| !l.is_empty()).take(12).collect(),
        _ => Vec::new(),
    };
    if lines.is_empty() {
        return refused("A plan needs its lines.");
    }
    let done_when = s(args, "done_when", 300);
    let avoid = s(args, "avoid", 300);
    let mut text = lines.iter().map(|l| if l.starts_with('[') { l.clone() } else { format!("[ ] {l}") }).collect::<Vec<_>>().join("\n");
    if !done_when.is_empty() {
        text.push_str(&format!("\nDone when: {done_when}"));
    }
    if !avoid.is_empty() {
        text.push_str(&format!("\nAvoid: {avoid}"));
    }
    let text: String = text.chars().take(PLAN_MAX).collect();
    let first = runs().lock().unwrap_or_else(|e| e.into_inner()).get(key).is_none_or(|r| r.plan.is_empty());
    runs().lock().unwrap_or_else(|e| e.into_inner()).entry(key.to_string()).or_default().plan = text.clone();
    crate::local_browser::step_note(app, agent_id, if first { "Made a plan" } else { "Changed the plan" });
    crate::local_browser::trace_line(agent_id, &format!("Plan: {}", text.replace('\n', " | ")));
    ok("Plan kept. Follow it line by line.")
}

fn found(app: &AppHandle, key: &str, agent_id: &str, args: &Value) -> Value {
    let text = s(args, "text", 1_000);
    if text.is_empty() {
        return refused("Say what you found.");
    }
    let n = {
        let mut all = runs().lock().unwrap_or_else(|e| e.into_inner());
        let r = all.entry(key.to_string()).or_default();
        if r.found.iter().any(|f| f.eq_ignore_ascii_case(&text)) {
            return ok(&format!("Already kept. {} found so far.", r.found.len()));
        }
        if r.found.len() >= FOUND_MAX {
            return ok("Kept enough results for one job: finish with what you have.");
        }
        r.found.push(text.clone());
        r.found.len()
    };
    let short: String = text.chars().take(120).collect();
    crate::local_browser::step_note(app, agent_id, &format!("Found: {short}"));
    crate::local_browser::trace_line(agent_id, &format!("Found: {text}"));
    ok(&format!("Kept. {n} found so far."))
}

/// After each browser step of the run: every twelfth, the plan and what
/// was found go back to the agent with the question of whether its way
/// works (the server's TAKING STOCK, job_runner.ts).
pub(crate) fn after_browser_step(key: &str, out: &mut Value) {
    let r = {
        let mut all = runs().lock().unwrap_or_else(|e| e.into_inner());
        let r = all.entry(key.to_string()).or_default();
        r.steps += 1;
        if r.steps % STOCK_EVERY != 0 {
            return;
        }
        r.clone()
    };
    let text = out.get("text").and_then(|t| t.as_str()).unwrap_or("").to_string();
    out["text"] = json!(format!("{}\n\n{text}", stock(&r)));
}

fn stock(r: &Run) -> String {
    let plan = if r.plan.is_empty() { "(none yet: call plan now)".to_string() } else { r.plan.clone() };
    let found = if r.found.is_empty() { "(nothing yet)".to_string() } else { r.found.iter().map(|f| format!("- {}", f.chars().take(160).collect::<String>())).collect::<Vec<_>>().join("\n") };
    format!("TAKING STOCK after {} steps.\nYOUR PLAN:\n{plan}\nFOUND SO FAR ({}):\n{found}\nIs this way working? If the last steps added nothing, change the way now (a search box or a list page beats opening items one by one; another source beats the same one). If Done when is met, finish with one answer.", r.steps, r.found.len())
}

/// The run ended: what it found, for its answer to lean on, and its state let go.
pub(crate) fn end(key: &str) -> Vec<String> {
    runs().lock().unwrap_or_else(|e| e.into_inner()).remove(key).map(|r| r.found).unwrap_or_default()
}

fn save_skill(app: &AppHandle, agent_id: &str, args: &Value) -> Value {
    let (title, when, text) = (s(args, "title", 80), s(args, "when", 200), s(args, "text", 4_000));
    if title.is_empty() || text.chars().count() < 40 {
        return refused("A skill needs a title and its steps, at least a few lines.");
    }
    let sites: Vec<String> = args.get("sites").and_then(|v| v.as_array()).into_iter().flatten().filter_map(|v| v.as_str()).map(str::to_string).collect();
    let skill = crate::local_skills::save_written(app, agent_id, s(args, "id", 40), title, when, sites, text);
    ok(&format!("Saved the skill \"{}\" (v{}). It shows in your Skills tab and you start from it next time.", skill.title, skill.version))
}

/// A skill in full: any agent's, or one brought in from the person's other
/// AI apps. Kept in the reader's job log, for the Dream page.
fn read_skill(storage: &Storage, agent_id: &str, args: &Value) -> Value {
    let id = s(args, "id", 40);
    match crate::local_skills::find_to_read(storage, &id) {
        Some((owner_id, words, sk)) => {
            let owner_name = words.trim_end_matches("'s skill").to_string();
            let from = owner_id.as_deref().filter(|o| *o != agent_id).map(|o| (o, owner_name.as_str()));
            crate::local_job_log::note_skill_read(storage, agent_id, &sk, from);
            ok(&format!("## {} ({}, v{})\nFor: {}\n{}", sk.title, words, sk.version, sk.when, sk.text.trim()))
        }
        None => refused("No skill has that id. The ids are in YOUR SKILLS, OTHER AGENTS' SKILLS and YOUR OWN SKILLS FROM THEIR OTHER AI APPS."),
    }
}

fn notes_key(agent_id: &str) -> String {
    format!("agent_notes_{agent_id}")
}

/// What the agent kept for itself with note, newest last.
pub(crate) fn notes(storage: &Storage, agent_id: &str) -> Vec<String> {
    serde_json::from_str(&storage.get_string_setting(&notes_key(agent_id), "[]")).unwrap_or_default()
}

pub(crate) fn set_notes(storage: &Storage, agent_id: &str, all: &[String]) {
    let keep = &all[all.len().saturating_sub(NOTES_MAX)..];
    storage.set_string_setting(&notes_key(agent_id), &serde_json::to_string(keep).unwrap_or_else(|_| "[]".into()));
}

fn note(app: &AppHandle, agent_id: &str, args: &Value) -> Value {
    let text = s(args, "text", NOTE_MAX);
    if text.is_empty() {
        return refused("Say what to keep.");
    }
    let storage = app.state::<Storage>();
    let mut all = notes(&storage, agent_id);
    if !all.iter().any(|n| n.eq_ignore_ascii_case(&text)) {
        all.push(text);
        set_notes(&storage, agent_id, &all);
    }
    crate::local_browser::step_note(app, agent_id, "Kept a note for next time");
    ok("Kept. You will see it at the start of every job.")
}

/// The notes for a run's start. Empty when there are none.
pub(crate) fn notes_for_prompt(storage: &Storage, agent_id: &str) -> String {
    let all = notes(storage, agent_id);
    if all.is_empty() {
        return String::new();
    }
    format!("YOUR NOTES (what you kept for this person on earlier jobs):\n{}", all.iter().map(|n| format!("- {n}")).collect::<Vec<_>>().join("\n"))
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
    fn every_twelfth_step_shows_the_plan_and_what_was_found() {
        let key = "k-stock-test";
        runs().lock().unwrap().insert(key.into(), Run { plan: "[ ] Search X\nDone when: no new ones".into(), found: vec!["@a, x.com/a".into()], steps: 0 });
        for i in 1..=24 {
            let mut out = json!({ "ok": true, "text": "page" });
            after_browser_step(key, &mut out);
            let t = out["text"].as_str().unwrap();
            assert_eq!(t.starts_with("TAKING STOCK"), i % 12 == 0, "step {i}: {t}");
            if i == 12 {
                assert!(t.contains("[ ] Search X") && t.contains("FOUND SO FAR (1)") && t.contains("@a, x.com/a") && t.ends_with("page"), "{t}");
            }
        }
        assert_eq!(end(key), vec!["@a, x.com/a".to_string()]);
        assert!(runs().lock().unwrap().get(key).is_none());
    }

    #[test]
    fn the_relay_lists_every_tool_here() {
        let relay = include_str!("bin/jellysync_mcp.rs");
        for n in NAMES {
            assert!(relay.contains(&format!("\"{n}\"")), "the relay does not list {n}");
        }
    }
}
