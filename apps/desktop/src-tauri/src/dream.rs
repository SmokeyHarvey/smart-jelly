//! Dream: with it on, Jelly starts work on the person's open loops by
//! itself, and makes agents to finish them.
//!
//! A pass reads the person's open loops, their recent chats with Jelly and
//! their agents, and asks the model, loop by loop, whether Jelly can finish
//! it by itself (coding, docs and slides, a drafted reply, research), whether
//! it is already being done (in a chat, by an agent), whether it waits on
//! another loop, or whether it needs the person's say. For the ones it can
//! do it reuses or makes an agent and gives it the loop, within the
//! person's plan: no agents on Basic (a reply is drafted without one), and
//! none past the month's agent tasks. Nothing is ever sent, posted, pushed,
//! merged or paid: every result waits for the person's OK. The pass leaves
//! a report the Home screen's Dream panel shows ("I was dreaming, and I
//! made these").

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Manager, State};

use crate::storage::Storage;
use crate::vector_store::VectorStore;

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Kinds {
    pub code: bool,
    pub docs: bool,
    pub replies: bool,
    pub research: bool,
    /// A video cut in Edits from the clips in the Clips folder.
    #[serde(default = "yes")]
    pub video: bool,
    /// A form on a website filled in, never submitted.
    #[serde(default = "yes")]
    pub forms: bool,
}

fn yes() -> bool {
    true
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct DreamSettings {
    pub enabled: bool,
    pub kinds: Kinds,
    /// "overnight" (1 to 7 AM), "idle" (20 minutes without input), "any",
    /// "manual" (only when they press Run).
    pub when: String,
    /// Loops started in one pass.
    pub max: u32,
    /// The computer kept from sleeping while a pass is due or its work runs,
    /// on mains power only.
    #[serde(default = "yes")]
    pub keep_awake: bool,
}

impl Default for DreamSettings {
    fn default() -> Self {
        // On for new people: everything but the four in Settings ›
        // Features is on by default.
        Self { enabled: true, kinds: Kinds { code: true, docs: true, replies: true, research: true, video: true, forms: true }, when: "overnight".into(), max: 5, keep_awake: true }
    }
}

/// One loop Dream took on.
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Made {
    pub task_id: String,
    pub title: String,
    /// "code" | "docs" | "reply" | "research".
    pub kind: String,
    /// "started" (an agent has it), "drafted" (a reply drafted without an
    /// agent), "needs_plan" (agents come with Plus and Pro), "waiting_tasks"
    /// (the month's agent tasks are used).
    pub state: String,
    pub agent_id: Option<String>,
    pub agent_name: Option<String>,
    /// One line on what was asked or made, in Jelly's words.
    pub what: String,
    pub at: i64,
}

/// One loop Dream left alone, and why.
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Left {
    pub task_id: String,
    pub title: String,
    /// "chat" (already being done there), "agent" (an agent has it),
    /// "doing" (the person is on it), "depends" (waits on another loop),
    /// "needs_say" (the person decides, or says what is missing), "ready"
    /// (judged again after a folder changed: nothing in hand any more),
    /// "skip" (Jelly can't), "no_agent_needed" (nothing for an agent to
    /// make now: an ongoing promise, a wait on someone, a vague intention).
    pub reason: String,
    pub why: String,
    pub chat_id: Option<String>,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct Report {
    pub started_at: i64,
    pub ended_at: i64,
    pub made: Vec<Made>,
    pub left: Vec<Left>,
    /// The plan's word on agents: "no_agents" or "limit", with the counts.
    pub plan_note: Option<PlanNote>,
    pub seen: bool,
    /// The open loops the pass read (so an empty report says how many).
    #[serde(default)]
    pub looked: usize,
    /// What the pass did, step by step, for the panel's history: a
    /// complete log.
    #[serde(default)]
    pub log: Vec<LogLine>,
    /// It ended partway (the model failed); a pass with no end at all was
    /// cut short by the app quitting.
    #[serde(default)]
    pub stopped: bool,
    /// Each coding folder as it stood for this pass (`coding::fingerprint`).
    #[serde(default)]
    pub folders: HashMap<String, String>,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct LogLine {
    pub at: i64,
    pub text: String,
}

/// One step of a pass, kept at once with the report so far.
fn note(storage: &Storage, out: &mut Report, text: String) {
    out.log.push(LogLine { at: crate::jobs::now_ms(), text });
    save_report(storage, out);
}

/// Where a running pass is, for the panel (which once said "Dreaming
/// now..." over an empty page): reading the loops, deciding,
/// then handing each to an agent.
#[derive(Serialize, Clone, Debug, Default)]
pub struct Progress {
    /// "reading" | "deciding" | "handing" | "failed".
    pub stage: String,
    pub loops: usize,
    /// Loops being handed over, and how many are done.
    pub total: usize,
    pub done: usize,
    pub current: Option<String>,
}

static PROGRESS: std::sync::Mutex<Option<Progress>> = std::sync::Mutex::new(None);

fn progress(app: &AppHandle, f: impl FnOnce(&mut Progress)) {
    {
        let mut p = PROGRESS.lock().unwrap();
        f(p.get_or_insert_with(Progress::default));
    }
    let _ = app.emit("dream-changed", ());
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct PlanNote {
    pub kind: String,
    pub used: Option<i64>,
    pub allowed: Option<i64>,
}

const SETTINGS_KEY: &str = "dream_settings";
const REPORT_KEY: &str = "dream_report";
/// Every pass, newest first (the panel's History).
const HISTORY_KEY: &str = "dream_history";
const LAST_PASS_KEY: &str = "dream_last_pass";
/// Loops Dream already gave an agent, by task id, with when: never twice.
const HANDLED_KEY: &str = "dream_handled";
/// The Open Loops box's verdict on one loop, cached by task id.
const VERDICTS_KEY: &str = "dream_verdicts";

static RUNNING: AtomicBool = AtomicBool::new(false);
/// A re-check of loops left alone is under way (`recheck_left`).
static RECHECKING: AtomicBool = AtomicBool::new(false);

pub fn settings(storage: &Storage) -> DreamSettings {
    serde_json::from_str(&storage.get_string_setting(SETTINGS_KEY, "")).unwrap_or_default()
}

/// Dream's default became on (2026-11-24). Someone set up before then who
/// never saved a Dream setting had it off, and keeps it off. Called once,
/// from `user_features::apply_defaults_once`.
pub fn keep_for_existing_users(storage: &Storage) {
    if storage.get_bool_setting("first_run_complete", false) && storage.get_string_setting(SETTINGS_KEY, "").trim().is_empty() {
        let s = DreamSettings { enabled: false, ..DreamSettings::default() };
        storage.set_string_setting(SETTINGS_KEY, &serde_json::to_string(&s).unwrap_or_default());
    }
}

pub(crate) fn report(storage: &Storage) -> Report {
    serde_json::from_str(&storage.get_string_setting(REPORT_KEY, "")).unwrap_or_default()
}

fn save_report(storage: &Storage, r: &Report) {
    storage.set_string_setting(REPORT_KEY, &serde_json::to_string(r).unwrap_or_default());
    // Kept for good, row by row, for the Dream page: the report keeps
    // only its latest view.
    let now = crate::jobs::now_ms();
    crate::dream_work::sync_report(storage, r, now, now);
    // The same pass in the history, newest first, the last 30 kept.
    let mut all = history(storage);
    match all.iter_mut().find(|h| h.started_at == r.started_at) {
        Some(h) => *h = r.clone(),
        None => all.insert(0, r.clone()),
    }
    all.truncate(30);
    storage.set_string_setting(HISTORY_KEY, &serde_json::to_string(&all).unwrap_or_default());
}

pub(crate) fn history(storage: &Storage) -> Vec<Report> {
    serde_json::from_str(&storage.get_string_setting(HISTORY_KEY, "[]")).unwrap_or_default()
}

fn handled(storage: &Storage) -> HashMap<String, i64> {
    serde_json::from_str(&storage.get_string_setting(HANDLED_KEY, "{}")).unwrap_or_default()
}

/// A loop Dream will not start by itself again: an agent has it, or a
/// commit already made its change. Read again before writing: a model call
/// may have run since the map was last read.
fn keep_handled(storage: &Storage, task_id: &str, now: i64) {
    let mut done = handled(storage);
    done.insert(task_id.to_string(), now);
    storage.set_string_setting(HANDLED_KEY, &serde_json::to_string(&done).unwrap_or_default());
}

/// The agent's work on this loop came to nothing (`loop_settle.rs`): a
/// later pass may judge it again. The pass under way keeps its own list,
/// so it is never handed straight back.
pub fn free_again(storage: &Storage, task_id: &str) {
    let mut done = handled(storage);
    if done.remove(task_id).is_some() {
        storage.set_string_setting(HANDLED_KEY, &serde_json::to_string(&done).unwrap_or_default());
    }
}

/// Loops whose hand-over the person discarded, by task id, with when
/// (agents took loops that needed none, which wastes the person's
/// credits). Kept apart from `HANDLED`, which the settle
/// step frees when an agent's work comes to nothing: the person's word
/// stays until they ask for an agent on that loop themselves.
const NOT_NEEDED_KEY: &str = "dream_not_needed";

pub(crate) fn not_needed(storage: &Storage) -> HashMap<String, i64> {
    serde_json::from_str(&storage.get_string_setting(NOT_NEEDED_KEY, "{}")).unwrap_or_default()
}

fn mark_not_needed(storage: &Storage, task_id: &str, now: i64) {
    let mut all = not_needed(storage);
    all.insert(task_id.to_string(), now);
    // The newest 100: enough for their taste, never an endless list.
    if all.len() > 100 {
        let mut by_age: Vec<(String, i64)> = all.into_iter().collect();
        by_age.sort_by_key(|(_, at)| std::cmp::Reverse(*at));
        by_age.truncate(100);
        all = by_age.into_iter().collect();
    }
    storage.set_string_setting(NOT_NEEDED_KEY, &serde_json::to_string(&all).unwrap_or_default());
}

/// The person asked for an agent on this loop after all: their ask wins.
fn clear_not_needed(storage: &Storage, task_id: &str) {
    let mut all = not_needed(storage);
    if all.remove(task_id).is_some() {
        storage.set_string_setting(NOT_NEEDED_KEY, &serde_json::to_string(&all).unwrap_or_default());
    }
}

/// Whether a loop's coding job holds it (at work, or a change waiting for
/// review): such a loop is not judged or handed over again.
pub fn loop_in_hand(job_state: Option<&str>) -> bool {
    matches!(job_state, Some("working" | "review" | "stopped"))
}

/// The loops a pass judges: open ones not given an agent already and not
/// ones the person said needed none. Also how many were left out for that.
fn loops_to_judge(storage: &Storage, done: &HashMap<String, i64>, now: i64) -> (Vec<crate::storage::Task>, usize) {
    let unwanted = not_needed(storage);
    let mut skipped = 0;
    // A loop with a coding job at work or a change waiting for their review
    // is never handed over again (2026-11-27: one loop was coded four times).
    let in_hand = crate::coding::loop_jobs();
    let loops = open_loops(storage, now)
        .into_iter()
        .filter(|t| !done.contains_key(&t.id))
        .filter(|t| !loop_in_hand(in_hand.get(&t.id).map(|j| j.state)))
        .filter(|t| {
            let keep = !unwanted.contains_key(&t.id);
            skipped += usize::from(!keep);
            keep
        })
        .collect();
    (loops, skipped)
}

/// The person's own calls on earlier hand-overs, newest first, for the
/// judge to read as their taste: work they discarded, and loops they marked
/// "Not a task" after Jelly handed them over. Only records already kept.
fn not_needed_lines(storage: &Storage, limit: usize) -> Vec<String> {
    let mut seen: Vec<(i64, String)> = Vec::new();
    let mut ids: Vec<String> = Vec::new();
    let line = |t: &crate::storage::Task, how: &str| {
        let said: String = t.source_line.clone().filter(|l| !l.trim().is_empty()).unwrap_or_else(|| t.source_snippet.clone()).chars().take(160).collect();
        format!("- \"{}\" (with {}; from {}{}): {how}", t.description, t.contact.clone().unwrap_or_else(|| "nobody named".into()), t.source_app_name, if said.trim().is_empty() { String::new() } else { format!("; said: \"{said}\"") })
    };
    for (id, at) in not_needed(storage) {
        if let Some(t) = storage.get_task(&id) {
            seen.push((at, line(&t, "they discarded what Jelly made for it")));
            ids.push(id);
        }
    }
    let r = report(storage);
    let earlier = history(storage);
    let mut handed: Vec<&Made> = std::iter::once(&r).chain(earlier.iter()).flat_map(|r| r.made.iter()).filter(|m| m.state == "started" || m.state == "drafted").collect();
    handed.sort_by_key(|m| std::cmp::Reverse(m.at));
    for m in handed {
        if ids.contains(&m.task_id) {
            continue;
        }
        ids.push(m.task_id.clone());
        if let Some(t) = storage.get_task(&m.task_id).filter(|t| t.status == "dismissed") {
            seen.push((m.at, line(&t, "they marked it Not a task after Jelly handed it to an agent")));
        }
    }
    seen.sort_by_key(|(at, _)| std::cmp::Reverse(*at));
    seen.into_iter().take(limit).map(|(_, l)| l).collect()
}

/// What came of Jelly's last hand-over of this loop, when one came to
/// nothing and the loop is free again: the settle step's own line.
fn handed_before(task_id: &str, latest: &Report, earlier: &[Report], settled: &HashMap<String, crate::loop_settle::Settled>) -> String {
    let Some(m) = made_for(latest, earlier, task_id) else { return String::new() };
    let Some(s) = settled.get(task_id).filter(|s| s.verdict.as_deref() == Some("not_done")) else { return String::new() };
    format!(
        "; JELLY HANDED THIS BEFORE: to {} on {}, and it came to nothing{}",
        m.agent_name.as_deref().unwrap_or("an agent"),
        crate::episodes::clock_date(m.at),
        s.why.as_deref().filter(|w| !w.trim().is_empty()).map(|w| format!(": {w}")).unwrap_or_default()
    )
}

/// The open loops Dream may consider: the person owes them, they are open
/// and not snoozed, newest deadline first.
fn open_loops(storage: &Storage, now: i64) -> Vec<crate::storage::Task> {
    let mut loops: Vec<_> = storage
        .list_tasks()
        .into_iter()
        // Replies stay in the inbox, next to the message: "reply to" loops
        // do not belong in Dream.
        .filter(|t| t.status == "open" && t.kind != "followup" && t.kind != "reply" && t.snoozed_until.is_none_or(|s| s <= now))
        .collect();
    loops.sort_by_key(|t| t.deadline_ts.unwrap_or(i64::MAX));
    loops.truncate(30);
    loops
}

/// When a pass may run now, by the person's choice.
pub fn due(s: &DreamSettings, last_pass: i64, now: i64, idle_seconds: f64, local_hour: u32) -> bool {
    if !s.enabled {
        return false;
    }
    let since = now - last_pass;
    match s.when.as_str() {
        "idle" => idle_seconds >= 20.0 * 60.0 && since >= 6 * 3_600_000,
        "any" => since >= 2 * 3_600_000,
        "manual" => false,
        _ => (1..7).contains(&local_hour) && since >= 12 * 3_600_000,
    }
}

/// Whether to keep the computer awake now: while a pass is due (a sleeping
/// computer never reaches 1 AM or 20 idle minutes), while one runs, and for
/// three hours after one started, while the agents it gave loops work.
pub fn wants_awake(s: &DreamSettings, last_pass: i64, now: i64, running: bool) -> bool {
    if !s.enabled || !s.keep_awake {
        return false;
    }
    let since = now - last_pass;
    let pending = match s.when.as_str() {
        "idle" => since >= 6 * 3_600_000,
        "any" => since >= 2 * 3_600_000,
        "manual" => false,
        _ => since >= 12 * 3_600_000,
    };
    running || since < 3 * 3_600_000 || pending
}

/// The Mac kept awake by `caffeinate -s`: on mains power only, as the
/// setting says, and ended with the app (`-w`).
#[cfg(target_os = "macos")]
fn hold_awake(on: bool) {
    static HELD: std::sync::Mutex<Option<std::process::Child>> = std::sync::Mutex::new(None);
    let mut held = HELD.lock().unwrap();
    if held.as_mut().is_some_and(|c| c.try_wait().ok().flatten().is_some()) {
        *held = None;
    }
    if on && held.is_none() {
        *held = std::process::Command::new("/usr/bin/caffeinate").args(["-s", "-w", &std::process::id().to_string()]).spawn().ok();
    } else if !on {
        if let Some(mut c) = held.take() {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}

/// The PC kept awake on mains power only. The request belongs to the
/// thread that makes it, so one thread holds it until it is not wanted.
#[cfg(windows)]
fn hold_awake(on: bool) {
    static WANT: AtomicBool = AtomicBool::new(false);
    static HOLDING: AtomicBool = AtomicBool::new(false);
    WANT.store(on, Ordering::SeqCst);
    if !on || HOLDING.swap(true, Ordering::SeqCst) {
        return;
    }
    std::thread::spawn(|| {
        use windows::Win32::System::Power::{GetSystemPowerStatus, SetThreadExecutionState, ES_CONTINUOUS, ES_SYSTEM_REQUIRED, SYSTEM_POWER_STATUS};
        while WANT.load(Ordering::SeqCst) {
            let mut p = SYSTEM_POWER_STATUS::default();
            // SAFETY: plain calls; the second hands the request back.
            let mains = unsafe { GetSystemPowerStatus(&mut p) }.is_ok() && p.ACLineStatus == 1;
            unsafe { SetThreadExecutionState(if mains { ES_CONTINUOUS | ES_SYSTEM_REQUIRED } else { ES_CONTINUOUS }) };
            std::thread::sleep(std::time::Duration::from_secs(30));
        }
        unsafe { SetThreadExecutionState(ES_CONTINUOUS) };
        HOLDING.store(false, Ordering::SeqCst);
    });
}

#[cfg(not(any(target_os = "macos", windows)))]
fn hold_awake(_on: bool) {}

/// Every coding folder's fingerprint now, by path.
fn folder_prints(storage: &Storage) -> HashMap<String, String> {
    crate::coding_place::work_folders(storage).iter().map(|f| (f.path.clone(), crate::coding::fingerprint(std::path::Path::new(&f.path)))).collect()
}

/// A loop left alone as already in hand ("doing") is judged again once a
/// coding folder has changed since the pass, a commit most of all
/// (2026-11-02: a loop still said "you have uncommitted changes"
/// after they were committed). Only those loops, each judged as a pass
/// would; nothing is started here, the next pass or "Do it now" does that.
fn recheck_left(app: &AppHandle) {
    if RUNNING.load(Ordering::SeqCst) || RECHECKING.swap(true, Ordering::SeqCst) {
        return;
    }
    let storage = app.state::<Storage>();
    let r = report(&storage);
    let doing: Vec<Left> = r.left.iter().filter(|l| l.reason == "doing").cloned().collect();
    let prints = folder_prints(&storage);
    // A report from before fingerprints were kept is checked once.
    if doing.is_empty() || prints.is_empty() || prints == r.folders {
        RECHECKING.store(false, Ordering::SeqCst);
        return;
    }
    let app = app.clone();
    std::thread::spawn(move || {
        let storage = app.state::<Storage>();
        let s = settings(&storage);
        let all = Kinds { code: true, docs: true, replies: true, research: true, video: true, forms: true };
        let kinds = if s.enabled { s.kinds.clone() } else { all };
        let agents = crate::rt::block_on(crate::agents::agents_list(app.clone())).unwrap_or_default();
        let now = crate::jobs::now_ms();
        let mut fresh: Vec<(String, Option<Left>)> = Vec::new();
        let mut failed = false;
        for l in &doing {
            let Some(task) = storage.get_task(&l.task_id).filter(|t| t.status == "open") else {
                fresh.push((l.task_id.clone(), None));
                continue;
            };
            let raw = match crate::openai::generate_json(DREAM_SYSTEM, &record(&storage, std::slice::from_ref(&task), &agents, &kinds, now), "dream_judge") {
                Ok(raw) => raw,
                Err(e) => {
                    println!("[dream] re-check of \"{}\" failed: {}", task.description, e.0);
                    failed = true;
                    continue;
                }
            };
            let v = parse_verdicts(&raw).into_iter().find(|v| v.id == task.id).unwrap_or_default();
            let why = v.why.clone().filter(|w| !w.trim().is_empty());
            // A code loop the judge would now start: the folder is read
            // first, as a pass does.
            let there = if v.verdict == "do" && v.kind.as_deref() == Some("code") {
                match code_already_there(&storage, &task, &v) {
                    Ok(t) => t,
                    Err(e) => {
                        println!("[dream] re-check of \"{}\" failed: {e}", task.description);
                        failed = true;
                        continue;
                    }
                }
            } else {
                None
            };
            let left = match v.verdict.as_str() {
                "do" if there.is_some() => {
                    let t = there.unwrap();
                    if t.done {
                        keep_handled(&storage, &task.id, now);
                    }
                    Left { reason: if t.done { "done".into() } else { l.reason.clone() }, why: t.why, ..l.clone() }
                }
                "do" => Left {
                    reason: "ready".into(),
                    why: if s.enabled { "Nothing is in hand on this any more, so I'll do it in my next pass.".into() } else { "Nothing is in hand on this any more.".into() },
                    chat_id: None,
                    ..l.clone()
                },
                "" => continue,
                other => Left { reason: other.into(), why: why.unwrap_or_else(|| l.why.clone()), chat_id: v.chat_id.clone().filter(|_| other == "chat"), ..l.clone() },
            };
            println!("[dream] re-checked \"{}\" after a folder changed: {}", task.description, left.reason);
            fresh.push((l.task_id.clone(), Some(left)));
        }
        // Written onto the report as it is now: a pass may have started.
        let mut r = report(&storage);
        if !RUNNING.load(Ordering::SeqCst) {
            for (id, new) in fresh {
                match new {
                    Some(n) => {
                        if let Some(slot) = r.left.iter_mut().find(|x| x.task_id == id) {
                            *slot = n;
                        }
                    }
                    None => r.left.retain(|x| x.task_id != id),
                }
            }
            // A failed call is tried again on the next tick.
            if !failed {
                r.folders = folder_prints(&storage);
            }
            save_report(&storage, &r);
            let _ = app.emit("dream-changed", ());
        }
        RECHECKING.store(false, Ordering::SeqCst);
    });
}

/// From the five-minute tick (lib.rs).
pub fn tick(app: &AppHandle) {
    recheck_left(app);
    let storage = app.state::<Storage>();
    let s = settings(&storage);
    let now = crate::jobs::now_ms();
    let last: i64 = storage.get_string_setting(LAST_PASS_KEY, "0").parse().unwrap_or(0);
    let hour = chrono::Local::now().format("%H").to_string().parse::<u32>().unwrap_or(12);
    // Once (2026-11-11): the used mark a failed hand-off left goes.
    if storage.get_string_setting("dream_clips_used_v2", "") != "done" {
        storage.set_string_setting(CLIPS_USED_KEY, "0");
        storage.set_string_setting("dream_clips_used_v2", "done");
    }
    // Once (only loops that ask for an edit are cut):
    // what the Open Loops box kept about video loops is judged again.
    if storage.get_string_setting("dream_video_rule_v2", "") != "done" {
        let mut kept: HashMap<String, LoopVerdict> = serde_json::from_str(&storage.get_string_setting(VERDICTS_KEY, "{}")).unwrap_or_default();
        kept.retain(|_, v| v.kind.as_deref() != Some("video"));
        storage.set_string_setting(VERDICTS_KEY, &serde_json::to_string(&kept).unwrap_or_default());
        storage.set_string_setting("dream_video_rule_v2", "done");
    }
    // Clips dropped in the folder start a pass now, when video is allowed;
    // so does a new loop that asks for a video while uncut clips wait.
    hold_awake(wants_awake(&s, last, now, RUNNING.load(Ordering::SeqCst)));
    // "Only when I press Run" means new clips wait for Run too.
    // A recording landing in Downloads or on the Desktop is news as clips
    // in Clips are (recordings.rs).
    let clips = s.enabled && s.when != "manual" && s.kinds.video && (clips_changed(&storage) || video_loop_added(&storage, last) || crate::recordings::changed(&storage));
    let usual = due(&s, last, now, crate::capture::seconds_since_input(), hour);
    if !clips && !usual {
        return;
    }
    if clips {
        println!("[dream] new clips in the Clips folder: looking at the video loops now");
    }
    // An early look takes on video only; the rest waits for the usual pass
    // (2026-11-13: an early look gave a code loop to an agent).
    start_pass(app.clone(), clips && !usual);
}

fn start_pass(app: AppHandle, only_video: bool) -> bool {
    if RUNNING.swap(true, Ordering::SeqCst) {
        return false;
    }
    *PROGRESS.lock().unwrap() = Some(Progress { stage: "reading".into(), ..Default::default() });
    let _ = app.emit("dream-changed", ());
    println!("[dream] pass started");
    // Run now included: the pass and its agents' work keep the computer up.
    hold_awake(wants_awake(&settings(&app.state::<Storage>()), 0, 0, true));
    BUSY_THIS_PASS.lock().unwrap().clear();
    std::thread::spawn(move || {
        let r = run_pass(&app, only_video);
        RUNNING.store(false, Ordering::SeqCst);
        match r {
            Ok(n) => {
                *PROGRESS.lock().unwrap() = None;
                mark_triggers_seen(&app.state::<Storage>(), crate::jobs::now_ms());
                println!("[dream] pass done: {n} loop(s) taken on");
                // What the agents were given settles once they have started.
                if n > 0 {
                    crate::loop_settle::enqueue(&app.state::<Storage>(), crate::loop_settle::FRESH_MS);
                }
            }
            Err(e) => {
                // Kept for the panel until the next pass; said plainly there.
                if let Some(p) = PROGRESS.lock().unwrap().as_mut() {
                    p.stage = "failed".into();
                }
                let storage = app.state::<Storage>();
                let mut r = report(&storage);
                if r.ended_at == 0 && r.started_at > 0 {
                    r.stopped = true;
                    r.ended_at = crate::jobs::now_ms();
                    note(&storage, &mut r, "Stopped partway. Nothing was sent or changed.".into());
                }
                println!("[dream] pass failed: {e}");
            }
        }
        let _ = app.emit("dream-changed", ());
    });
    true
}

// The judge for a pass: which open loops Jelly can finish by itself, and
// which are left.
pub const DREAM_SYSTEM: &str = crate::named_prompt!("dream.dream_system", "You decide which of a person's open loops (things they owe someone) their assistant Jelly can finish by itself in one unattended pass, with an agent, leaving the result for their approval. Jelly never sends, posts, pushes, merges, submits or pays; it makes the thing (a deck, a document, a drafted reply, a code change on a branch, a research report, a filled form, a cut video) and the person approves it.\n\
\n\
You are given ALLOWED (the kinds of work switched on), CODING FOLDERS (files changed and not committed, and the latest commits), THE CLIPS FOLDER, HOW THEY MAKE VIDEOS, OPEN LOOPS (id, who it is with, where it came from, what was said; a line may add THE PERSON HAS BEEN WORKING ON IT, or JELLY HANDED THIS BEFORE and how that ended), THEY SAID THESE NEEDED NO AGENT, THEIR CHATS WITH JELLY and THEIR AGENTS.\n\
\n\
An agent's work costs the person money, so a loop goes to an agent only when ALL of these hold: ONE, the loop itself asks for one concrete thing that an agent can make now and hand back for their OK (a document, a drafted reply, a code change, a report, a filled form, a cut); TWO, what the agent would make is what the loop asks for, not a helpful extra, a first step or a guess at what they might want; THREE, the material it needs is there (for a video, clips about THIS loop's topic in THE CLIPS FOLDER; for a document or a reply, the facts in the loop, its words or their chats). Read each loop's words, who it is with and where it came from to judge what it really asks. When you are unsure whether an agent is needed, it is not: say why instead.\n\
\n\
For EACH loop answer one verdict:\n\
- \"do\": Jelly can make the whole result now from what it has. Only these kinds, and only when ALLOWED lists them:\n\
\x20\x20code: a change in one of the CODING FOLDERS (name it in folder).\n\
\x20\x20docs: a document or slides.\n\
\x20\x20reply: a drafted reply to a person.\n\
\x20\x20research: a short report with sources.\n\
\x20\x20forms: a form or application on a website filled in, in the agent's own browser, from what the loop and their memory say; the instruction says to stop before the last submit or send button and show what was filled, since the person submits it.\n\
\x20\x20video: a video or reel cut in Instagram's Edits app from the clips in THE CLIPS FOLDER, only when BOTH are true. ONE: the loop itself asks for footage to be edited or cut into a video. A loop about making, recording, planning, scripting or posting a video is the person's own work, not an ask to edit, however many clips wait. TWO: the folder holds clips for THIS loop's topic, already there or newly added: the loop or their chats name the folder or the clips, or a folder's name is plainly about the topic. Clips are never for a loop only because they are the newest or not cut yet. When the loop asks for an edit and nothing shows which clips are for it, answer needs_say and ask in why whether a folder, by its name, holds the footage. Clips Jelly cut before for ANOTHER loop may be used again; only a loop Jelly already cut a video for is not cut twice. The instruction names the folder to cut from, says the topic and the story from what the person has said and written about it, the platforms it is for (from the loop, else where they post; when neither says, the instruction tells the agent to ask which platforms before it cuts, and that is never a reason for needs_say), and copies the HOW THEY MAKE VIDEOS lines that apply, platform by platform; one cut per platform; frames shown before any export.\n\
\x20\x20instruction: the whole job for the agent in plain words, with every name, date and detail from the loop, what to make and where, and that it must leave the result for approval.\n\
- \"chat\": the person is already doing this in one of THEIR CHATS WITH JELLY (give its chat id in chat_id).\n\
- \"agent\": one of THEIR AGENTS already has this job (name it in agent).\n\
- \"depends\": it needs another of these loops done first (give that loop's id in depends_on).\n\
- \"doing\": the person is already working on this themselves: the loop says THE PERSON HAS BEEN WORKING ON IT recently, or for code, the files changed and not committed in a CODING FOLDER, or its last commits, are plainly about THIS loop's change (judge by what the file names and commit messages are about). A coding job starts from the last commit and cannot see uncommitted work, so never redo work that is in hand; say what you saw in why (\"You've been changing the settings header in my-app yourself, so I left it.\"). Uncommitted work on OTHER things in the same folder is not a reason to leave a loop: the job works on its own branch from the last commit and ends as a pull request the person reviews and merges themselves, so their unfinished work is never touched or mixed in.\n\
- \"needs_say\": only the person can decide something first; say what in why. That includes a loop that could mean more than one place or thing (which screen, which window, which list, which document) when nothing in the loop or their chats settles it: put the one short question in why, naming the likely options. Never guess which; a guessed screen means a job changes the wrong one. It also includes a loop whose thing to make is clear but whose material is missing (the footage, a file, the figures, who it is for): ask in why for exactly what is missing, in one short question, and do not hand it over.\n\
- \"no_agent_needed\": there is nothing for an agent to make now. That is an ongoing commitment or a promise kept over time (keeping someone posted, staying in touch, checking in now and then: one update made now is work nobody asked for), something waiting on another person to act or answer first, or a vague intention with no concrete thing to make. Say in why, in one short sentence, why no agent is needed.\n\
- \"skip\": none of the kinds fit, or it is a meeting, a payment, a call, or something to do in person or offline.\n\
\n\
A loop may say JELLY HANDED THIS BEFORE and what came of it: when the person turned that work down or said it was not needed, answer no_agent_needed. THEY SAID THESE NEEDED NO AGENT lists the person's own calls on earlier hand-overs: judge loops like those the same way.\n\
\n\
Examples, in plain words (not their loops):\n\
- \"Keep the client updated on feature improvements\", from a call: no_agent_needed. It is a promise to keep them posted over time, and nothing says an update is due now.\n\
- \"Make a comparison video of the other apps in our space\", a quick note to themselves, while the clips folder holds clips about another feature: no_agent_needed. Making the video is their own work, and no clips are about this comparison; reels cut from other clips are not what the loop asks.\n\
- \"Cut the clips in the folder named for the launch into a reel for Instagram\": do, kind video, from that folder.\n\
- \"Edit the onboarding video\" when no folder or chat shows which clips are for it: needs_say, asking which folder holds the footage.\n\
- \"Send the tester the new build once it is ready\" while the build is not out: no_agent_needed, or depends when another of these loops is the build.\n\
- \"Wait for the designer's feedback on the draft\": no_agent_needed, it waits on them.\n\
- \"Send the client the revised pricing deck by Friday\", with the numbers in their chats: do, kind docs.\n\
- \"Coffee with the investor next week\": skip, it is in person.\n\
- \"Think about a better onboarding someday\": no_agent_needed, there is no concrete thing to make yet.\n\
\n\
For \"do\", agent is the name of one of THEIR AGENTS whose job already fits this kind of work, else null (Jelly makes one).\n\
why: one short sentence in Jelly's voice, to the person (\"You started this in your chat with me at 9:40 PM, so I didn't do it twice.\"). No ids and no dashes in why.\n\
\n\
Answer JSON only: {\"loops\":[{\"id\":\"…\",\"verdict\":\"do|chat|agent|doing|depends|needs_say|no_agent_needed|skip\",\"kind\":\"code|docs|reply|research|video|forms|null\",\"instruction\":\"…\",\"what\":\"one line: what Jelly will make\",\"agent\":null,\"folder\":null,\"chat_id\":null,\"depends_on\":null,\"why\":\"…\"}]}");

#[derive(Deserialize, Debug, Clone, Default)]
pub struct Verdict {
    pub id: String,
    pub verdict: String,
    #[serde(default)]
    pub kind: Option<String>,
    #[serde(default)]
    pub instruction: Option<String>,
    #[serde(default)]
    pub what: Option<String>,
    #[serde(default)]
    pub agent: Option<String>,
    #[serde(default)]
    pub folder: Option<String>,
    #[serde(default)]
    pub chat_id: Option<String>,
    #[serde(default)]
    pub depends_on: Option<String>,
    #[serde(default)]
    pub why: Option<String>,
}

pub fn parse_verdicts(raw: &str) -> Vec<Verdict> {
    #[derive(Deserialize)]
    struct Out {
        #[serde(default)]
        loops: Vec<Verdict>,
    }
    let t = raw.trim().trim_start_matches("```json").trim_start_matches("```").trim_end_matches("```").trim();
    serde_json::from_str::<Out>(t).map(|o| o.loops).unwrap_or_default()
}

/// The verdicts that leave a loop where it is, each kept with its why.
/// "skip" and "no_agent_needed" are kept too: the
/// person sees why no agent took it rather than nothing.
const LEAVES: [&str; 7] = ["chat", "agent", "doing", "depends", "needs_say", "no_agent_needed", "skip"];

fn leaves(v: &Verdict) -> bool {
    LEAVES.contains(&v.verdict.as_str())
}

fn allowed_line(k: &Kinds) -> String {
    let mut v = Vec::new();
    if k.code {
        v.push("code");
    }
    if k.docs {
        v.push("docs");
    }
    if k.replies {
        v.push("reply");
    }
    if k.research {
        v.push("research");
    }
    if k.video {
        v.push("video");
    }
    if k.forms {
        v.push("forms");
    }
    if v.is_empty() {
        "nothing".into()
    } else {
        v.join(", ")
    }
}

fn kind_on(k: &Kinds, kind: &str) -> bool {
    match kind {
        "code" => k.code,
        "docs" => k.docs,
        "reply" => k.replies,
        "research" => k.research,
        "video" => k.video,
        "forms" => k.forms,
        _ => false,
    }
}

/// What the judge reads: the loops, the person's recent chats with Jelly,
/// their agents, and what Jelly may do.
fn record(storage: &Storage, loops: &[crate::storage::Task], agents: &[crate::agents::Agent], kinds: &Kinds, now: i64) -> String {
    // What Smart Jelly saw the person doing on each loop (a document open,
    // an assistant session), so work in hand is not started again.
    // Work that looks finished counts however long ago it was (2026-11-20:
    // a change committed three weeks before was started again).
    let progress: Vec<_> = storage.list_task_progress().into_iter().filter(|p| now - p.last_seen < 3 * 86_400_000 || p.state == "looks_finished").collect();
    // Earlier hand-overs that came to nothing, so a loop the person turned
    // down is not handed straight back.
    let (latest, earlier, settled) = (report(storage), history(storage), crate::loop_settle::all(storage));
    let loop_lines: Vec<String> = loops
        .iter()
        .map(|t| {
            let due = t.deadline_label.clone().unwrap_or_default();
            // The message that made it a loop, else the text around it.
            let snippet: String = t.source_line.clone().filter(|l| !l.trim().is_empty()).unwrap_or_else(|| t.source_snippet.clone()).chars().take(240).collect();
            let before = handed_before(&t.id, &latest, &earlier, &settled);
            let working = progress
                .iter()
                .find(|p| p.task_id == t.id && p.state != "done")
                .map(|p| format!("; THE PERSON HAS BEEN WORKING ON IT: {} in {}, last {}{}", p.artifact, if p.app_name.is_empty() { &p.tool } else { &p.app_name }, crate::episodes::clock_date(p.last_seen), if p.state == "looks_finished" { ", looks finished" } else { "" }))
                .unwrap_or_default();
            format!(
                "- id {}: {} (with {}; from {}; noted {}{}{}{}{working}{before}){}",
                t.id,
                t.description,
                t.contact.clone().unwrap_or_else(|| "nobody named".into()),
                t.source_app_name,
                crate::episodes::clock_date(t.created_at),
                if due.is_empty() { String::new() } else { format!("; due {due}") },
                if t.kind == "reply" { "; a message waiting on a reply" } else { "" },
                if t.is_dev == Some(true) { "; software work" } else { "" },
                if snippet.is_empty() { String::new() } else { format!(" said: \"{snippet}\"") }
            )
        })
        .collect();
    let unwanted = not_needed_lines(storage, 8);
    let chats: Vec<String> = storage
        .list_chats(15)
        .into_iter()
        .filter(|c| now - c.updated_at < 3 * 86_400_000)
        .map(|c| {
            let turns: Vec<String> = storage.recent_session_exchanges(&c.id, 4).into_iter().map(|(who, text)| format!("{who}: {}", text.chars().take(240).collect::<String>())).collect();
            format!("- chat {} \"{}\" ({}):\n  {}", c.id, c.title, crate::episodes::clock_date(c.updated_at), turns.join("\n  "))
        })
        .collect();
    let agent_lines: Vec<String> = agents.iter().map(|a| format!("- {} ({}): {}{}", a.name, a.state, a.brief.chars().take(160).collect::<String>(), a.last_line.as_deref().map(|l| format!("; latest: {}", l.chars().take(160).collect::<String>())).unwrap_or_default())).collect();
    format!(
        "ALLOWED: {}\nCODING FOLDERS: {}\n\nTHE CLIPS FOLDER: {}\n\nHOW THEY MAKE VIDEOS (from memory; copy what applies into a video instruction):\n{}\n\nOPEN LOOPS:\n{}\n\nTHEY SAID THESE NEEDED NO AGENT (their own calls on Jelly's earlier hand-overs, newest first):\n{}\n\nTHEIR CHATS WITH JELLY (last 3 days):\n{}\n\nTHEIR AGENTS:\n{}",
        allowed_line(kinds),
        {
            let f: Vec<String> = crate::coding_place::work_folders(storage).iter().map(|f| format!("\n- {}: {}", f.name, crate::coding::folder_state(std::path::Path::new(&f.path)))).collect();
            // Not set up: a code loop is still judged as
            // code, and the person is asked to connect a tool for it.
            if f.is_empty() { "(none: coding is not set up yet; a loop that is a code change is still \"do\" with kind code, and Jelly asks the person to connect a coding tool)".to_string() } else { f.concat() }
        },
        clips_line(storage),
        {
            let lines = crate::procedural::lines_for_text(storage, "how they make videos: reels, shorts, launch videos, tutorials, for Instagram, X, LinkedIn, YouTube", &crate::procedural::Want::default(), 8, "dream");
            if lines.is_empty() { "(nothing learned yet: cut by the platform's rules, and the first cut they judge starts it)".to_string() } else { lines.join("\n") }
        },
        loop_lines.join("\n"),
        if unwanted.is_empty() { "(none yet)".to_string() } else { unwanted.join("\n") },
        if chats.is_empty() { "(none)".to_string() } else { chats.join("\n") },
        if agent_lines.is_empty() { "(none)".to_string() } else { agent_lines.join("\n") },
    )
}

/// Whether a pass takes this loop on: a "do" of a kind that is on, and in
/// an early look (new clips or a new video loop) only video.
fn taken(v: &Verdict, kinds: &Kinds, only_video: bool) -> bool {
    v.verdict == "do" && v.kind.as_deref().is_some_and(|k| kind_on(kinds, k) && (!only_video || k == "video"))
}

// Before a code job starts unasked: is that work already in the folder,
// uncommitted or committed?
const CODE_CHECK_SYSTEM: &str = crate::named_prompt!("dream.code_check_system", "You are Jelly, a person's assistant. Jelly is about to start a code change for one of their open loops by itself. First you check whether that work is already there. You are given THE LOOP, THE JOB JELLY WOULD START, and for each coding folder: every file changed and not committed, with the start of each change, and the recent commits.\n\
Answer one state:\n\
- \"in_hand\": the changes not committed are plainly work on THIS loop's change, all of it or a real part. A coding job starts from the last commit and cannot see them, so it would do the same work twice.\n\
- \"done\": a commit already made the change the loop asks for.\n\
- \"start\": neither. Changes and commits about OTHER things in the same folder are not a reason to wait: the job works on its own branch and their unfinished work is never touched.\n\
Judge by what the changed lines and the commit messages are about. The same file or the same part of the product is not enough: the change itself must be this loop's. When the evidence does not show it, answer start.\n\
why: one short sentence to the person in Jelly's voice, naming what you saw (\"Your changes to the search page in my-app are not committed yet, so I left this with you.\" or \"Your commit about the inbox scrolling already did this.\"). No ids, no dashes.\n\
Answer JSON only: {\"state\":\"start|in_hand|done\",\"why\":\"…\"}");

/// Work on a loop already in a coding folder: `done` when a commit made
/// the change, else it is in hand and not committed yet.
#[derive(Clone, Debug, PartialEq)]
pub struct There {
    pub done: bool,
    pub why: String,
}

/// The check's answer: why the loop is left, or None to start.
pub fn parse_code_check(raw: &str) -> Result<Option<There>, String> {
    let t = raw.trim().trim_start_matches("```json").trim_start_matches("```").trim_end_matches("```").trim();
    let v: serde_json::Value = serde_json::from_str(t).map_err(|_| "the check's answer could not be read".to_string())?;
    let why = v["why"].as_str().map(str::trim).filter(|w| !w.is_empty()).map(str::to_string);
    match v["state"].as_str() {
        Some("start") => Ok(None),
        Some("in_hand") => Ok(Some(There { done: false, why: why.unwrap_or_else(|| "You have changes on this that are not committed yet, so I left it with you.".into()) })),
        Some("done") => Ok(Some(There { done: true, why: why.unwrap_or_else(|| "A commit of yours already did this.".into()) })),
        _ => Err("the check's answer could not be read".into()),
    }
}

/// Why a code loop is not started: its work is already in a coding folder,
/// not committed yet or committed. None: start. The model runs with no
/// lock held.
fn code_already_there(storage: &Storage, task: &crate::storage::Task, v: &Verdict) -> Result<Option<There>, String> {
    let all = crate::coding_place::work_folders(storage);
    let named: Vec<_> = all.iter().filter(|f| v.folder.as_deref().map(str::trim).is_some_and(|n| f.name.eq_ignore_ascii_case(n) || f.path == n)).cloned().collect();
    let look = if named.is_empty() { all } else { named };
    if look.is_empty() {
        return Ok(None);
    }
    let since = task.created_at / 1000 - 86_400;
    let seen: Vec<String> = look.iter().take(4).map(|f| format!("FOLDER {}:\n{}", f.name, crate::coding::work_seen(std::path::Path::new(&f.path), since))).collect();
    let said: String = task.source_snippet.chars().take(240).collect();
    let prompt = format!(
        "THE LOOP: {}{}\n\nTHE JOB JELLY WOULD START: {}\n\n{}",
        task.description,
        if said.is_empty() { String::new() } else { format!(" (said: \"{said}\")") },
        v.instruction.clone().unwrap_or_else(|| task.description.clone()),
        seen.join("\n\n")
    );
    let raw = crate::openai::generate_json(CODE_CHECK_SYSTEM, &prompt, "dream_judge").map_err(|e| e.0)?;
    parse_code_check(&raw)
}

/// The agent each kind of work goes to when none of theirs fits.
/// Video files in the Clips folder and the folders inside it (a folder
/// per video is how clips arrive, 2026-11-11: "Dream Video Clips/"),
/// newest first: ("folder/name", modified ms).
fn clips_in_folder() -> Vec<(String, i64)> {
    crate::edits::clip_files().into_iter().map(|(rel, at)| (rel, at)).collect()
}

/// The folder as the judge reads it.
fn clips_line(storage: &Storage) -> String {
    let clips = clips_in_folder();
    // Recordings elsewhere on this computer count too: Jelly brings the
    // right ones into Clips itself (recordings.rs).
    let found = crate::recordings::line(storage);
    if clips.is_empty() {
        return if found.is_empty() { format!("empty ({}): no video can be cut until clips are dropped there", crate::edits::clips_dir().display()) } else { format!("empty ({}). {found}", crate::edits::clips_dir().display()) };
    }
    let used: i64 = storage.get_string_setting(CLIPS_USED_KEY, "0").parse().unwrap_or(0);
    // By folder: a folder's name says what its clips are for.
    let mut groups: Vec<(String, Vec<&(String, i64)>)> = Vec::new();
    for c in &clips {
        let folder = c.0.rsplit_once('/').map(|(f, _)| f.to_string()).unwrap_or_default();
        match groups.iter_mut().find(|(f, _)| *f == folder) {
            Some((_, v)) => v.push(c),
            None => groups.push((folder, vec![c])),
        }
    }
    let lines: Vec<String> = groups
        .iter()
        .map(|(folder, v)| {
            let newest = v.iter().map(|c| c.1).max().unwrap_or(0);
            let names: Vec<String> = v.iter().take(6).map(|c| c.0.rsplit('/').next().unwrap_or(&c.0).to_string()).collect();
            format!("{}{} clip(s), newest {}{}: {}{}", if folder.is_empty() { String::new() } else { format!("folder \"{folder}\": ") }, v.len(), crate::episodes::clock_date(newest), if used > 0 && newest <= used { format!(", Jelly cut a video from them on {}", crate::episodes::clock_date(used)) } else { ", not cut by Jelly yet".to_string() }, names.join(", "), if v.len() > 6 { ", …" } else { "" })
        })
        .collect();
    format!("{} clip(s) in {}: {}{}", clips.len(), crate::edits::clips_dir().display(), lines.join("; "), if found.is_empty() { String::new() } else { format!(". {found}") })
}

const CLIPS_SEEN_KEY: &str = "dream_clips_seen";
const VIDEO_LOOP_SEEN_KEY: &str = "dream_video_loop_seen_v2";

/// A loop that asks for a video, reel, short or clip, recorded since the
/// last pass, while the Clips folder holds clips not cut yet: a loop
/// plus clips.
fn video_loop_added(storage: &Storage, last_pass: i64) -> bool {
    // Against the loops already answered, not the last pass: a loop added
    // minutes before a pass that could not take it still counts once.
    let _ = last_pass;
    let seen: i64 = storage.get_string_setting(VIDEO_LOOP_SEEN_KEY, "0").parse().unwrap_or(0);
    let since = seen;
    let newest_loop = storage
        .list_tasks()
        .into_iter()
        .filter(|t| t.status == "open" && t.kind == "task" && t.created_at > since)
        .filter(|t| {
            let d = t.description.to_lowercase();
            ["video", "reel", "short", "clip", "youtube", "tiktok"].iter().any(|w| d.contains(w))
        })
        .map(|t| t.created_at)
        .max();
    let Some(_at) = newest_loop else { return false };
    let used: i64 = storage.get_string_setting(CLIPS_USED_KEY, "0").parse().unwrap_or(0);
    clips_in_folder().iter().any(|c| c.1 > used) || crate::recordings::any_new(storage)
}

/// A pass has run: the clips and the video loops it could see are seen.
fn mark_triggers_seen(storage: &Storage, now: i64) {
    if let Some(c) = clips_in_folder().first() {
        storage.set_string_setting(CLIPS_SEEN_KEY, &c.1.to_string());
    }
    storage.set_string_setting(VIDEO_LOOP_SEEN_KEY, &now.to_string());
    crate::recordings::mark_seen(storage);
}
const CLIPS_USED_KEY: &str = "dream_clips_used";

/// New clips in the folder since the last look: the trigger that starts a
/// pass without waiting for the night (triggered, not asked).
fn clips_changed(storage: &Storage) -> bool {
    let newest = clips_in_folder().first().map(|c| c.1).unwrap_or(0);
    let seen: i64 = storage.get_string_setting(CLIPS_SEEN_KEY, "0").parse().unwrap_or(0);
    // Give a drop of several files a minute to finish. What was seen is
    // written when a pass finishes (`mark_triggers_seen`), so a pass cut
    // short by a restart (2026-11-11) does not swallow the trigger.
    newest > seen && newest + 60_000 < crate::jobs::now_ms()
}

/// Agents given a job in the pass under way: one job each.
static BUSY_THIS_PASS: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

pub(crate) fn agent_for_kind(kind: &str) -> (&'static str, &'static str) {
    match kind {
        "code" => ("Code Helper", "Makes code changes in your allowed project folders with Claude Code or Codex, each on its own branch, and leaves them for you to push."),
        "docs" => ("Docs Maker", "Makes documents and slides in your Google Drive from your loops and memory, and leaves them for you to share."),
        "reply" => ("Inbox Helper", "Drafts replies in your voice and leaves them as drafts for you to send."),
        "video" => ("Reels Editor", "Cuts your clips into videos in Instagram's Edits app, the way you make them, one cut per platform, and shows you the frames before anything is exported."),
        "forms" => ("Form Filler", "Fills in forms and applications on websites in its own browser from your loops and memory, and stops before submitting so you can look first."),
        _ => ("Research Helper", "Looks things up for your loops and writes a short report with its sources."),
    }
}

/// Who takes a loop when no agent of its kind exists and the plan has no
/// room to make one.
#[derive(Debug, PartialEq)]
pub(crate) enum AtLimit {
    /// An idle agent whose own brief is for this kind of work.
    Fits(crate::agents::Agent),
    /// Nobody is for it: the default agent takes it.
    Jelly(crate::agents::Agent),
    /// The default agent is on another job: this one waits for it.
    JellyBusy(String),
    /// An account without a default agent yet (an older server).
    Nobody,
}

/// `fits`: the idle agent the model read as right for the job, if any.
/// `chief`: the default agent. A task is never left with an unrelated
/// agent, and with a default agent it is never left with nobody. Pure.
pub(crate) fn at_limit(fits: Option<crate::agents::Agent>, chief: Option<&crate::agents::Agent>, busy_now: &[String]) -> AtLimit {
    match (fits, chief) {
        (Some(a), _) => AtLimit::Fits(a),
        (None, Some(c)) if c.state == "idle" && !busy_now.contains(&c.id) => AtLimit::Jelly(c.clone()),
        (None, Some(c)) => AtLimit::JellyBusy(c.name.clone()),
        (None, None) => AtLimit::Nobody,
    }
}

/// A video loop with no clips of its own anywhere yet: it waits.
const NO_CLIPS_FOR_IT: &str = "No clips for this video are here yet: nothing in Clips or on this computer is about it. It waits for them.";

/// Why an agent Jelly picked by its brief has the task: the Dream page's Why line.
pub(crate) const FITS_WHY: &str = "Its brief is for this kind of work and it is free now.";

/// What the default agent is told with a task no agent is for.
const FOR_JELLY: &str = " None of my agents is for this kind of work and my plan has no room for a new one, so it is yours: do it yourself, or give it to the right agent.";

/// The plan's say on agents now: included, and tasks left (None: no meter).
fn agent_room() -> (bool, Option<(i64, i64)>) {
    let Some(p) = crate::signin::plan_status_now() else { return (true, None) };
    let included = p.agents_included != Some(false);
    let left = p.agents.as_ref().and_then(|a| Some((a.used, a.allowed?)));
    (included, left)
}

/// Gives one loop to an agent: the named one when it is theirs, else the
/// kind's own, made when missing. Returns (agent id, agent name).
fn hand_to_agent(app: &AppHandle, task: &crate::storage::Task, v: &Verdict, agents: &[crate::agents::Agent]) -> Result<(String, String, bool), String> {
    // No account: the same hand-over, to the agents on this computer
    // (agents.rs sends to `local_agents.rs`), on the person's own AI
    // (owner, 2026-12-10: "Why to design when u can keep it exactly like
    // main app?").
    let kind = v.kind.clone().unwrap_or_default();
    let named = v.agent.as_deref().and_then(|n| agents.iter().find(|a| a.name.eq_ignore_ascii_case(n.trim())));
    let (default_name, brief) = agent_for_kind(&kind);
    let existing = named.or_else(|| agents.iter().find(|a| a.name == default_name)).cloned();
    // One agent per loop: a loop another agent is busy with stays with it.
    let storage = app.state::<Storage>();
    let busy_now = BUSY_THIS_PASS.lock().unwrap().clone();
    if let Some(name) = crate::loop_owner::held_by_other(&storage, &task.id, existing.as_ref().map(|a| a.id.as_str()), agents, &busy_now) {
        return Err(format!("{name}{}", crate::loop_owner::HELD));
    }
    // An agent already on a job is not given another (2026-11-11: two
    // video loops in one pass went to Reels Editor and the second
    // "switched" the job in Edits mid-cut).
    if let Some(a) = &existing {
        if a.state != "idle" || BUSY_THIS_PASS.lock().unwrap().contains(&a.id) {
            return Err(format!("{} is busy with another job; this one waits for the next pass", a.name));
        }
    }
    let new = existing.is_none();
    // Jelly chose the agent (not the loop's kind, not the person): kept for the Dream page.
    let mut given_why: Option<&'static str> = None;
    let mut for_jelly = "";
    let agent = match existing {
        Some(a) => a,
        None => {
            let tint = crate::agents::tint_for(agents.len());
            match crate::rt::block_on(crate::agents::agent_create(app.clone(), default_name.to_string(), tint, brief.to_string(), true, true, false, true)) {
                Ok(a) => a,
                // At the plan's number of agents (2026-11-11: twelve, and a
                // video loop had nowhere to go): an idle agent Dream made
                // before takes the job rather than nothing happening.
                Err(e) if e.contains("up to") || e.contains("too_many") => {
                    // Only an agent whose own brief is for this kind of work
                    // takes it, read by the model, as Ask Jelly's hand-over
                    // already does ("the job never goes to an unrelated
                    // agent"). The first idle one took it before, so a
                    // listing to fill in on a website went to Code Helper
                    // while App Growth, which knows that site, sat idle.
                    let job = format!("{} {}", task.description, v.instruction.as_deref().unwrap_or(""));
                    // The default agent is not one of them: it takes what
                    // nobody is for, as chief of staff for the others.
                    let default_id = crate::agents::default_agent_id();
                    let chief = crate::agents::default_of(agents, default_id.as_deref());
                    let busy = BUSY_THIS_PASS.lock().unwrap().clone();
                    let idle = agents.iter().filter(|a| a.state == "idle" && !busy.contains(&a.id) && chief.map_or(true, |c| c.id != a.id)).find(|a| crate::agents::job_fits(a, &job, "").is_some_and(|(fits, _)| fits)).cloned();
                    match at_limit(idle, chief, &busy) {
                        AtLimit::Fits(a) => {
                            println!("[dream] at the plan's number of agents: {} takes \"{}\"", a.name, task.description);
                            given_why = Some(FITS_WHY);
                            a
                        }
                        AtLimit::Jelly(c) => {
                            println!("[dream] at the plan's number of agents, and no idle agent is for this: {} takes \"{}\"", c.name, task.description);
                            for_jelly = FOR_JELLY;
                            c
                        }
                        AtLimit::JellyBusy(name) => return Err(format!("{name} is busy with another job; this one waits for the next pass")),
                        AtLimit::Nobody => {
                            println!("[dream] at the plan's number of agents, and no idle agent is for this: \"{}\" ({e})", task.description);
                            return Err("None of your agents is for this kind of work, and your plan's agents are all made. Choose who does it under Who does it, or remove an agent you no longer use.".into());
                        }
                    }
                }
                Err(e) => return Err(e),
            }
        }
    };
    let folder = v.folder.as_deref().map(|f| format!(" Work in the folder {f}.")).unwrap_or_default();
    // A video job: cut in Edits from the Clips folder, one cut
    // per platform, the frames shown and the yes waited for; the clips
    // count as used so a later pass does not cut them again. Clips that
    // turn out to be about something else are left uncut.
    let video = if kind == "video" {
        // No uncut clips in Clips: the loop's recordings are found on this
        // computer and copied in first (owner, 2026-12-19: Jelly finds the
        // relevant recordings itself; nobody tells it where they are).
        // The one set of clips this loop is about, picked by the model
        // from Clips and from recordings elsewhere; nothing fits, the loop
        // waits (owner, 2026-12-19: an agent cut a loop from new clips
        // that were about something else).
        let used: i64 = storage.get_string_setting(CLIPS_USED_KEY, "0").parse().unwrap_or(0);
        let Some(b) = crate::recordings::pick_for_loop(&storage, &format!("{} {}", task.description, v.instruction.as_deref().unwrap_or("")), task.created_at, used) else {
            return Err(NO_CLIPS_FOR_IT.into());
        };
        let from = if b.folder.is_empty() {
            " Edit it in Edits from the loose clips at the top of my Clips folder, and only those: the folders in Clips are for other videos, leave them alone.".to_string()
        } else {
            format!(" Edit it in Edits from the folder \"{}\" in my Clips folder ({} file(s)), and only from it: the other clips in Clips are for other videos, leave them alone.", b.folder, b.files)
        };
        format!("{from} Read the clips first: if they are not about this, cut nothing and tell me in one line that you found no clips for it. Make one cut per platform named, each in that platform's shape and length (reframe with autoReframe or setAspectRatio and setCrop where the clip's shape differs), show me the frames of every cut with a reply and a picture, then ask once with the choices: Yes, export all; one Change per platform. Export nothing before my yes.")
    } else {
        String::new()
    };
    let text = format!(
        "{}{folder}{video}{for_jelly}\n\nThis is for my open loop \"{}\" (Dream, while I'm away). Do it fully now and leave the result for me to approve: never send, post, push, merge or pay. When it's done, say in one line what you made.",
        v.instruction.clone().unwrap_or_else(|| task.description.clone()),
        task.description
    );
    // With the loop's context pack: its source, their words, the people,
    // how they like it done, earlier attempts.
    crate::rt::block_on(crate::agents::agent_send_for_loop(app.clone(), agent.id.clone(), text, task.id.clone()))?;
    BUSY_THIS_PASS.lock().unwrap().push(agent.id.clone());
    crate::loop_owner::claim(&storage, &task.id, &agent.id, &agent.name);
    if let Some(why) = given_why {
        let by = crate::agents::default_of(agents, crate::agents::default_agent_id().as_deref()).map(|c| c.name.clone()).unwrap_or_else(|| "Jelly".into());
        crate::loop_owner::note_given(&storage, &task.id, crate::loop_owner::Given { agent_id: agent.id.clone(), by, why: why.into(), at: crate::jobs::now_ms(), from_at: 0 });
    }
    // The clips count as cut only once an agent has the job (2026-11-11: a
    // hand-off that failed at the agent cap had marked them used, and the
    // next pass skipped the reel for it).
    if kind == "video" {
        app.state::<Storage>().set_string_setting(CLIPS_USED_KEY, &crate::jobs::now_ms().to_string());
    }
    Ok((agent.id, agent.name, new))
}

/// A reply drafted without an agent (a plan with no agents): the loop's own
/// help, as the Open Loops pane makes it.
fn draft_without_agent(app: &AppHandle, task: &crate::storage::Task) -> Option<String> {
    let help = crate::task_help::help_with(&app.state::<Storage>(), &app.state::<VectorStore>(), &task.id).ok()?;
    let v = serde_json::to_value(&help).ok()?;
    let first = v.get("drafts")?.as_array()?.first()?;
    let text = first.get("text").or_else(|| first.get("body")).and_then(|t| t.as_str())?.trim().to_string();
    (!text.is_empty()).then(|| text.chars().take(240).collect())
}

fn run_pass(app: &AppHandle, only_video: bool) -> Result<usize, String> {
    let storage = app.state::<Storage>();
    let s = settings(&storage);
    let now = crate::jobs::now_ms();
    // An early look is not the usual pass: that one still runs in its hour.
    if !only_video {
        storage.set_string_setting(LAST_PASS_KEY, &now.to_string());
    }
    // Kept for as long as the loop is open (2026-11-20: the mark ran out
    // after 14 days and a change merged weeks before was handed to an
    // agent again). A closed loop's mark goes.
    let mut done = handled(&storage);
    done.retain(|id, _| storage.get_task(id).is_some_and(|t| t.status == "open" || t.status == "snoozed"));
    let (loops, unwanted) = loops_to_judge(&storage, &done, now);
    progress(app, |p| p.loops = loops.len());
    let mut out = Report { started_at: now, looked: loops.len(), folders: folder_prints(&storage), ..Default::default() };
    if unwanted > 0 {
        note(&storage, &mut out, format!("Left {unwanted} loop{} alone that you said needed no agent.", if unwanted == 1 { "" } else { "s" }));
    }
    if loops.is_empty() {
        // Still a report: "I looked, and there was nothing new for me".
        out.ended_at = crate::jobs::now_ms();
        note(&storage, &mut out, "No new tasks to look at.".into());
        return Ok(0);
    }
    note(&storage, &mut out, format!("Read {} task{}, with your recent chats and your agents' work.", loops.len(), if loops.len() == 1 { "" } else { "s" }));
    if only_video {
        note(&storage, &mut out, "This is an early look for video work only. Everything else waits for my usual pass.".into());
    }
    let agents = crate::rt::block_on(crate::agents::agents_list(app.clone())).unwrap_or_default();
    progress(app, |p| p.stage = "deciding".into());
    let raw = crate::openai::generate_json(DREAM_SYSTEM, &record(&storage, &loops, &agents, &s.kinds, now), "dream_judge").map_err(|e| e.0)?;
    let verdicts = parse_verdicts(&raw);
    println!("[dream] judged {} loop(s); {}", verdicts.len(), clips_line(&storage));
    let (included, room) = agent_room();
    let mut left_tasks = room.map(|(used, allowed)| (allowed - used).max(0));
    let taking = verdicts.iter().filter(|v| taken(v, &s.kinds, only_video)).count().min(s.max as usize);
    let leaving = verdicts.iter().filter(|v| leaves(v)).count();
    note(&storage, &mut out, match taking {
        0 => format!("Found none I could finish by myself; {leaving} already being done or waiting on you."),
        n => format!("Picked {n} I can finish by myself; left {leaving} alone."),
    });
    progress(app, |p| {
        p.stage = "handing".into();
        p.total = taking;
    });
    let title_of = |id: &str| loops.iter().find(|t| t.id == id).map(|t| t.description.clone()).unwrap_or_default();
    let mut started = 0usize;
    for v in &verdicts {
        let Some(task) = loops.iter().find(|t| t.id == v.id) else { continue };
        let why = v.why.clone().unwrap_or_default();
        // Every verdict in the log (2026-11-11: a video loop was left and
        // the panel alone said why).
        println!("[dream] \"{}\" -> {}{}: {}", task.description.chars().take(60).collect::<String>(), v.verdict, v.kind.as_deref().map(|k| format!(" ({k})")).unwrap_or_default(), why.chars().take(160).collect::<String>());
        // An early look takes on video only; what else
        // Jelly could do is said, and waits.
        if only_video && !taken(v, &s.kinds, true) && taken(v, &s.kinds, false) {
            out.left.push(Left { task_id: task.id.clone(), title: task.description.clone(), reason: "ready".into(), why: "This waits for my usual pass.".into(), chat_id: None });
            continue;
        }
        // A code loop with no coding tool ready: left, with the way to set
        // one up, not handed to an agent that can't run it.
        if v.verdict == "do" && v.kind.as_deref() == Some("code") {
            if let Some(not) = crate::coding_setup::not_ready(&storage) {
                note(&storage, &mut out, format!("Left “{}” alone: {not}", task.description));
                out.left.push(Left { task_id: task.id.clone(), title: task.description.clone(), reason: "needs_setup".into(), why: format!("{not} Set it up and I'll do this in my next pass. It takes a minute, and nothing runs until you say."), chat_id: None });
                continue;
            }
            // About to go to an agent: the folder is read first, and work
            // already there is left.
            if taken(v, &s.kinds, only_video) && started < s.max as usize && included && left_tasks != Some(0) {
                match code_already_there(&storage, task, v) {
                    Ok(None) => {}
                    Ok(Some(There { done: committed, why })) => {
                        println!("[dream] \"{}\" not started: {why}", task.description.chars().take(60).collect::<String>());
                        note(&storage, &mut out, format!("Left “{}” alone: {why}", task.description));
                        // A commit already made it: the answer is kept, so
                        // no later pass asks again and gets another one.
                        if committed {
                            done.insert(task.id.clone(), now);
                            storage.set_string_setting(HANDLED_KEY, &serde_json::to_string(&done).unwrap_or_default());
                        }
                        out.left.push(Left { task_id: task.id.clone(), title: task.description.clone(), reason: if committed { "done" } else { "doing" }.into(), why, chat_id: None });
                        continue;
                    }
                    Err(e) => {
                        println!("[dream] could not read the folder for \"{}\": {e}", task.description.chars().take(60).collect::<String>());
                        note(&storage, &mut out, format!("Left “{}” for my next pass: I couldn’t look at your folder for work already there.", task.description));
                        out.left.push(Left { task_id: task.id.clone(), title: task.description.clone(), reason: "ready".into(), why: "I couldn’t look at your folder for work already there, so this waits for my next pass.".into(), chat_id: None });
                        continue;
                    }
                }
            }
        }
        match v.verdict.as_str() {
            "do" if taken(v, &s.kinds, only_video) && started < s.max as usize => {
                let kind = v.kind.clone().unwrap_or_default();
                let what = v.what.clone().unwrap_or_else(|| task.description.clone());
                progress(app, |p| p.current = Some(task.description.clone()));
                let mut made = Made { task_id: task.id.clone(), title: task.description.clone(), kind: kind.clone(), state: String::new(), agent_id: None, agent_name: None, what, at: crate::jobs::now_ms() };
                if !included {
                    if kind == "reply" {
                        if let Some(draft) = draft_without_agent(app, task) {
                            made.state = "drafted".into();
                            made.what = draft;
                            note(&storage, &mut out, format!("Drafted a reply for “{}”, without an agent.", task.description));
                        } else {
                            made.state = "needs_plan".into();
                        }
                    } else {
                        made.state = "needs_plan".into();
                    }
                    if made.state == "needs_plan" {
                        note(&storage, &mut out, format!("“{}” needs an agent, and agents come with Plus and Pro.", task.description));
                    }
                    out.plan_note = Some(PlanNote { kind: "no_agents".into(), used: None, allowed: None });
                } else if left_tasks == Some(0) {
                    made.state = "waiting_tasks".into();
                    note(&storage, &mut out, format!("“{}” waits: this month’s agent tasks are used.", task.description));
                    out.plan_note = Some(PlanNote { kind: "limit".into(), used: room.map(|r| r.0), allowed: room.map(|r| r.1) });
                } else {
                    match hand_to_agent(app, task, v, &agents) {
                        Ok((id, name, new)) => {
                            note(&storage, &mut out, if new { format!("Made a new agent, {name}, and gave it “{}”.", task.description) } else { format!("Gave “{}” to {name}.", task.description) });
                            made.state = "started".into();
                            made.agent_id = Some(id);
                            made.agent_name = Some(name);
                            done.insert(task.id.clone(), now);
                            // Kept at once, not at the end: a pass cut short
                            // (the app quit or restarted) must not give the
                            // same loop to an agent again next time (live
                            // 2026-10-29).
                            storage.set_string_setting(HANDLED_KEY, &serde_json::to_string(&done).unwrap_or_default());
                            started += 1;
                            if let Some(l) = left_tasks.as_mut() {
                                *l -= 1;
                            }
                        }
                        // Another agent is busy with it: left with it, said plainly.
                        Err(e) if e.ends_with(crate::loop_owner::HELD) => {
                            println!("[dream] \"{}\" left: {e}", task.description);
                            out.left.push(Left { task_id: task.id.clone(), title: task.description.clone(), reason: "agent".into(), why: e, chat_id: None });
                            continue;
                        }
                        Err(e) => {
                            println!("[dream] could not hand \"{}\" to an agent: {e}", task.description);
                            note(&storage, &mut out, format!("Couldn’t give “{}” to an agent this time.", task.description));
                            continue;
                        }
                    }
                }
                // A cut on its way goes on Home's "Jelly got these ready"
                // too; Review opens the agent, where the frames
                // and the yes live.
                if made.kind == "video" && made.state == "started" {
                    if let Some(agent_id) = made.agent_id.as_deref() {
                        // chat_id carries the agent: Review opens it.
                        let _ = storage.insert_ready(
                            &crate::storage::NewReady { kind: "video", ref_key: &format!("video:{}", task.id), title: &format!("A cut for “{}”", task.description), why: &made.what, source: "edits", contact: None, chat_id: Some(agent_id), action: None, quotes: &[] },
                            crate::jobs::now_ms(),
                        );
                    }
                }
                let code_handed = made.kind == "code" && made.state == "started";
                out.made.push(made);
                // The report so far, so the panel shows what an agent has
                // even if the pass stops before the end.
                save_report(&storage, &out);
                // The repository it works in, on the Dream page.
                if code_handed {
                    crate::dream_work::add_repo(&storage, &crate::dream_work::run_id(out.started_at), &task.id, v.folder.as_deref(), crate::jobs::now_ms());
                }
                progress(app, |p| p.done += 1);
            }
            _ if leaves(v) => {
                let why = match v.verdict.as_str() {
                    _ if !why.is_empty() => why,
                    "depends" => format!("It depends on \"{}\".", title_of(v.depends_on.as_deref().unwrap_or(""))),
                    "no_agent_needed" => "There is nothing for an agent to make for this now.".into(),
                    "skip" => "This is something only you can do.".into(),
                    _ => why,
                };
                note(&storage, &mut out, format!("Left “{}” alone: {}", task.description, if why.is_empty() { "it needs your say." } else { why.as_str() }));
                out.left.push(Left { task_id: task.id.clone(), title: task.description.clone(), reason: v.verdict.clone(), why, chat_id: v.chat_id.clone().filter(|_| v.verdict == "chat") });
            }
            _ => {}
        }
    }
    out.ended_at = crate::jobs::now_ms();
    storage.set_string_setting(HANDLED_KEY, &serde_json::to_string(&done).unwrap_or_default());
    note(&storage, &mut out, "Done. Nothing was sent, pushed or paid.".into());
    Ok(started)
}

// ---- commands ----------------------------------------------------------------------------------------

#[tauri::command(async)]
pub fn dream_settings_get(storage: State<'_, Storage>) -> DreamSettings {
    settings(&storage)
}

#[tauri::command(async)]
pub fn dream_settings_set(storage: State<'_, Storage>, settings: DreamSettings) -> DreamSettings {
    let mut s = settings;
    s.max = s.max.clamp(1, 20);
    if !["overnight", "idle", "any", "manual"].contains(&s.when.as_str()) {
        s.when = "overnight".into();
    }
    storage.set_string_setting(SETTINGS_KEY, &serde_json::to_string(&s).unwrap_or_default());
    let last: i64 = storage.get_string_setting(LAST_PASS_KEY, "0").parse().unwrap_or(0);
    hold_awake(wants_awake(&s, last, crate::jobs::now_ms(), RUNNING.load(Ordering::SeqCst)));
    s
}

/// The Dream panel's report, each agent's latest line beside its loop.
#[derive(Serialize)]
pub struct ReportView {
    pub report: Report,
    pub running: bool,
    pub progress: Option<Progress>,
    pub agents: HashMap<String, (String, Option<String>)>,
    pub settings: DreamSettings,
}

#[tauri::command(async)]
pub fn dream_report(app: AppHandle) -> ReportView {
    let storage = app.state::<Storage>();
    let mut r = report(&storage);
    // A loop closed since the dream leaves the view (one sat in Latest
    // after it was marked done).
    let open = |id: &str| storage.get_task(id).is_some_and(|t| t.status == "open" || t.status == "snoozed");
    r.made.retain(|m| open(&m.task_id));
    r.left.retain(|l| open(&l.task_id));
    let settings = settings(&app.state::<Storage>());
    let agents = agent_lines(&app);
    // A code loop whose agent started no job, or whose job stopped, is not
    // "ready for your OK": it moves to what was left, where "Do it now" is.
    let jobs = CODE_JOBS.lock().unwrap().clone();
    let mut empty = Vec::new();
    r.made.retain(|m| {
        let Some(id) = m.agent_id.as_deref() else { return true };
        match nothing_made(m, agents.get(id).map(|a| a.0.as_str()), jobs.get(id), crate::coding::job_for_loop(&m.task_id, &m.title, m.at)) {
            Some(why) => {
                empty.push(Left { task_id: m.task_id.clone(), title: m.title.clone(), reason: "ready".into(), why, chat_id: None });
                false
            }
            None => true,
        }
    });
    r.left.extend(empty);
    ReportView { report: r, running: RUNNING.load(Ordering::SeqCst), progress: PROGRESS.lock().unwrap().clone(), agents, settings }
}

/// An agent's newest coding job as the server has it: when it last moved,
/// its state and what it is for. None: it has no job.
type JobSeen = Option<(i64, String, String)>;

/// By agent id, for the agents the latest report gave code loops; fetched
/// with the agents' lines.
static CODE_JOBS: std::sync::LazyLock<std::sync::Mutex<HashMap<String, JobSeen>>> = std::sync::LazyLock::new(|| std::sync::Mutex::new(HashMap::new()));

/// Why a code loop Dream handed over has nothing to approve, or None when
/// it has or it cannot be told yet (2026-11-20: a loop sat under
/// "Ready for your OK" with "done" when its agent had started no job).
/// A job is this loop's when its task carries the loop's title, as every
/// hand-over does; `on_this_mac`: a job for it ran here since the hand-over
/// (the server shows only the agent's newest). Pure, for the tests.
fn nothing_made(m: &Made, agent_state: Option<&str>, job: Option<&JobSeen>, on_this_mac: bool) -> Option<String> {
    if m.kind != "code" || m.state != "started" || agent_state != Some("idle") {
        return None;
    }
    let name = m.agent_name.as_deref().unwrap_or("The agent");
    let title = m.title.trim().to_lowercase();
    match job? {
        Some((moved, state, task)) if *moved >= m.at && !title.is_empty() && task.to_lowercase().contains(&title) => (state == "failed").then(|| "The coding job stopped before it finished, so there is nothing to approve.".to_string()),
        _ if on_this_mac => None,
        _ => Some(format!("{name} started no coding job for this, so nothing was made.")),
    }
}

type AgentLines = HashMap<String, (String, Option<String>)>;

/// Each agent's state and latest line as last fetched. The panel opens on
/// these at once and the server is asked in the background (it used to
/// wait on the agents list from the server every time it opened).
static AGENT_LINES: std::sync::Mutex<Option<(std::time::Instant, AgentLines)>> = std::sync::Mutex::new(None);
static FETCHING_LINES: AtomicBool = AtomicBool::new(false);
const LINES_FRESH: std::time::Duration = std::time::Duration::from_secs(20);

/// The kept lines; a stale or missing copy is fetched again, and the panel
/// is told to look again only when something changed.
fn agent_lines(app: &AppHandle) -> AgentLines {
    let (lines, fresh) = match &*AGENT_LINES.lock().unwrap() {
        Some((at, m)) => (m.clone(), at.elapsed() < LINES_FRESH),
        None => (HashMap::new(), false),
    };
    if !fresh && !FETCHING_LINES.swap(true, Ordering::SeqCst) {
        let app = app.clone();
        tauri::async_runtime::spawn(async move {
            if let Ok(list) = crate::agents::agents_list(app.clone()).await {
                let next: AgentLines = list.into_iter().map(|a| (a.id.clone(), (a.state.clone(), a.last_line.clone()))).collect();
                // The newest coding job of each agent the report gave a code
                // loop, so a hand-over that made nothing is not shown as made.
                let mut ids: Vec<String> = report(&app.state::<Storage>()).made.iter().filter(|m| m.kind == "code" && m.state == "started").filter_map(|m| m.agent_id.clone()).collect();
                ids.sort();
                ids.dedup();
                let mut jobs_changed = false;
                for id in ids {
                    let Ok(v) = crate::coding::agent_code(id.clone()).await else { continue };
                    let seen: JobSeen = v.get("job").filter(|j| !j.is_null()).map(|j| {
                        let moved = j.get("updated_at").and_then(|t| t.as_str()).and_then(|t| chrono::DateTime::parse_from_rfc3339(t).ok()).map(|t| t.timestamp_millis()).unwrap_or(0);
                        let s = |k: &str| j.get(k).and_then(|s| s.as_str()).unwrap_or("").to_string();
                        (moved, s("state"), s("task"))
                    });
                    jobs_changed |= CODE_JOBS.lock().unwrap().insert(id, seen.clone()) != Some(seen);
                }
                let changed = jobs_changed | {
                    let mut kept = AGENT_LINES.lock().unwrap();
                    let changed = kept.as_ref().map_or(true, |(_, m)| *m != next);
                    *kept = Some((std::time::Instant::now(), next));
                    changed
                };
                if changed {
                    let _ = app.emit("dream-changed", ());
                }
            }
            FETCHING_LINES.store(false, Ordering::SeqCst);
        });
    }
    lines
}

/// A coding job started or ended: the next look fetches the lines again.
pub fn agent_lines_changed() {
    if let (Some((at, _)), Some(old)) = (AGENT_LINES.lock().unwrap().as_mut(), std::time::Instant::now().checked_sub(LINES_FRESH)) {
        *at = old;
    }
}

/// What Jelly already made for one open loop, for the loop's own screen
/// (2026-11-17: Dream had cut the video and the loop still showed
/// nothing; the work showed only in the Dream panel).
/// Any kind of job, from the latest pass or an earlier one.
#[derive(serde::Serialize, Clone, Debug, PartialEq)]
pub struct LoopWork {
    pub kind: String,
    pub state: String,
    pub agent_id: Option<String>,
    pub agent_name: Option<String>,
    /// What was asked or made, in Jelly's words.
    pub what: String,
    pub at: i64,
    /// The agent now: "working", "waiting", "paused" or "idle".
    pub agent_state: Option<String>,
    /// The agent's latest line: what it says it made.
    pub last_line: Option<String>,
}

/// The newest thing made for this loop across the latest pass and the
/// history. Pure, for the tests.
pub(crate) fn made_for(latest: &Report, earlier: &[Report], task_id: &str) -> Option<Made> {
    std::iter::once(latest)
        .chain(earlier.iter())
        .flat_map(|r| r.made.iter())
        .filter(|m| m.task_id == task_id && (m.state == "started" || m.state == "drafted"))
        .max_by_key(|m| m.at)
        .cloned()
}

/// How long after Dream handed a video over an export still counts as that
/// video: a reel is cut, looked at and exported within days.
const VIDEO_EXPORT_WITHIN_MS: i64 = 14 * 86_400_000;

/// The open video loop an export could be for: the newest one Dream gave an
/// agent, within the window. Pure, for the tests.
fn video_loop_for_export(latest: &Report, earlier: &[Report], now: i64, open: impl Fn(&str) -> bool) -> Option<Made> {
    std::iter::once(latest)
        .chain(earlier.iter())
        .flat_map(|r| r.made.iter())
        .filter(|m| m.kind == "video" && m.state == "started" && now - m.at <= VIDEO_EXPORT_WITHIN_MS && open(&m.task_id))
        .max_by_key(|m| m.at)
        .cloned()
}

/// The finished export's file, from Edits' answer to exportStatus: only
/// when it says the export is complete.
pub fn finished_export(tool: &str, answer: &str) -> Option<String> {
    if tool != "exportStatus" {
        return None;
    }
    let outer: serde_json::Value = serde_json::from_str(answer).ok()?;
    if outer.get("is_error").and_then(|e| e.as_bool()).unwrap_or(false) {
        return None;
    }
    let inner: serde_json::Value = serde_json::from_str(outer.get("text")?.as_str()?).ok()?;
    if inner.get("state").and_then(|s| s.as_str()) != Some("complete") {
        return None;
    }
    inner.get("outputPath").and_then(|p| p.as_str()).map(str::to_string).filter(|p| !p.trim().is_empty())
}

const EXPORT_SYSTEM: &str = crate::named_prompt!("dream.export_system", "A person's assistant edited a video for one of their open loops, and the person \
approved the export. Decide whether the exported file is the video that loop asks for, from the loop's words, what \
the assistant set out to make, and the file's name. A different video (another topic, another product) is not it. \
Respond with JSON only: {\"same\": true|false}");

/// A video the person approved was exported: the loop it was cut for is
/// done, and closes with the file as its evidence: an export is the
/// surest sign there is. A model says whether the file is that
/// loop's video; when it can't be asked, the loop stays open. Off the
/// agent's socket: the answer to the agent never waits on this.
pub fn video_exported(app: &AppHandle, path: String) {
    static LAST: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);
    {
        // exportStatus is asked several times; one export closes once.
        let mut last = LAST.lock().unwrap();
        if last.as_deref() == Some(path.as_str()) {
            return;
        }
        *last = Some(path.clone());
    }
    let app = app.clone();
    std::thread::spawn(move || {
        let storage = app.state::<Storage>();
        let open = |id: &str| storage.get_task(id).is_some_and(|t| t.status == "open" || t.status == "snoozed");
        let Some(made) = video_loop_for_export(&report(&storage), &history(&storage), crate::jobs::now_ms(), open) else { return };
        let file = std::path::Path::new(&path).file_name().map(|f| f.to_string_lossy().to_string()).unwrap_or_else(|| path.clone());
        let prompt = format!("THE LOOP: {}\nWHAT THE ASSISTANT SET OUT TO MAKE: {}\nTHE EXPORTED FILE: {file}", made.title, made.what);
        let same = crate::openai::generate_json(EXPORT_SYSTEM, &prompt, "dream_judge")
            .ok()
            .and_then(|raw| serde_json::from_str::<serde_json::Value>(raw.get(raw.find('{')?..=raw.rfind('}')?)?).ok())
            .and_then(|v| v.get("same").and_then(|s| s.as_bool()));
        if same != Some(true) {
            println!("[dream] export {file:?} not taken as the video for {:?} ({same:?})", made.title);
            return;
        }
        if storage.mark_task_auto_completed(&made.task_id, &format!("Exported: {file}"), Some("The video for this loop was exported after you approved it.")) {
            println!("[dream] closed {:?}: its video was exported ({file})", made.title);
            let _ = app.emit("tasks-changed", ());
            let _ = app.emit("dream-changed", ());
        }
    });
}

#[tauri::command(async)]
pub fn dream_work_for(app: AppHandle, task_id: String) -> Option<LoopWork> {
    let storage = app.state::<Storage>();
    let m = made_for(&report(&storage), &history(&storage), &task_id)?;
    let line = m.agent_id.as_ref().and_then(|id| agent_lines(&app).get(id).cloned());
    Some(LoopWork {
        kind: m.kind,
        state: m.state,
        agent_id: m.agent_id,
        agent_name: m.agent_name,
        what: m.what,
        at: m.at,
        agent_state: line.as_ref().map(|l| l.0.clone()),
        last_line: line.and_then(|l| l.1),
    })
}

#[tauri::command(async)]
pub fn dream_mark_seen(storage: State<'_, Storage>) {
    let mut r = report(&storage);
    r.seen = true;
    save_report(&storage, &r);
}

/// Every pass, newest first: the panel's History.
#[tauri::command(async)]
pub fn dream_history(storage: State<'_, Storage>) -> Vec<Report> {
    history(&storage)
}

const ASIDE_KEY: &str = "dream_set_aside";

/// When the person discarded the work on each open loop (`dismiss`).
pub(crate) fn set_aside(storage: &Storage) -> HashMap<String, i64> {
    serde_json::from_str(&storage.get_string_setting(ASIDE_KEY, "{}")).unwrap_or_default()
}

/// The person's "Discard" or "Not now" on one of the report's rows.
#[tauri::command(async)]
pub fn dream_dismiss(storage: State<'_, Storage>, task_id: String) {
    dismiss(&storage, &task_id, crate::jobs::now_ms());
}

/// Discarding what an agent made for a loop is the person saying the loop
/// needed no agent (work nobody needed wastes their
/// credits): no later pass hands it over again, and the judge reads it as
/// their taste.
///
/// A discard sets aside everything that held the loop as waiting for their
/// approval, whoever made it: Dream's hand-over (in any pass, not only the
/// last), an agent asked in a chat, a connected app's hand-in, and work
/// that "looks finished". Before, it only edited the latest pass, so a
/// connected app's hand-in said "Discarded." and stayed in the list
/// (2026-11-28). The time is kept, and `loop_owner` reads nothing older than it as
/// waiting; newer work shows again.
pub(crate) fn dismiss(storage: &Storage, task_id: &str, now: i64) {
    let mut r = report(storage);
    if r.made.iter().any(|m| m.task_id == task_id && (m.state == "started" || m.state == "drafted")) {
        mark_not_needed(storage, task_id, now);
    }
    let mut aside = set_aside(storage);
    aside.insert(task_id.to_string(), now);
    aside.retain(|id, _| storage.get_task(id).is_some_and(|t| t.status == "open" || t.status == "snoozed"));
    storage.set_string_setting(ASIDE_KEY, &serde_json::to_string(&aside).unwrap_or_default());
    crate::bot_handin::forget(storage, task_id, now);
    // Their own AI app still at work on it stops too.
    crate::local_runner::stop_quietly(task_id);
    if storage.list_task_progress().iter().any(|p| p.task_id == task_id && p.state == "looks_finished") {
        storage.progress_not_yet(task_id);
    }
    r.made.retain(|m| m.task_id != task_id);
    r.left.retain(|l| l.task_id != task_id);
    // The latest view only: the history keeps what the pass did.
    storage.set_string_setting(REPORT_KEY, &serde_json::to_string(&r).unwrap_or_default());
    // The Dream page keeps it, as discarded.
    crate::dream_work::discarded(storage, task_id, now);
}

/// They answered what the last pass asked about a loop: the pass no longer
/// holds it as waiting on their say, so syncing the pass again does not ask
/// the same question, and the Dream page's look closes.
/// True when no look of the loop still asks.
pub(crate) fn answered(storage: &Storage, task_id: &str, now: i64) -> bool {
    let mut r = report(storage);
    let had = r.left.len();
    r.left.retain(|l| !(l.task_id == task_id && crate::dream_work::left_status(&l.reason, &l.why).0 == "needs_input"));
    if r.left.len() != had {
        storage.set_string_setting(REPORT_KEY, &serde_json::to_string(&r).unwrap_or_default());
    }
    crate::dream_work::answered(storage, task_id, now)
}

/// The open loop a coding job is for: the one Dream gave this agent whose
/// title the job's instructions carry (Dream writes it into every hand-over,
/// "This is for my open loop ..."). None for a job asked for in chat.
pub fn loop_for_job(storage: &Storage, agent_id: &str, task: &str) -> Option<String> {
    let said = task.to_lowercase();
    report(storage)
        .made
        .into_iter()
        .filter(|m| m.agent_id.as_deref() == Some(agent_id) && m.kind == "code")
        .find(|m| !m.title.trim().is_empty() && said.contains(&m.title.trim().to_lowercase()))
        .map(|m| m.task_id)
}

/// A loop that turned out not to be one: off the latest Dream view too.
pub fn forget_loop(storage: &Storage, task_id: &str) {
    let mut r = report(storage);
    let before = r.made.len() + r.left.len();
    r.made.retain(|m| m.task_id != task_id);
    r.left.retain(|l| l.task_id != task_id);
    if r.made.len() + r.left.len() != before {
        storage.set_string_setting(REPORT_KEY, &serde_json::to_string(&r).unwrap_or_default());
    }
}

/// The judge's answer for loops as worded, for the developer's door
/// (dev_door.rs): nothing is started and nothing is kept.
#[cfg(debug_assertions)]
pub fn dev_judge(storage: &Storage, texts: &[String]) -> serde_json::Value {
    let now = crate::jobs::now_ms();
    let Some(like) = open_loops(storage, now).into_iter().next() else {
        return serde_json::json!({ "error": "no open loop to shape these on" });
    };
    // A loop they really have, worded the same, is judged as it is (its
    // age decides which commits the folder check reads).
    let real = open_loops(storage, now);
    let loops: Vec<crate::storage::Task> = texts
        .iter()
        .enumerate()
        .map(|(n, text)| match real.iter().find(|t| t.description.trim().eq_ignore_ascii_case(text.trim())) { Some(t) => t.clone(), None => crate::storage::Task {
            id: format!("try-{n}"),
            description: text.clone(),
            source_app_name: "Smart Jelly".into(),
            source_window_title: None,
            source_snippet: text.clone(),
            source_line: None,
            deadline_ts: None,
            deadline_label: None,
            kind: "task".into(),
            contact: None,
            created_at: now,
            ..like.clone()
        } })
        .collect();
    let all = Kinds { code: true, docs: true, replies: true, research: true, video: true, forms: true };
    match crate::openai::generate_json(DREAM_SYSTEM, &record(storage, &loops, &[], &all, now), "dream_judge") {
        Ok(raw) => serde_json::json!({
            "clips": clips_line(storage),
            "verdicts": parse_verdicts(&raw).iter().map(|v| {
                let task = loops.iter().find(|t| t.id == v.id);
                // A code "do" is checked against the folder, as a pass does.
                let there = task.filter(|_| v.verdict == "do" && v.kind.as_deref() == Some("code")).map(|t| match code_already_there(storage, t, v) {
                    Ok(None) => "start".to_string(),
                    Ok(Some(t)) => format!("left: {}", t.why),
                    Err(e) => format!("could not check: {e}"),
                });
                serde_json::json!({ "loop": task.map(|t| t.description.clone()), "verdict": v.verdict, "kind": v.kind, "why": v.why, "instruction": v.instruction, "folder": v.folder, "code_check": there })
            }).collect::<Vec<_>>(),
        }),
        Err(e) => serde_json::json!({ "error": e.0 }),
    }
}

/// A pass now (Settings › Dream: "Dream now").
#[tauri::command]
pub fn dream_run_now(app: AppHandle) -> bool {
    start_pass(app, false)
}

/// The Open Loops box: whether Jelly can do this loop, judged
/// once and kept until the loop changes.
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct LoopVerdict {
    pub can: bool,
    pub kind: Option<String>,
    pub what: Option<String>,
    pub why: Option<String>,
    pub handled: bool,
}

#[tauri::command]
pub async fn dream_loop_verdict(app: AppHandle, task_id: String) -> Result<LoopVerdict, String> {
    tauri::async_runtime::spawn_blocking(move || loop_verdict(&app.state::<Storage>(), task_id)).await.map_err(|e| e.to_string())?
}

fn loop_verdict(storage: &Storage, task_id: String) -> Result<LoopVerdict, String> {
    let cache: HashMap<String, LoopVerdict> = serde_json::from_str(&storage.get_string_setting(VERDICTS_KEY, "{}")).unwrap_or_default();
    let handled = handled(storage).contains_key(&task_id);
    if let Some(v) = cache.get(&task_id) {
        return Ok(LoopVerdict { handled, ..v.clone() });
    }
    let task = storage.get_task(&task_id).ok_or("That loop isn't here any more.")?;
    let s = settings(storage);
    let all = Kinds { code: true, docs: true, replies: true, research: true, video: true, forms: true };
    let raw = crate::openai::generate_json(DREAM_SYSTEM, &record(storage, std::slice::from_ref(&task), &[], if s.enabled { &s.kinds } else { &all }, crate::jobs::now_ms()), "dream_judge").map_err(|e| e.0)?;
    let v = parse_verdicts(&raw).into_iter().find(|v| v.id == task_id).unwrap_or_default();
    // "Jelly can do this" is not said over work already in the folder.
    let there = if v.verdict == "do" && v.kind.as_deref() == Some("code") { code_already_there(storage, &task, &v)? } else { None };
    let out = LoopVerdict { can: v.verdict == "do" && there.is_none(), kind: v.kind, what: v.what, why: there.map(|t| t.why).or(v.why), handled };
    // Re-read before writing: the call above took seconds, and another
    // loop's verdict may have landed meanwhile.
    let mut cache: HashMap<String, LoopVerdict> = serde_json::from_str(&storage.get_string_setting(VERDICTS_KEY, "{}")).unwrap_or(cache);
    if cache.len() > 300 {
        cache.clear();
    }
    cache.insert(task_id, out.clone());
    storage.set_string_setting(VERDICTS_KEY, &serde_json::to_string(&cache).unwrap_or_default());
    Ok(out)
}

/// Something Jelly offered to do that is not a loop (the morning brief's
/// offer, 2026-10-30): to the agent for its kind, within the plan; never
/// sends, posts, pushes, merges or pays. Returns the agent's name.
#[tauri::command]
pub async fn dream_start(app: AppHandle, text: String, kind: String) -> Result<String, String> {
    let text = text.trim().chars().take(4_000).collect::<String>();
    if text.is_empty() {
        return Err("Say what to do.".into());
    }
    // No account: the same, to this computer's agents (`hand_to_agent`).
    let (included, room) = tauri::async_runtime::spawn_blocking(agent_room).await.map_err(|e| e.to_string())?;
    if !included {
        return Err("Agents come with Plus and Pro.".into());
    }
    if room.is_some_and(|(used, allowed)| used >= allowed) {
        return Err("This month's agent tasks are used. They renew at the start of next month.".into());
    }
    let kind = if ["code", "docs", "reply", "research", "forms"].contains(&kind.as_str()) { kind } else { "research".to_string() };
    let agents = crate::agents::agents_list(app.clone()).await.unwrap_or_default();
    let (default_name, brief) = agent_for_kind(&kind);
    let agent = match agents.iter().find(|a| a.name == default_name) {
        Some(a) => a.clone(),
        None => match crate::agents::agent_create(app.clone(), default_name.to_string(), crate::agents::tint_for(agents.len()), brief.to_string(), true, true, false, true).await {
            Ok(a) => a,
            // No room for a new agent: the default agent takes it.
            Err(e) if e.contains("up to") || e.contains("too_many") => match crate::agents::default_of(&agents, crate::agents::default_agent_id().as_deref()) {
                Some(c) => c.clone(),
                None => return Err("Your plan's agents are all made. Remove an agent you no longer use, then try again.".into()),
            },
            Err(e) => return Err(e),
        },
    };
    let ask = format!("{text}\n\nLeave the result for me to approve: never send, post, push, merge or pay. When it's done, say in one line what you made.");
    crate::agents::agent_send(app.clone(), agent.id.clone(), ask).await?;
    Ok(agent.name)
}

/// "Make an agent for this" on one loop, whatever Dream's switch.
#[tauri::command]
pub async fn dream_make_agent_for(app: AppHandle, task_id: String) -> Result<String, String> {
    tauri::async_runtime::spawn_blocking(move || make_agent_for(&app, task_id, Chosen::default())).await.map_err(|e| e.to_string())?
}

/// Who the person picked in "Who does it": one of their agents by name, a kind of work (an IDE is a
/// code job, Edits a video job), and a line on how (which coding tool).
#[derive(Default)]
pub struct Chosen {
    pub agent: Option<String>,
    pub kind: Option<String>,
    pub note: Option<String>,
}

/// The hand-over behind "Make an agent for this" and "Who does it": the
/// judge writes the job, then the agent gets it. Blocking: call it off the
/// async runtime. Returns the agent's name.
pub fn make_agent_for(app: &AppHandle, task_id: String, chosen: Chosen) -> Result<String, String> {
    // No account: as with one, on this computer's agents (`hand_to_agent`).
    let (included, room) = agent_room();
    if !included {
        return Err("Agents come with Plus and Pro.".into());
    }
    if room.is_some_and(|(used, allowed)| used >= allowed) {
        return Err("This month's agent tasks are used. They renew at the start of next month.".into());
    }
    let app2 = app.clone();
    {
        let storage = app2.state::<Storage>();
        let task = storage.get_task(&task_id).ok_or("That loop isn't here any more.")?;
        let agents = crate::rt::block_on(crate::agents::agents_list(app2.clone())).unwrap_or_default();
        let all = Kinds { code: true, docs: true, replies: true, research: true, video: true, forms: true };
        // The person asked for this one ("Do it anyway"): the
        // judge writes the whole job even where it would have left it.
        let said = format!("{}\n\nTHE PERSON ASKED YOU TO DO THIS LOOP NOW: the verdict is \"do\", with its kind, instruction and folder, whatever you would have decided. Only if none of the kinds fit at all, \"skip\".", record(&storage, std::slice::from_ref(&task), &agents, &all, crate::jobs::now_ms()));
        let raw = crate::openai::generate_json(DREAM_SYSTEM, &said, "dream_judge").map_err(|e| e.0)?;
        let mut v = parse_verdicts(&raw).into_iter().find(|v| v.id == task_id).unwrap_or_default();
        // Someone they picked themselves takes it whatever the judge said.
        let picked = chosen.agent.is_some() || chosen.kind.is_some();
        if v.verdict == "skip" && !picked {
            return Err(v.why.filter(|w| !w.trim().is_empty()).unwrap_or_else(|| "Jelly can't do this one by itself.".into()));
        }
        if let Some(k) = chosen.kind {
            v.kind = Some(k);
        }
        if v.kind.is_none() {
            v.kind = Some("research".into());
        }
        if let Some(a) = chosen.agent {
            v.agent = Some(a);
        }
        if let Some(n) = chosen.note {
            v.instruction = Some(format!("{} {n}", v.instruction.clone().unwrap_or_else(|| task.description.clone())));
        }
        let (agent_id, name, _) = hand_to_agent(&app2, &task, &v, &agents)?;
        // Their own ask outranks an earlier "not needed".
        clear_not_needed(&storage, &task_id);
        // Left alone last night, taken on now: it moves to what was made.
        let mut r = report(&storage);
        if r.left.iter().any(|l| l.task_id == task_id) {
            r.left.retain(|l| l.task_id != task_id);
            r.made.push(Made {
                task_id: task_id.clone(),
                title: task.description.clone(),
                kind: v.kind.clone().unwrap_or_else(|| "research".into()),
                state: "started".into(),
                agent_id: Some(agent_id),
                agent_name: Some(name.clone()),
                what: v.what.clone().unwrap_or_else(|| task.description.clone()),
                at: crate::jobs::now_ms(),
            });
            storage.set_string_setting(REPORT_KEY, &serde_json::to_string(&r).unwrap_or_default());
        } else if let Some(m) = r.made.iter_mut().find(|m| m.task_id == task_id) {
            // Handed over before with nothing made: this hand-over is the one that counts.
            m.at = crate::jobs::now_ms();
            m.state = "started".into();
            m.agent_id = Some(agent_id);
            m.agent_name = Some(name.clone());
            storage.set_string_setting(REPORT_KEY, &serde_json::to_string(&r).unwrap_or_default());
        }
        // The Dream page's row for this loop in that pass becomes the hand-over.
        let now = crate::jobs::now_ms();
        crate::dream_work::sync_report(&storage, &r, now, now);
        if v.kind.as_deref() == Some("code") {
            crate::dream_work::add_repo(&storage, &crate::dream_work::run_id(r.started_at), &task_id, v.folder.as_deref(), now);
        }
        let mut done = handled(&storage);
        done.insert(task_id.clone(), crate::jobs::now_ms());
        storage.set_string_setting(HANDLED_KEY, &serde_json::to_string(&done).unwrap_or_default());
        let _ = app2.emit("agents-changed", ());
        Ok(name)
    }
}

/// Every named prompt in this file, for the registry test.
#[cfg(test)]
pub(crate) fn named_prompts() -> Vec<String> {
    vec![
        DREAM_SYSTEM.to_string(),
        CODE_CHECK_SYSTEM.to_string(),
        EXPORT_SYSTEM.to_string(),
    ]
}

#[cfg(test)]
mod tests {

    /// An approved export is the surest sign a video
    /// loop is done. Only a finished export counts, and only the newest
    /// open video loop Dream handed over, within two weeks.
    #[test]
    fn a_finished_export_points_at_the_newest_open_video_loop() {
        let done = r#"{"text":"{ \"state\" : \"complete\", \"progress\" : 1, \"ok\" : true, \"outputPath\" : \"/Users/me/Movies/Smart Jelly/Exports/Menu bar reel, Instagram.mp4\" }","is_error":false}"#;
        assert_eq!(finished_export("exportStatus", done).as_deref(), Some("/Users/me/Movies/Smart Jelly/Exports/Menu bar reel, Instagram.mp4"));
        let half = r#"{"text":"{ \"state\" : \"exporting\", \"progress\" : 0.5, \"outputPath\" : \"/x.mp4\" }","is_error":false}"#;
        assert_eq!(finished_export("exportStatus", half), None);
        assert_eq!(finished_export("export", done), None, "starting an export is not finishing one");

        const DAY: i64 = 86_400_000;
        let now = 100 * DAY;
        let made = |task: &str, kind: &str, at: i64| Made { task_id: task.into(), title: task.into(), kind: kind.into(), state: "started".into(), agent_id: Some("a1".into()), agent_name: None, what: String::new(), at };
        let latest = Report { made: vec![made("code-loop", "code", now - DAY)], ..Default::default() };
        let earlier = vec![Report { made: vec![made("old-video", "video", now - 30 * DAY), made("closed-video", "video", now - DAY), made("the-video", "video", now - 2 * DAY)], ..Default::default() }];
        let found = video_loop_for_export(&latest, &earlier, now, |id| id != "closed-video");
        assert_eq!(found.map(|m| m.task_id).as_deref(), Some("the-video"));
    }

    /// 2026-11-17: Dream cut the video for a loop and the loop showed
    /// nothing. The newest thing made for a loop is found whatever its kind
    /// and whichever pass made it; a loop only waiting on the plan is not
    /// work made.
    #[test]
    fn what_jelly_made_for_a_loop_is_found_in_any_pass() {
        let made = |task: &str, kind: &str, state: &str, at: i64| Made { task_id: task.into(), title: "Edit the video".into(), kind: kind.into(), state: state.into(), agent_id: Some("a1".into()), agent_name: Some("Reels Editor".into()), what: "Cut the menu bar reel".into(), at };
        let latest = Report { made: vec![made("other", "code", "started", 30)], ..Default::default() };
        let earlier = vec![
            Report { made: vec![made("t1", "video", "started", 20)], ..Default::default() },
            Report { made: vec![made("t1", "video", "started", 10), made("t2", "docs", "needs_plan", 5)], ..Default::default() },
        ];
        let found = made_for(&latest, &earlier, "t1").expect("the video job");
        assert_eq!((found.kind.as_str(), found.at), ("video", 20));
        assert!(made_for(&latest, &earlier, "t2").is_none(), "waiting on the plan is not work made");
        assert!(made_for(&latest, &earlier, "nobody").is_none());
    }
    use super::*;

    /// 2026-11-28: at twelve agents Dream could not make the right agent
    /// and gave a website listing to Code Helper. With no
    /// room for a new agent, the agent whose brief fits takes the loop,
    /// else Jelly; never an unrelated agent, and never nobody.
    #[test]
    fn at_the_plans_number_of_agents_a_loop_goes_to_the_agent_that_fits_or_to_jelly() {
        let agent = |id: &str, name: &str, state: &str| crate::agents::Agent { id: id.into(), name: name.into(), mark: String::new(), may_google: false, may_inbox: false, may_card: false, may_memory: false, agent_email: None, state: state.into(), last_line: None, last_at: None, created_at: String::new(), updated_at: String::new(), brief: String::new() };
        let jelly = agent("j", "Jelly", "idle");
        let growth = agent("g", "App Growth", "idle");
        assert_eq!(at_limit(Some(growth.clone()), Some(&jelly), &[]), AtLimit::Fits(growth.clone()));
        assert_eq!(at_limit(None, Some(&jelly), &[]), AtLimit::Jelly(jelly.clone()));
        // Jelly on another job, or given one a moment ago: this one waits for it.
        assert_eq!(at_limit(None, Some(&agent("j", "Jelly", "working")), &[]), AtLimit::JellyBusy("Jelly".into()));
        assert_eq!(at_limit(None, Some(&jelly), &["j".to_string()]), AtLimit::JellyBusy("Jelly".into()));
        // An account without a default agent yet keeps the plain refusal.
        assert_eq!(at_limit(None, None, &[]), AtLimit::Nobody);
        assert_eq!(at_limit(Some(growth.clone()), None, &[]), AtLimit::Fits(growth));
        for words in [FITS_WHY, FOR_JELLY] {
            assert!(!words.contains('\u{2014}') && !words.contains('\u{2013}'));
        }
    }

    #[test]
    fn a_pass_runs_only_when_the_person_chose() {
        let mut s = DreamSettings { enabled: true, ..Default::default() };
        let h = 3_600_000;
        assert!(due(&s, 0, 20 * h, 0.0, 2), "overnight, at 2 AM");
        assert!(!due(&s, 0, 20 * h, 0.0, 14), "not at 2 PM");
        assert!(!due(&s, 15 * h, 20 * h, 0.0, 2), "once a night");
        s.when = "idle".into();
        assert!(due(&s, 0, 20 * h, 1_300.0, 14));
        assert!(!due(&s, 0, 20 * h, 60.0, 14), "the person is at the Mac");
        s.when = "manual".into();
        assert!(!due(&s, 0, 20 * h, 1_300.0, 2), "only when they press Run");
        s.enabled = false;
        assert!(!due(&s, 0, 20 * h, 1_300.0, 2));
    }

    #[test]
    fn the_computer_stays_awake_only_while_dream_has_work() {
        let h = 3_600_000;
        let mut s = DreamSettings { enabled: true, ..Default::default() };
        assert!(wants_awake(&s, 0, 20 * h, false), "tonight's pass is due");
        assert!(wants_awake(&s, 20 * h, 21 * h, false), "its agents are at work");
        assert!(!wants_awake(&s, 20 * h, 28 * h, false), "done for the night");
        assert!(wants_awake(&s, 20 * h, 28 * h, true), "a pass runs");
        s.when = "manual".into();
        assert!(!wants_awake(&s, 0, 20 * h, false), "nothing until they press Run");
        s.keep_awake = false;
        assert!(!wants_awake(&s, 20 * h, 21 * h, true));
        s = DreamSettings { enabled: false, ..Default::default() };
        assert!(!wants_awake(&s, 0, 20 * h, true));
    }

    #[test]
    fn the_judges_verdicts_are_read() {
        let v = parse_verdicts(r#"{"loops":[{"id":"t1","verdict":"do","kind":"docs","instruction":"Make the deck","what":"The revised deck","agent":null},{"id":"t2","verdict":"chat","chat_id":"c9","why":"You started this in your chat with me."}]}"#);
        assert_eq!(v.len(), 2);
        assert_eq!(v[0].kind.as_deref(), Some("docs"));
        assert_eq!(v[1].chat_id.as_deref(), Some("c9"));
        assert!(parse_verdicts("nonsense").is_empty());
    }

    // A loop left alone over uncommitted work is judged
    // again once the folder changes; the fingerprint is what notices.
    #[test]
    fn a_commit_or_a_new_change_moves_the_folder_fingerprint() {
        let dir = std::env::temp_dir().join(format!("jelly-dream-print-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let g = |args: &[&str]| std::process::Command::new("/usr/bin/git").arg("-C").arg(&dir).args(args).output().unwrap();
        g(&["init", "-q"]);
        g(&["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "--allow-empty", "-m", "start"]);
        let a = crate::coding::fingerprint(&dir);
        assert_eq!(a, crate::coding::fingerprint(&dir), "nothing happened");
        std::fs::write(dir.join("Inbox.tsx"), "x").unwrap();
        let b = crate::coding::fingerprint(&dir);
        assert_ne!(a, b, "a file changed and not committed");
        g(&["add", "."]);
        g(&["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "-m", "Inbox scrolling"]);
        let c = crate::coding::fingerprint(&dir);
        assert_ne!(b, c, "committed");
        let _ = std::fs::remove_dir_all(&dir);
    }

    // The answer names the kind: a "do" with none starts nothing.
    #[test]
    fn the_judge_is_asked_for_the_kind() {
        assert!(DREAM_SYSTEM.contains("research|video|forms|null"));
        assert!(DREAM_SYSTEM.contains("THE CLIPS FOLDER") && DREAM_SYSTEM.contains("HOW THEY MAKE VIDEOS"));
    }

    // A task may already be in progress: the
    // judge sees uncommitted work and recent commits, and may say "doing".
    /// 2026-11-20: a loop whose agent had started no job sat under
    /// "Ready for your OK" as done.
    #[test]
    fn a_hand_over_that_made_nothing_is_not_ready_for_an_ok() {
        let m = Made { task_id: "t".into(), title: "Add infinite scrolling".into(), kind: "code".into(), state: "started".into(), agent_id: Some("a".into()), agent_name: Some("Code Helper".into()), what: String::new(), at: 1_000 };
        let job = |at: i64, state: &str, task: &str| Some((at, state.to_string(), task.to_string()));
        let mine = "For the open loop 'Add infinite scrolling', in jelly-line";
        // No job at all, one from before the hand-over, or a later job for something else.
        assert_eq!(nothing_made(&m, Some("idle"), Some(&None), false).as_deref(), Some("Code Helper started no coding job for this, so nothing was made."));
        assert!(nothing_made(&m, Some("idle"), Some(&job(900, "review", mine)), false).is_some());
        assert!(nothing_made(&m, Some("idle"), Some(&job(2_000, "review", "Create two launch pictures")), false).is_some());
        // A job that stopped has nothing to approve either.
        assert!(nothing_made(&m, Some("idle"), Some(&job(2_000, "failed", mine)), false).is_some_and(|w| w.contains("stopped")));
        // A finished job (the newest, or an earlier one on this Mac), an
        // agent still at work, or jobs not read yet: as made.
        assert_eq!(nothing_made(&m, Some("idle"), Some(&job(2_000, "review", mine)), false), None);
        assert_eq!(nothing_made(&m, Some("idle"), Some(&job(2_000, "review", "Create two launch pictures")), true), None);
        assert_eq!(nothing_made(&m, Some("working"), Some(&None), false), None);
        assert_eq!(nothing_made(&m, Some("idle"), None, false), None);
        // Only code: a document or a reply has no coding job to look for.
        assert_eq!(nothing_made(&Made { kind: "docs".into(), ..m.clone() }, Some("idle"), Some(&None), false), None);
    }

    #[test]
    fn work_already_in_hand_is_seen_and_left() {
        assert!(DREAM_SYSTEM.contains("\"doing\"") && DREAM_SYSTEM.contains("THE PERSON HAS BEEN WORKING ON IT"));
        let dir = std::env::temp_dir().join(format!("jelly-dream-git-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let g = |args: &[&str]| std::process::Command::new("/usr/bin/git").arg("-C").arg(&dir).args(args).output().unwrap();
        g(&["init", "-q"]);
        g(&["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "--allow-empty", "-m", "Smart Jelly 0.2.9"]);
        std::fs::write(dir.join("AgentChat.tsx"), "x").unwrap();
        let state = crate::coding::folder_state(&dir);
        assert!(state.contains("1 file(s) changed and not committed: AgentChat.tsx"), "{state}");
        assert!(state.contains("Smart Jelly 0.2.9"), "{state}");
        assert_eq!(crate::coding::uncommitted_count(&dir), 1);
        let v = parse_verdicts(r#"{"loops":[{"id":"t1","verdict":"doing","why":"You've been changing it yourself."}]}"#);
        assert_eq!(v[0].verdict, "doing");
        let _ = std::fs::remove_dir_all(&dir);
    }

    // A code job starts only after a check for uncommitted or committed
    // work already there.
    #[test]
    fn a_code_loop_is_checked_against_the_folder_before_it_starts() {
        assert!(CODE_CHECK_SYSTEM.contains("start|in_hand|done") && CODE_CHECK_SYSTEM.contains("THE JOB JELLY WOULD START"));
        assert_eq!(parse_code_check(r#"{"state":"start","why":""}"#), Ok(None));
        assert_eq!(parse_code_check(r#"{"state":"in_hand","why":"Your clips chat changes are not committed yet."}"#), Ok(Some(There { done: false, why: "Your clips chat changes are not committed yet.".into() })));
        // A commit that already made the change is told apart: it is kept.
        assert!(parse_code_check(r#"{"state":"done"}"#).unwrap().is_some_and(|t| t.done));
        assert!(parse_code_check("nonsense").is_err(), "an answer that cannot be read starts nothing");
        let dir = std::env::temp_dir().join(format!("jelly-dream-seen-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let g = |args: &[&str]| std::process::Command::new("/usr/bin/git").arg("-C").arg(&dir).args(args).output().unwrap();
        g(&["init", "-q"]);
        g(&["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "--allow-empty", "-m", "start"]);
        std::fs::write(dir.join("Inbox.tsx"), "one\n").unwrap();
        g(&["add", "."]);
        g(&["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "-m", "Inbox scrolls to the newest"]);
        std::fs::write(dir.join("Inbox.tsx"), "one\nshow the unread count\n").unwrap();
        std::fs::write(dir.join("Clips.tsx"), "drop clips here\n").unwrap();
        let seen = crate::coding::work_seen(&dir, 0);
        assert!(seen.contains("- Inbox.tsx:\n+show the unread count"), "{seen}");
        assert!(seen.contains("- Clips.tsx (new):\ndrop clips here"), "{seen}");
        assert!(seen.contains("Inbox scrolls to the newest; files: Inbox.tsx"), "{seen}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    // An early look (new clips or a new video loop)
    // takes on video only.
    #[test]
    fn an_early_look_takes_on_video_only() {
        let all = Kinds { code: true, docs: true, replies: true, research: true, video: true, forms: true };
        let v = |kind: &str| Verdict { id: "t".into(), verdict: "do".into(), kind: Some(kind.into()), ..Default::default() };
        assert!(taken(&v("code"), &all, false) && taken(&v("video"), &all, false));
        assert!(taken(&v("video"), &all, true));
        assert!(!taken(&v("code"), &all, true) && !taken(&v("research"), &all, true));
        assert!(!taken(&Verdict { verdict: "do".into(), ..Default::default() }, &all, false), "a do with no kind starts nothing");
    }

    // 2026-11-25: an ongoing promise went to Inbox Helper and a note
    // to make a video went to Reels Editor, spending credits on work nobody
    // needed. The judge may say no agent is needed, and that loop is left
    // with its why, never taken.
    #[test]
    fn a_loop_that_needs_no_agent_is_read_and_left_with_its_why() {
        let v = parse_verdicts(r#"{"loops":[{"id":"t1","verdict":"no_agent_needed","kind":null,"why":"This is a promise to keep them posted over time, so no agent is needed."},{"id":"t2","verdict":"needs_say","why":"Which folder holds the footage for this?"},{"id":"t3","verdict":"skip","why":"This is in person."}]}"#);
        assert_eq!(v.len(), 3);
        assert_eq!(v[0].verdict, "no_agent_needed");
        assert_eq!(v[0].kind, None);
        assert_eq!(v[0].why.as_deref(), Some("This is a promise to keep them posted over time, so no agent is needed."));
        let all = Kinds { code: true, docs: true, replies: true, research: true, video: true, forms: true };
        for x in &v {
            assert!(leaves(x), "{} is left with the person", x.verdict);
            assert!(!taken(x, &all, false), "{} is never handed to an agent", x.verdict);
        }
        assert!(!leaves(&Verdict { verdict: "do".into(), ..Default::default() }));
        // The judge is told the answers it may give and the labels it is sent.
        assert!(DREAM_SYSTEM.contains("do|chat|agent|doing|depends|needs_say|no_agent_needed|skip"));
        assert!(DREAM_SYSTEM.contains("THEY SAID THESE NEEDED NO AGENT") && DREAM_SYSTEM.contains("JELLY HANDED THIS BEFORE"));
        assert!(DREAM_SYSTEM.contains("never sends, posts, pushes, merges, submits or pays"));
        // Roles, never real people; and no dashes a person could read.
        assert!(!DREAM_SYSTEM.contains("Sherman"));
        assert!(!DREAM_SYSTEM.contains('\u{2014}') && !DREAM_SYSTEM.contains('\u{2013}'));
    }

    // Once the person discards what an agent made for a
    // loop, no later pass hands that loop over again, even after the settle
    // step frees it; their own "Make an agent for this" lifts it.
    #[test]
    fn a_loop_the_person_said_needed_no_agent_is_not_handed_again() {
        let s = Storage::in_memory_for_tests();
        let promise = s.insert_task("Keep the client updated on feature improvements", None, None, "Zoom", None, "I'll keep you posted on the video editing", None, None, "high", None);
        let other = s.insert_task("Send the client the revised pricing deck", None, None, "Slack", None, "", None, None, "high", None);
        let dropped = s.insert_task("Make a comparison video with all the competitor apps", None, None, "Notes", None, "", None, None, "high", None);
        let now = 10 * 86_400_000;
        let made = |task: &crate::storage::Task, agent: &str, at: i64| Made { task_id: task.id.clone(), title: task.description.clone(), kind: "reply".into(), state: "started".into(), agent_id: Some("a1".into()), agent_name: Some(agent.into()), what: "An update".into(), at };
        save_report(&s, &Report { started_at: now - 2 * 86_400_000, made: vec![made(&dropped, "Reels Editor", now - 2 * 86_400_000)], ..Default::default() });
        save_report(&s, &Report { started_at: now - 86_400_000, made: vec![made(&promise, "Inbox Helper", now - 86_400_000)], ..Default::default() });
        keep_handled(&s, &promise.id, now - 86_400_000);
        keep_handled(&s, &dropped.id, now - 2 * 86_400_000);

        // They discard the update; then the settle step frees the loop.
        dismiss(&s, &promise.id, now);
        free_again(&s, &promise.id);
        assert!(report(&s).made.is_empty(), "off the latest view");
        let (loops, skipped) = loops_to_judge(&s, &handled(&s), now);
        let ids: Vec<&str> = loops.iter().map(|t| t.id.as_str()).collect();
        assert!(!ids.contains(&promise.id.as_str()), "never handed again");
        assert!(ids.contains(&other.id.as_str()));
        assert_eq!(skipped, 1);

        // A row that was only left alone is not a "not needed".
        save_report(&s, &Report { started_at: now, left: vec![Left { task_id: other.id.clone(), title: other.description.clone(), reason: "needs_say".into(), why: String::new(), chat_id: None }], ..Default::default() });
        dismiss(&s, &other.id, now);
        assert!(!not_needed(&s).contains_key(&other.id));

        // A handed loop they marked Not a task, and the discard, are both
        // shown to the judge as their taste, newest first.
        s.update_task_status(&dropped.id, "dismissed");
        let taste = not_needed_lines(&s, 8);
        assert_eq!(taste.len(), 2, "{taste:?}");
        assert!(taste[0].contains("Keep the client updated") && taste[0].contains("discarded"), "{taste:?}");
        assert!(taste[0].contains("I'll keep you posted on the video editing"), "{taste:?}");
        assert!(taste[1].contains("comparison video") && taste[1].contains("Not a task"), "{taste:?}");

        // Their own ask for an agent lifts it.
        clear_not_needed(&s, &promise.id);
        let (loops, skipped) = loops_to_judge(&s, &handled(&s), now);
        assert!(loops.iter().any(|t| t.id == promise.id));
        assert_eq!(skipped, 0);
    }

    #[test]
    fn only_the_kinds_switched_on_are_taken() {
        let k = Kinds { code: false, docs: true, replies: true, research: false, video: false, forms: false };
        assert!(kind_on(&k, "docs") && kind_on(&k, "reply"));
        assert!(!kind_on(&k, "code") && !kind_on(&k, "research") && !kind_on(&k, "meeting"));
        assert_eq!(allowed_line(&k), "docs, reply");
    }
}
