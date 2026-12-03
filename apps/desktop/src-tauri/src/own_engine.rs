//! Thinking with an AI plan the person already has, through that
//! company's own command-line app, already installed and signed in on
//! this computer: Claude (`claude`), ChatGPT (`codex`), Gemini (`agy`,
//! Google's Antigravity CLI, which replaced the Gemini CLI for personal
//! Google AI plans on 2026-06-18) or Grok (`grok`, xAI's Grok Build).
//! Owner, 2026-12-03: "Agents are free and run on your ChatGPT, Claude or
//! other AI plan".
//!
//! Jelly only finds what is there and uses it. It installs nothing, signs
//! nobody in or out, and when the app is missing or signed out it shows
//! the person the steps to do it themselves.
//!
//! Jelly starts the official app, unchanged, as a child process for each
//! request and reads its answer. It never reads, copies or handles that
//! app's sign-in, and it calls no provider address itself here: the app
//! does its own talking. The plan behind it is the person's, so use is
//! kept light: one request at a time, background work spaced out, and
//! background work stopped while the app says its limit is reached. A
//! to-do's long run holds back only background work and another run: a
//! request the person is waiting for is answered beside it.

use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use tauri::State;

use crate::deliberation::DeliberationError;
use crate::own_ai::ThinksWith;
use crate::storage::Storage;

/// The server name the memory relay is given to the app under.
const SERVER: &str = "smart-jelly";

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Engine {
    Claude,
    Codex,
    /// Google's Antigravity CLI, on a Google AI plan.
    Gemini,
    /// xAI's Grok Build, on a SuperGrok or X Premium+ plan.
    Grok,
}

impl Engine {
    /// The app's command, as it is installed.
    pub fn id(self) -> &'static str {
        match self {
            Engine::Claude => "claude",
            Engine::Codex => "codex",
            Engine::Gemini => "agy",
            Engine::Grok => "grok",
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Engine::Claude => "Claude Code",
            Engine::Codex => "Codex",
            Engine::Gemini => "Antigravity CLI",
            Engine::Grok => "Grok Build",
        }
    }

    /// What the person calls it: their plan, not the tool.
    pub fn says(self) -> &'static str {
        match self {
            Engine::Claude => "Claude",
            Engine::Codex => "ChatGPT",
            Engine::Gemini => "Gemini",
            Engine::Grok => "Grok",
        }
    }

    pub(crate) const ALL: [Engine; 4] = [Engine::Claude, Engine::Codex, Engine::Gemini, Engine::Grok];

    /// Jelly's memory tools can reach the app through its relay: only
    /// where the app takes a server for one run without its own settings
    /// being changed. Antigravity and Grok Build take one only from their
    /// own settings files, which Jelly does not write.
    fn takes_relay(self) -> bool {
        matches!(self, Engine::Claude | Engine::Codex)
    }

    fn idx(self) -> usize {
        self as usize
    }

    /// Its line in the list of what left this computer (`egress.rs`).
    fn provider(self) -> &'static str {
        match self {
            Engine::Claude => "own_claude",
            Engine::Codex => "own_codex",
            Engine::Gemini => "own_gemini",
            Engine::Grok => "own_grok",
        }
    }

    fn of(with: ThinksWith) -> Option<Self> {
        match with {
            ThinksWith::Claude => Some(Engine::Claude),
            ThinksWith::Codex => Some(Engine::Codex),
            ThinksWith::Gemini => Some(Engine::Gemini),
            ThinksWith::Grok => Some(Engine::Grok),
            ThinksWith::Key => None,
        }
    }
}

/// An AI plan the person may have, by the name they know it under.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Account {
    Claude,
    ChatGpt,
    Gemini,
    Grok,
}

impl Account {
    pub const ALL: [Account; 4] = [Account::Claude, Account::ChatGpt, Account::Gemini, Account::Grok];

    pub fn id(self) -> &'static str {
        match self {
            Account::Claude => "claude",
            Account::ChatGpt => "chatgpt",
            Account::Gemini => "gemini",
            Account::Grok => "grok",
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Account::Claude => "Claude",
            Account::ChatGpt => "ChatGPT",
            Account::Gemini => "Gemini",
            Account::Grok => "Grok",
        }
    }

    /// "codex" is the id an earlier copy and today's screens use.
    pub fn parse(id: &str) -> Option<Self> {
        match id {
            "codex" => Some(Account::ChatGpt),
            _ => Account::ALL.into_iter().find(|a| a.id() == id),
        }
    }

    /// The app that serves it. None: this build cannot serve it, and it
    /// is never listed.
    pub fn engine(self) -> Option<Engine> {
        Some(match self {
            Account::Claude => Engine::Claude,
            Account::ChatGpt => Engine::Codex,
            Account::Gemini => Engine::Gemini,
            Account::Grok => Engine::Grok,
        })
    }

    fn with(self) -> Option<ThinksWith> {
        self.engine().map(|e| match e {
            Engine::Claude => ThinksWith::Claude,
            Engine::Codex => ThinksWith::Codex,
            Engine::Gemini => ThinksWith::Gemini,
            Engine::Grok => ThinksWith::Grok,
        })
    }

    fn of(engine: Engine) -> Self {
        match engine {
            Engine::Claude => Account::Claude,
            Engine::Codex => Account::ChatGpt,
            Engine::Gemini => Account::Gemini,
            Engine::Grok => Account::Grok,
        }
    }
}

// ---- which engine, and where it is ----------------------------------------------

#[cfg(test)]
#[derive(Clone)]
struct TestSetup {
    engine: Engine,
    bin: PathBuf,
    relay: Option<PathBuf>,
}

#[cfg(test)]
thread_local! {
    /// A test's stand-in for the app, on that test's thread only.
    static TEST: std::cell::RefCell<Option<TestSetup>> = const { std::cell::RefCell::new(None) };
    /// Stand-ins for several apps at once; the mode is `own_ai::test_mode`.
    static TEST_BINS: std::cell::RefCell<Option<Vec<(Engine, PathBuf)>>> = const { std::cell::RefCell::new(None) };
}

/// The AI app chosen to think, if one is.
pub fn chosen() -> Option<Engine> {
    #[cfg(test)]
    if let Some(t) = TEST.with(|t| t.borrow().clone()) {
        return Some(t.engine);
    }
    crate::own_ai::thinks_with().and_then(Engine::of)
}

fn binary(engine: Engine) -> Option<PathBuf> {
    #[cfg(test)]
    if let Some(t) = TEST.with(|t| t.borrow().clone()) {
        return Some(t.bin);
    }
    #[cfg(test)]
    if let Some(bins) = TEST_BINS.with(|t| t.borrow().clone()) {
        return bins.into_iter().find(|(e, _)| *e == engine).map(|(_, bin)| bin);
    }
    crate::coding::find(engine.id())
}

fn relay() -> Option<PathBuf> {
    #[cfg(test)]
    if let Some(t) = TEST.with(|t| t.borrow().clone()) {
        return t.relay;
    }
    #[cfg(test)]
    if TEST_BINS.with(|t| t.borrow().is_some()) {
        return None;
    }
    let path = PathBuf::from(crate::commands::relay_path());
    path.is_file().then_some(path)
}

/// The app said it was signed out when last asked (`own_ai_engines`).
static SIGNED_OUT: AtomicBool = AtomicBool::new(false);
static FOUND: Mutex<Option<(Engine, Instant, bool)>> = Mutex::new(None);

/// Whether the chosen app can be asked: it is on this computer and did
/// not say it was signed out. Cheap, since many places ask.
pub fn usable() -> bool {
    let Some(engine) = chosen() else { return false };
    if SIGNED_OUT.load(Ordering::Relaxed) {
        return false;
    }
    let mut found = FOUND.lock().unwrap();
    if let Some((e, at, is)) = *found {
        if e == engine && at.elapsed() < Duration::from_secs(30) {
            return is;
        }
    }
    let is = binary(engine).is_some();
    *found = Some((engine, Instant::now(), is));
    is
}

/// An app-owned folder with nothing in it, so the app picks up no
/// project's instructions, hooks or servers.
fn work_dir() -> PathBuf {
    let dir = scratch_root().join("own-ai-work");
    let _ = std::fs::create_dir_all(&dir);
    dir
}

fn scratch_root() -> PathBuf {
    #[cfg(test)]
    return std::env::temp_dir().join(format!("jelly-own-engine-{}", std::process::id()));
    #[cfg(not(test))]
    crate::app_paths::base_dir()
}

/// A file only this person can read, removed when dropped. Long text
/// goes to the app this way, never on its command line.
struct Private(PathBuf);

impl Private {
    fn write(name: &str, bytes: &[u8]) -> std::io::Result<Self> {
        let dir = scratch_root().join("own-ai-tmp");
        std::fs::create_dir_all(&dir)?;
        let path = dir.join(format!("{}-{name}", uuid::Uuid::new_v4()));
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        // On Windows the folder is inside the person's own profile.
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        let mut file = options.open(&path)?;
        file.write_all(bytes)?;
        Ok(Private(path))
    }

    fn arg(&self) -> String {
        self.0.to_string_lossy().to_string()
    }
}

impl Drop for Private {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

// ---- which model -------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Tier {
    Small,
    Middle,
    Flagship,
}

/// The purposes the app's own table gives its smallest model
/// (`openai::model_for_full`), plus this file's own check. A test keeps
/// the two lists the same.
const SMALL: &[&str] = &["classify_mail", "needs_reply", "person_kind", "review", "status_kind", "route", "look_answered", "session_title", "progress_judge", CHECK_PURPOSE];

pub fn tier_for(purpose: &str) -> Tier {
    if SMALL.contains(&purpose) {
        Tier::Small
    } else if crate::openai::is_flagship(purpose) {
        Tier::Flagship
    } else {
        Tier::Middle
    }
}

/// The one table: tier to the model asked of each app. None leaves the
/// choice to the app. `chosen` is the person's pick (`own_ai_model`).
pub fn model_arg(engine: Engine, tier: Tier, chosen: Option<&str>) -> Option<String> {
    let chosen = chosen.map(str::trim).filter(|m| !m.is_empty());
    match (engine, tier) {
        (Engine::Claude, Tier::Small) => Some("haiku".into()),
        (Engine::Claude, Tier::Middle) => Some("sonnet".into()),
        (Engine::Claude, Tier::Flagship) => match chosen {
            None => Some("sonnet".into()),
            Some("default") => None,
            Some(m) => Some(m.to_string()),
        },
        (Engine::Codex | Engine::Gemini | Engine::Grok, _) => chosen.filter(|m| *m != "default").map(str::to_string),
    }
}

/// The person's pick is for their answers: lighter work runs without it.
fn effort_arg(tier: Tier, chosen: Option<&str>) -> Option<String> {
    (tier == Tier::Flagship).then(|| chosen.map(str::trim).filter(|e| !e.is_empty()).map(str::to_string)).flatten()
}

/// A model and an effort; None is unset.
type Pick = (Option<String>, Option<String>);

/// One of each per engine, in `Engine::ALL`'s order.
const ENGINES: usize = Engine::ALL.len();

#[cfg(not(test))]
static PICKED: Mutex<[Pick; ENGINES]> = Mutex::new([const { (None, None) }; ENGINES]);
#[cfg(test)]
thread_local! {
    /// Each test has its own picks.
    static PICKED: std::cell::RefCell<[Pick; ENGINES]> = const { std::cell::RefCell::new([const { (None, None) }; ENGINES]) };
}

fn picks<R>(f: impl FnOnce(&mut [Pick; ENGINES]) -> R) -> R {
    #[cfg(not(test))]
    return f(&mut PICKED.lock().unwrap());
    #[cfg(test)]
    PICKED.with(|p| f(&mut p.borrow_mut()))
}

/// The model and effort the person picked for one account, kept here so
/// a request needs no database. Set at startup and on every change.
pub fn set_picked(engine: Engine, model: &str, effort: &str) {
    let keep = |s: &str| Some(s.trim().to_string()).filter(|s| !s.is_empty());
    picks(|p| p[engine.idx()] = (keep(model), keep(effort)));
}

fn picked(engine: Engine) -> Pick {
    picks(|p| p[engine.idx()].clone())
}

pub fn load_picked(storage: &Storage) {
    for engine in Engine::ALL {
        let (model, effort) = option_keys(engine);
        set_picked(engine, &storage.get_string_setting(model, ""), &storage.get_string_setting(effort, ""));
    }
}

/// Where each account's picks are kept. Claude keeps the names from when
/// there was one pick for everything.
fn option_keys(engine: Engine) -> (&'static str, &'static str) {
    match engine {
        Engine::Claude => ("own_ai_model", "own_ai_effort"),
        Engine::Codex => ("own_ai_model_chatgpt", "own_ai_effort_chatgpt"),
        Engine::Gemini => ("own_ai_model_gemini", "own_ai_effort_gemini"),
        Engine::Grok => ("own_ai_model_grok", "own_ai_effort_grok"),
    }
}

// ---- light use: one at a time, background spaced, the limit ------------------------

/// A request the person is waiting on: an answer, or a check that gates
/// what they are doing. Everything else is background.
pub fn waited_for(purpose: &str) -> bool {
    const STARTS: &[&str] = &["ask", "look_", "talk_", "type_", "act_", "meeting_assist", "meeting_helper"];
    const IS: &[&str] = &["route", "agent_fit", "who_is_meant", "screen_read", "photo_read", "voice_rewrite", "voice_check", "voice_write", "agent_reply", "task_help", "jelly_picker", "code_plan_reply", "checkin_answer", CHECK_PURPOSE];
    IS.contains(&purpose) || STARTS.iter().any(|s| purpose.starts_with(s))
}

struct GateState {
    busy: bool,
    /// A to-do's long run is going (`run_task`).
    running: bool,
    waiting_people: usize,
    last_background: Option<Instant>,
}

/// One request at a time. A waited-for request goes ahead of background
/// ones, and background ones start at least `gap` apart. A to-do's run
/// takes minutes, so it does not hold the request turn: it stops only
/// background requests and another run, never what a person waits for.
struct Gate {
    state: Mutex<GateState>,
    changed: Condvar,
    gap: Duration,
}

struct Pass<'a> {
    gate: &'a Gate,
    background: bool,
}

/// A to-do's run is going while this is held.
struct RunPass<'a> {
    gate: &'a Gate,
}

impl Gate {
    const fn new(gap: Duration) -> Self {
        Gate { state: Mutex::new(GateState { busy: false, running: false, waiting_people: 0, last_background: None }), changed: Condvar::new(), gap }
    }

    /// The turn for a to-do's run: taken as background work is, then held
    /// without keeping requests people wait for out. None when it waited
    /// longer than `patience`.
    fn enter_run(&self, patience: Duration) -> Option<RunPass<'_>> {
        let mut s = self.state.lock().unwrap();
        let started = Instant::now();
        loop {
            let rest = s.last_background.map(|at| self.gap.saturating_sub(at.elapsed())).unwrap_or_default();
            if !s.busy && !s.running && s.waiting_people == 0 && rest.is_zero() {
                s.running = true;
                return Some(RunPass { gate: self });
            }
            if started.elapsed() >= patience {
                return None;
            }
            let nap = if rest.is_zero() { Duration::from_millis(500) } else { rest.min(Duration::from_millis(500)) };
            s = self.changed.wait_timeout(s, nap).unwrap().0;
        }
    }

    /// None when background work waited longer than `patience`.
    fn enter(&self, foreground: bool, patience: Duration) -> Option<Pass<'_>> {
        let mut s = self.state.lock().unwrap();
        if foreground {
            s.waiting_people += 1;
            while s.busy {
                s = self.changed.wait(s).unwrap();
            }
            s.waiting_people -= 1;
            s.busy = true;
            return Some(Pass { gate: self, background: false });
        }
        let started = Instant::now();
        loop {
            let rest = s.last_background.map(|at| self.gap.saturating_sub(at.elapsed())).unwrap_or_default();
            if !s.busy && !s.running && s.waiting_people == 0 && rest.is_zero() {
                s.busy = true;
                return Some(Pass { gate: self, background: true });
            }
            if started.elapsed() >= patience {
                return None;
            }
            let nap = if rest.is_zero() { Duration::from_millis(500) } else { rest.min(Duration::from_millis(500)) };
            s = self.changed.wait_timeout(s, nap).unwrap().0;
        }
    }
}

impl Drop for Pass<'_> {
    fn drop(&mut self) {
        let mut s = self.gate.state.lock().unwrap();
        s.busy = false;
        if self.background {
            s.last_background = Some(Instant::now());
        }
        drop(s);
        self.gate.changed.notify_all();
    }
}

impl Drop for RunPass<'_> {
    fn drop(&mut self) {
        let mut s = self.gate.state.lock().unwrap();
        s.running = false;
        s.last_background = Some(Instant::now());
        drop(s);
        self.gate.changed.notify_all();
    }
}

static GATE: Gate = Gate::new(Duration::from_millis(if cfg!(test) { 30 } else { 4_000 }));
/// Background work gives up after this long in line; its job tries again
/// on its own schedule.
const PATIENCE: Duration = Duration::from_secs(600);

/// Until when background work is stopped, in ms (0 when it is not), and
/// whether the app gave that time itself. One for each account.
type LimitCell = (AtomicI64, AtomicBool);
#[cfg(not(test))]
static LIMIT: [LimitCell; ENGINES] = [const { (AtomicI64::new(0), AtomicBool::new(false)) }; ENGINES];
#[cfg(test)]
thread_local! {
    /// Each test has its own, so one test's limit stops no other's work.
    static LIMIT: [LimitCell; ENGINES] = const { [const { (AtomicI64::new(0), AtomicBool::new(false)) }; ENGINES] };
}
const LIMIT_GUESS: Duration = Duration::from_secs(15 * 60);

fn limit<R>(engine: Engine, f: impl FnOnce(&LimitCell) -> R) -> R {
    #[cfg(not(test))]
    return f(&LIMIT[engine.idx()]);
    #[cfg(test)]
    LIMIT.with(|l| f(&l[engine.idx()]))
}

fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

/// The time background work may start again, while the limit of the
/// account in use holds.
pub fn limited_until() -> Option<i64> {
    chosen().and_then(limited_until_of)
}

fn limited_until_of(engine: Engine) -> Option<i64> {
    let until = limit(engine, |l| l.0.load(Ordering::SeqCst));
    (until > now_ms()).then_some(until)
}

fn note_limit(engine: Engine, resets_at_secs: Option<i64>) {
    let known = resets_at_secs.map(|s| s * 1000).filter(|ms| *ms > now_ms());
    limit(engine, |l| {
        l.1.store(known.is_some(), Ordering::SeqCst);
        l.0.store(known.unwrap_or(now_ms() + LIMIT_GUESS.as_millis() as i64), Ordering::SeqCst);
    });
    println!("[own-ai] the app's usage limit was reached; background work waits");
    changed();
}

fn clear_limit(engine: Engine) {
    if limit(engine, |l| l.0.swap(0, Ordering::SeqCst)) != 0 {
        changed();
    }
}

// ---- how much of the plan is used, as the app itself reports it --------------------------

/// One limit of a plan. Only what the app reported is filled.
#[derive(serde::Serialize, Clone, Debug, PartialEq)]
pub struct Window {
    /// "five_hour", "week" or "other".
    pub kind: &'static str,
    pub label: String,
    pub used_percent: Option<f64>,
    pub left_percent: Option<f64>,
    /// When it starts over, in ms.
    pub resets_at: Option<i64>,
}

#[derive(serde::Serialize, Clone, Debug, PartialEq)]
pub struct Usage {
    pub windows: Vec<Window>,
    /// When the app last reported, in ms.
    pub checked_at: i64,
}

#[cfg(not(test))]
static USAGE: Mutex<[Option<Usage>; ENGINES]> = Mutex::new([const { None }; ENGINES]);
#[cfg(test)]
thread_local! {
    static USAGE: std::cell::RefCell<[Option<Usage>; ENGINES]> = const { std::cell::RefCell::new([const { None }; ENGINES]) };
}

fn usages<R>(f: impl FnOnce(&mut [Option<Usage>; ENGINES]) -> R) -> R {
    #[cfg(not(test))]
    return f(&mut USAGE.lock().unwrap());
    #[cfg(test)]
    USAGE.with(|u| f(&mut u.borrow_mut()))
}

/// One window as Claude's app reports it: `utilization` is a part of
/// one, `resetsAt` is in seconds.
fn window(word: &str, w: &serde_json::Value) -> Window {
    let (kind, label) = match word {
        "five_hour" => ("five_hour", "5 hour limit".to_string()),
        "seven_day" => ("week", "Weekly limit".to_string()),
        "" => ("other", "Usage limit".to_string()),
        other => ("other", other.replace('_', " ")),
    };
    let used = w.get("utilization").and_then(|u| u.as_f64()).map(|u| (u * 1000.0).round() / 10.0);
    Window { kind, label, used_percent: used, left_percent: used.map(|u| (100.0 - u).max(0.0)), resets_at: w.get("resetsAt").and_then(|t| t.as_i64()).map(|s| s * 1000) }
}

/// The windows in one `rate_limit_info`: every one it lists, else the one
/// it is about.
fn read_windows(info: &serde_json::Value) -> Vec<Window> {
    match info.get("unifiedWindows").and_then(|w| w.as_object()) {
        Some(all) => all.iter().map(|(word, w)| window(word, w)).collect(),
        None => vec![window(info.get("rateLimitType").and_then(|t| t.as_str()).unwrap_or(""), info)],
    }
}

/// Keeps what the app just reported. A window it did not mention this
/// time keeps its last value until its own reset time passes.
fn note_usage(engine: Engine, seen: &[Window]) {
    if seen.is_empty() {
        return;
    }
    let now = now_ms();
    let differs = usages(|all| {
        let before = all[engine.idx()].take();
        let mut windows = before.as_ref().map(|u| u.windows.clone()).unwrap_or_default();
        for w in seen {
            windows.retain(|old| (old.kind, &old.label) != (w.kind, &w.label));
            windows.push(w.clone());
        }
        windows.retain(|w| w.resets_at.is_none_or(|at| at > now));
        windows.sort_by_key(|w| match w.kind {
            "five_hour" => 0,
            "week" => 1,
            _ => 2,
        });
        let differs = before.as_ref().map(|u| &u.windows) != Some(&windows);
        all[engine.idx()] = Some(Usage { windows, checked_at: now });
        differs
    });
    if differs {
        changed();
    }
}

/// What the app last reported for one account. A window whose reset time
/// has passed is left out: its figure is no longer true.
pub fn usage_of(engine: Engine) -> Option<Usage> {
    let now = now_ms();
    let mut usage = usages(|all| all[engine.idx()].clone())?;
    usage.windows.retain(|w| w.resets_at.is_none_or(|at| at > now));
    (!usage.windows.is_empty()).then_some(usage)
}

/// What the person is told. The time is said only when the app gave it.
pub fn limit_sentence() -> String {
    chosen().map(limit_sentence_of).unwrap_or_else(|| limit_words(None))
}

fn limit_sentence_of(engine: Engine) -> String {
    let known = limit(engine, |l| l.1.load(Ordering::SeqCst)).then(|| limited_until_of(engine)).flatten();
    limit_words(known.and_then(|ms| chrono::DateTime::from_timestamp_millis(ms)).map(|t| t.with_timezone(&chrono::Local).format("%-I:%M %p").to_string()))
}

fn limit_words(time: Option<String>) -> String {
    match time {
        Some(t) => format!("Your AI app has reached its usage limit. Try again after {t}."),
        None => "Your AI app has reached its usage limit. Try again later.".to_string(),
    }
}

// ---- starting the app ----------------------------------------------------------------

/// The variables taken out of the app's surroundings: a stray key must
/// never be billed in place of the person's sign-in, and a session this
/// app was itself started from must not leak into the new one.
fn scrubbed<'a>(engine: Engine, names: impl Iterator<Item = &'a str>) -> Vec<String> {
    let fixed: &[&str] = match engine {
        Engine::Claude => &["ANTHROPIC_API_KEY", "ANTHROPIC_AUTH_TOKEN", "CLAUDE_CODE_OAUTH_TOKEN", "CLAUDECODE"],
        Engine::Codex => &["OPENAI_API_KEY", "CODEX_API_KEY"],
        // A key here would bill a developer account in place of the plan,
        // and ADC would sign in as a cloud project.
        Engine::Gemini => &["GEMINI_API_KEY", "GOOGLE_API_KEY", "AGY_ADC_AUTH"],
        Engine::Grok => &["XAI_API_KEY"],
    };
    let mut out: Vec<String> = fixed.iter().map(|s| s.to_string()).collect();
    if engine == Engine::Claude {
        out.extend(names.filter(|n| n.starts_with("CLAUDE_CODE_")).map(str::to_string));
    }
    out.sort();
    out.dedup();
    out
}

fn command(engine: Engine, bin: &Path, args: &[String]) -> Command {
    dressed(crate::coding::command(bin), engine, args)
}

/// The same at background priority, for a long run nobody waits on.
fn background_command(engine: Engine, bin: &Path, args: &[String]) -> Command {
    dressed(crate::coding::background_command(bin), engine, args)
}

fn dressed(mut cmd: Command, engine: Engine, args: &[String]) -> Command {
    cmd.args(args).current_dir(work_dir()).env("PATH", crate::coding::tool_path());
    let names: Vec<String> = std::env::vars_os().filter_map(|(k, _)| k.into_string().ok()).collect();
    for name in scrubbed(engine, names.iter().map(String::as_str)) {
        cmd.env_remove(name);
    }
    // Its own group, so ending it ends what it started too.
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut cmd, 0);
    cmd
}

fn end(child: &mut std::process::Child) {
    #[cfg(unix)]
    unsafe {
        libc::kill(-(child.id() as i32), libc::SIGKILL);
    }
    #[cfg(windows)]
    crate::win_shell::end_process(child.id(), true);
    let _ = child.kill();
    let _ = child.wait();
}

#[derive(Default)]
struct Ran {
    exit_ok: bool,
    timed_out: bool,
    stopped: bool,
    /// The reader had what it wanted and ended it.
    cut: bool,
    stderr: String,
}

/// Runs the app to its end, handing each line it prints to `on_line`
/// (false ends it). Ended at the time limit and when `stop` says so.
fn run(cmd: Command, stdin: Vec<u8>, limit: Duration, stop: Option<&dyn Fn() -> bool>, on_line: &mut dyn FnMut(&str) -> bool) -> std::io::Result<Ran> {
    run_known(cmd, stdin, limit, stop, on_line, None)
}

/// `run`, with the app's process id kept in `known` while it is alive.
fn run_known(mut cmd: Command, stdin: Vec<u8>, limit: Duration, stop: Option<&dyn Fn() -> bool>, on_line: &mut dyn FnMut(&str) -> bool, known: Option<&std::sync::atomic::AtomicU32>) -> std::io::Result<Ran> {
    let mut child = cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn()?;
    if let Some(known) = known {
        known.store(child.id(), Ordering::SeqCst);
    }
    if let Some(mut input) = child.stdin.take() {
        std::thread::spawn(move || {
            let _ = input.write_all(&stdin);
        });
    }
    let (tx, rx) = std::sync::mpsc::channel::<String>();
    if let Some(out) = child.stdout.take() {
        std::thread::spawn(move || {
            for line in BufReader::new(out).lines().map_while(Result::ok) {
                if tx.send(line).is_err() {
                    break;
                }
            }
        });
    }
    let stderr = Arc::new(Mutex::new(String::new()));
    if let Some(mut err) = child.stderr.take() {
        let stderr = stderr.clone();
        std::thread::spawn(move || {
            let mut buf = [0u8; 2048];
            while let Ok(n) = err.read(&mut buf) {
                if n == 0 {
                    break;
                }
                let mut s = stderr.lock().unwrap();
                if s.len() < 4_000 {
                    s.push_str(&String::from_utf8_lossy(&buf[..n]));
                }
            }
        });
    }
    let started = Instant::now();
    let mut ran = Ran::default();
    loop {
        match rx.recv_timeout(Duration::from_millis(100)) {
            Ok(line) => {
                if !on_line(&line) {
                    ran.cut = true;
                }
            }
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
        }
        ran.timed_out = started.elapsed() > limit;
        ran.stopped = stop.is_some_and(|s| s());
        if ran.cut || ran.timed_out || ran.stopped {
            end(&mut child);
            break;
        }
    }
    if !(ran.cut || ran.timed_out || ran.stopped) {
        // It closed its output; it gets a moment to leave.
        let until = Instant::now() + Duration::from_secs(5);
        loop {
            match child.try_wait() {
                Ok(Some(status)) => {
                    ran.exit_ok = status.success();
                    break;
                }
                Ok(None) if Instant::now() < until => std::thread::sleep(Duration::from_millis(20)),
                _ => {
                    end(&mut child);
                    break;
                }
            }
        }
    }
    if let Some(known) = known {
        known.store(0, Ordering::SeqCst);
    }
    ran.stderr = stderr.lock().unwrap().clone();
    Ok(ran)
}

// ---- reading what the app printed ---------------------------------------------------

#[derive(Default)]
struct Reading {
    /// The words of the message being written, for the screen.
    so_far: String,
    result: Option<String>,
    failed: Option<String>,
    limited: bool,
    resets_at: Option<i64>,
    /// The plan's limits, as far as this run reported them.
    windows: Vec<Window>,
    model: Option<String>,
    tokens: (i64, i64),
    used_tools: Vec<String>,
    /// Antigravity's answer step being written, and whether its words
    /// came in pieces.
    step: Option<(i64, bool)>,
}

/// One line of Claude Code's output: its single result object, or one
/// event of its stream. True when the words for the screen grew.
fn read_claude(r: &mut Reading, line: &str) -> bool {
    let Ok(v) = serde_json::from_str::<serde_json::Value>(line.trim()) else { return false };
    // Asked for one object, it may still print the whole exchange as a list.
    if let Some(list) = v.as_array() {
        return list.iter().fold(false, |grew, item| read_claude_event(r, item) || grew);
    }
    read_claude_event(r, &v)
}

fn read_claude_event(r: &mut Reading, v: &serde_json::Value) -> bool {
    let s = |p: &str| v.pointer(p).and_then(|x| x.as_str());
    match s("/type") {
        Some("stream_event") => match s("/event/type") {
            Some("message_start") => r.so_far.clear(),
            Some("content_block_delta") if s("/event/delta/type") == Some("text_delta") => {
                r.so_far.push_str(s("/event/delta/text").unwrap_or(""));
                return true;
            }
            _ => {}
        },
        Some("rate_limit_event") => {
            r.resets_at = v.pointer("/rate_limit_info/resetsAt").and_then(|x| x.as_i64()).or(r.resets_at);
            r.limited |= s("/rate_limit_info/status") == Some("rejected");
            if let Some(info) = v.get("rate_limit_info") {
                r.windows = read_windows(info);
            }
        }
        Some("system") if s("/subtype") == Some("api_retry") => {
            r.limited |= v.get("error_status").and_then(|x| x.as_i64()) == Some(429) || s("/error") == Some("rate_limit");
        }
        Some("assistant") => {
            r.limited |= s("/error") == Some("rate_limit");
            for c in v.pointer("/message/content").and_then(|c| c.as_array()).into_iter().flatten() {
                if c.get("type").and_then(|t| t.as_str()) == Some("tool_use") {
                    r.used_tools.push(c.get("name").and_then(|n| n.as_str()).unwrap_or("").to_string());
                }
            }
        }
        Some("result") => {
            let text = s("/result").unwrap_or("").trim().to_string();
            let is_error = v.get("is_error").and_then(|e| e.as_bool()).unwrap_or(false);
            let subtype = s("/subtype").unwrap_or("");
            if v.get("api_error_status").and_then(|x| x.as_i64()) == Some(429) {
                r.limited = true;
            }
            if is_error || !(subtype.is_empty() || subtype == "success") {
                // The app's own words for a limit carry no status in the
                // single-object form; the reset time may follow a bar.
                let low = text.to_lowercase();
                if low.contains("usage limit") || low.contains("rate limit") || low.contains("hit your limit") {
                    r.limited = true;
                    r.resets_at = text.rsplit_once('|').and_then(|(_, t)| t.trim().parse::<i64>().ok()).or(r.resets_at);
                }
                r.failed = Some(format!("{subtype}: {}", text.chars().take(200).collect::<String>()));
            } else {
                r.result = Some(text);
            }
            r.tokens = (
                ["input_tokens", "cache_creation_input_tokens", "cache_read_input_tokens"].iter().map(|k| v.pointer(&format!("/usage/{k}")).and_then(|x| x.as_i64()).unwrap_or(0)).sum(),
                v.pointer("/usage/output_tokens").and_then(|x| x.as_i64()).unwrap_or(0),
            );
            r.model = v.get("modelUsage").and_then(|m| m.as_object()).and_then(|m| m.keys().next().cloned());
        }
        _ => {}
    }
    false
}

/// One line of Codex's `exec --json` output: the events its
/// documentation names (`item.completed`, `turn.completed`,
/// `turn.failed`, `error`) and the shape older versions print. NOT RUN
/// against a real, signed-in Codex: it is not on the computer this was
/// written on. Its documented events carry token counts and nothing
/// about a plan's limits, so no usage is kept for it.
fn read_codex(r: &mut Reading, line: &str) -> bool {
    let Ok(v) = serde_json::from_str::<serde_json::Value>(line.trim()) else { return false };
    let msg = v.get("msg").unwrap_or(&v);
    let s = |p: &str| msg.pointer(p).and_then(|x| x.as_str());
    let said = match s("/type") {
        Some("agent_message") => s("/message"),
        Some("task_complete") => s("/last_agent_message"),
        Some("item.completed") if matches!(s("/item/type"), Some("agent_message" | "assistant_message")) => s("/item/text"),
        Some("error") => {
            r.failed = Some(s("/message").unwrap_or("error").chars().take(200).collect());
            None
        }
        Some("turn.failed") => {
            r.failed = Some(s("/error/message").unwrap_or("failed").chars().take(200).collect());
            None
        }
        Some("turn.completed") => {
            r.tokens = (msg.pointer("/usage/input_tokens").and_then(|x| x.as_i64()).unwrap_or(0), msg.pointer("/usage/output_tokens").and_then(|x| x.as_i64()).unwrap_or(0));
            None
        }
        _ => None,
    };
    if let Some(f) = &r.failed {
        r.limited |= f.to_lowercase().contains("usage limit");
    }
    match said.map(str::trim).filter(|t| !t.is_empty()) {
        Some(text) => {
            r.so_far = text.to_string();
            r.result = Some(text.to_string());
            true
        }
        None => false,
    }
}

/// Whether an app's own error words say the plan's limit is reached. The
/// apps below give no status for it in their documentation, only words.
fn limit_words_in(error: &str) -> bool {
    let low = error.to_lowercase();
    ["usage limit", "rate limit", "quota", "resource_exhausted", "too many requests", "429"].iter().any(|w| low.contains(w))
}

/// One line of Antigravity's `--output-format stream-json` output, as its
/// documentation shows it (read 2026-12-03,
/// antigravity.google/docs/cli/headless): `step_update` events whose
/// `agent_response` steps carry `text_delta`, and one `result` per turn
/// with `status`, `response`, `error` and `usage`. NOT RUN against a
/// real, signed-in Antigravity: it is not on the computer this was
/// written on. It reports token counts and nothing about a plan's limits
/// in this mode, so no usage is kept for it.
fn read_gemini(r: &mut Reading, line: &str) -> bool {
    let Ok(v) = serde_json::from_str::<serde_json::Value>(line.trim()) else { return false };
    let s = |p: &str| v.pointer(p).and_then(|x| x.as_str());
    match s("/event") {
        Some("step_update") => {
            let step = v.get("step_update").unwrap_or(&serde_json::Value::Null);
            let at = step.get("step_index").and_then(|i| i.as_i64()).unwrap_or(-1);
            match step.get("step_type").and_then(|t| t.as_str()) {
                Some("tool") => {
                    if step.get("state").and_then(|t| t.as_str()) == Some("ACTIVE") {
                        r.used_tools.push(step.get("tool_name").and_then(|n| n.as_str()).unwrap_or("").to_string());
                    }
                }
                Some("agent_response") => {
                    let delta = step.get("text_delta").and_then(|t| t.as_str()).unwrap_or("");
                    let done = step.get("state").and_then(|t| t.as_str()) == Some("DONE");
                    // A new answer step starts the words over.
                    if r.step.is_none_or(|(i, _)| i != at) {
                        r.so_far.clear();
                        r.step = Some((at, false));
                    }
                    if delta.is_empty() {
                        return false;
                    }
                    let pieces = r.step.is_some_and(|(_, p)| p);
                    // The documentation shows a finished step carrying its
                    // whole text; after pieces it may repeat them, all or
                    // the last, and is not added twice.
                    if done && pieces {
                        if delta.starts_with(r.so_far.as_str()) {
                            r.so_far = delta.to_string();
                        } else if !r.so_far.ends_with(delta) {
                            r.so_far.push_str(delta);
                        }
                    } else {
                        r.so_far.push_str(delta);
                        if !done {
                            r.step = Some((at, true));
                        }
                    }
                    return true;
                }
                _ => {}
            }
        }
        Some("result") => {
            let res = v.get("result").unwrap_or(&serde_json::Value::Null);
            let rs = |k: &str| res.get(k).and_then(|x| x.as_str());
            let error = rs("error").unwrap_or("").trim();
            r.tokens = (res.pointer("/usage/input_tokens").and_then(|x| x.as_i64()).unwrap_or(0), res.pointer("/usage/output_tokens").and_then(|x| x.as_i64()).unwrap_or(0));
            if rs("status") == Some("SUCCESS") && error.is_empty() {
                r.result = Some(rs("response").unwrap_or("").trim().to_string());
            } else {
                r.limited |= limit_words_in(error);
                r.failed = Some(format!("{}: {}", rs("status").unwrap_or("?"), error.chars().take(200).collect::<String>()));
            }
        }
        _ => {}
    }
    false
}

/// One line of Grok Build's `--output-format streaming-json` output, as
/// its user guide shows it (read 2026-12-03, docs/user-guide/
/// 14-headless-mode.md in xai-org/grok-build): `text` pieces, `tool_call`,
/// `end` last with the usage, or `error` with a message. NOT RUN against
/// a real, signed-in Grok Build: it is not on the computer this was
/// written on. It reports token counts and no plan limits, so no usage is
/// kept for it.
fn read_grok(r: &mut Reading, line: &str) -> bool {
    let Ok(v) = serde_json::from_str::<serde_json::Value>(line.trim()) else { return false };
    let s = |p: &str| v.pointer(p).and_then(|x| x.as_str());
    match s("/type") {
        Some("text") => {
            let piece = s("/data").unwrap_or("");
            if !piece.is_empty() {
                r.so_far.push_str(piece);
                return true;
            }
        }
        Some("tool_call") => r.used_tools.push(s("/toolName").unwrap_or("").to_string()),
        Some("end") => {
            r.tokens = (v.pointer("/usage/input_tokens").and_then(|x| x.as_i64()).unwrap_or(0), v.pointer("/usage/output_tokens").and_then(|x| x.as_i64()).unwrap_or(0));
            r.model = v.get("modelUsage").and_then(|m| m.as_object()).and_then(|m| m.keys().next().cloned());
            if r.failed.is_none() {
                r.result = Some(r.so_far.trim().to_string());
            }
        }
        Some("error") => {
            let message = s("/message").unwrap_or("error");
            r.limited |= limit_words_in(message);
            r.failed = Some(message.chars().take(200).collect());
        }
        _ => {}
    }
    false
}

/// What an app is handed on its input with Jelly's instructions ahead of
/// the prompt: Antigravity takes one message as a JSON line, the others
/// take the text as it is.
fn input_for(engine: Engine, system: &str, prompt: &str) -> Vec<u8> {
    let text = format!("{system}\n\n{prompt}");
    match engine {
        Engine::Gemini => format!("{}\n", serde_json::json!({ "event": "user", "message": { "content": text } })).into_bytes(),
        _ => text.into_bytes(),
    }
}

/// Antigravity's own tools are held to what needs no OK: in its default
/// mode, with nobody there to approve, anything that writes or runs is
/// refused and the run goes on (its headless documentation). The
/// terminal sandbox contains it further. Its documentation gives no flag
/// to keep a conversation from being saved.
fn gemini_args(model: Option<&str>, effort: Option<&str>) -> Vec<String> {
    let mut args: Vec<String> = ["--input-format", "stream-json", "--output-format", "stream-json", "--mode", "default", "--sandbox", "--disable-slash-commands"].map(String::from).to_vec();
    if let Some(m) = model {
        args.extend(["--model".to_string(), m.to_string()]);
    }
    if let Some(e) = effort {
        args.extend(["--effort".to_string(), e.to_string()]);
    }
    args
}

/// Grok Build's own tools: a to-do may look things up on the web, an
/// answer may not; nothing may run a command, write, edit, read the
/// person's files, start a helper of its own or reach another server.
/// Every flag is one its user guide lists for headless runs. It keeps
/// each run as a session; the guide gives no flag against that.
fn grok_args(prompt_file: &str, turns: usize, web: bool, model: Option<&str>, effort: Option<&str>) -> Vec<String> {
    let mut args: Vec<String> = vec!["--prompt-file".into(), prompt_file.into()];
    args.extend(["--output-format", "streaming-json", "--no-auto-update", "--no-memory", "--max-turns"].map(String::from));
    args.push(turns.to_string());
    args.extend(["--permission-mode", "dontAsk", "--disallowed-tools", "Agent"].map(String::from));
    for rule in ["Bash", "Edit", "Write", "Read", "Grep", "MCPTool"] {
        args.extend(["--deny".to_string(), rule.to_string()]);
    }
    if web {
        args.extend(["--tools".to_string(), "web_search,web_fetch".to_string()]);
    } else {
        args.extend(["--disable-web-search".to_string(), "--deny".to_string(), "WebFetch".to_string()]);
    }
    if let Some(m) = model {
        args.extend(["-m".to_string(), m.to_string()]);
    }
    if let Some(e) = effort {
        args.extend(["--effort".to_string(), e.to_string()]);
    }
    args
}

/// The first JSON value in an answer, as written: any words or code
/// fence around it are dropped.
pub fn first_json(text: &str) -> Option<String> {
    let mut from = 0;
    while let Some(at) = text[from..].find(['{', '[']) {
        let start = from + at;
        let mut values = serde_json::Deserializer::from_str(&text[start..]).into_iter::<serde_json::Value>();
        if let Some(Ok(_)) = values.next() {
            return Some(text[start..start + values.byte_offset()].to_string());
        }
        from = start + 1;
    }
    None
}

// ---- one request ---------------------------------------------------------------------

/// Jelly's memory tools the app may use: reads only. The relay also has
/// `start_task`, `hand_in_result` and `tell_jelly`, which change things
/// and are refused here.
const READ_TOOLS: &[&str] = &["search_memory", "read_memory", "lookup_person", "related_memories", "recent_activity", "recent_notes", "how_they_work", "calendar", "documents", "mail", "whats_true_now", "list_tasks", "list_people", "list_mail"];
const WRITE_TOOLS: &[&str] = &["start_task", "hand_in_result", "tell_jelly"];

fn tool_names(tools: &[&str]) -> String {
    tools.iter().map(|t| format!("mcp__{SERVER}__{t}")).collect::<Vec<_>>().join(",")
}

/// Said to the app with Ask Jelly's instructions, which were written for
/// tools Jelly runs itself: the acting tools among those (drafting,
/// sending, opening, starting jobs) do not exist in these engines yet.
fn tools_sentence(have: bool) -> String {
    if have {
        format!(
            "The only tools you have here are these, for reading the person's memory: {}. Each is named with mcp__{SERVER}__ in front. Any other tool named above does not exist here: never call one or say you used one. If the person asks for something only such a tool could do, say it is not available while Jelly thinks with their own AI app.",
            READ_TOOLS.join(", ")
        )
    } else {
        "You have no tools here. Answer from what is given above. Any tool named above does not exist here: never say you used one. If the person asks for something only a tool could do, say it is not available while Jelly thinks with their own AI app.".to_string()
    }
}

const JSON_ONLY: &str = "Reply with one JSON value only. No words before or after it and no code fence.";

/// A cold start cannot meet the short budgets some checks have.
const AT_LEAST: Duration = Duration::from_secs(60);
const TOOL_TURNS: usize = 8;
const CHECK_PURPOSE: &str = "own_ai_check";

struct Ask<'a> {
    system: &'a str,
    prompt: &'a str,
    purpose: &'static str,
    wants_json: bool,
    jpeg: Option<&'a [u8]>,
    /// Offer the memory tools.
    tools: bool,
    /// The words so far, as they are written; false ends the answer there.
    on_text: Option<&'a dyn Fn(&str) -> bool>,
    stop: Option<&'a dyn Fn() -> bool>,
    limit: Duration,
    /// Ask this app whether or not it is the one in use (`check`).
    engine: Option<Engine>,
}

impl<'a> Ask<'a> {
    fn new(system: &'a str, prompt: &'a str, purpose: &'static str) -> Self {
        Ask { system, prompt, purpose, wants_json: false, jpeg: None, tools: false, on_text: None, stop: None, limit: crate::deliberation::GENERATE_TIMEOUT, engine: None }
    }
}

fn fail(words: impl Into<String>) -> DeliberationError {
    DeliberationError(words.into())
}

fn ask(a: Ask) -> Result<String, DeliberationError> {
    let engine = a.engine.or_else(chosen).ok_or_else(|| fail(crate::own_ai::ADD_YOUR_AI))?;
    let name = engine.says();
    let foreground = waited_for(a.purpose);
    if !foreground && limited_until_of(engine).is_some() {
        return Err(fail("Background work is waiting: the AI app reached its usage limit."));
    }
    // The last pass before anything leaves, and no prompt names.
    let scrubbed = crate::scrub::for_model(a.prompt);
    let prompt = crate::prompts::plain(&scrubbed).into_owned();
    let mut system = crate::prompts::plain(a.system).into_owned();
    let Some(bin) = binary(engine) else {
        return Err(fail(not_here(engine)));
    };
    // Their documentation gives these two a picture by no way Jelly can
    // use for one request: said plainly, never sent elsewhere instead.
    if a.jpeg.is_some() && matches!(engine, Engine::Gemini | Engine::Grok) {
        return Err(fail(format!("{name} can't look at pictures here. Pick Claude or ChatGPT in Settings \u{203a} How Jelly thinks for that.")));
    }
    let relay = if a.tools && engine == Engine::Claude { relay() } else { None };
    if a.tools {
        system = format!("{system}\n\n{}", tools_sentence(relay.is_some()));
    }
    if a.wants_json {
        system = format!("{system}\n\n{JSON_ONLY}");
    }
    let tier = tier_for(a.purpose);
    let (model, effort) = picked(engine);
    let model = model_arg(engine, tier, model.as_deref());
    let effort = effort_arg(tier, effort.as_deref());

    let Some(_pass) = GATE.enter(foreground, PATIENCE) else {
        return Err(fail("Background work is waiting: the AI app is busy."));
    };
    crate::egress::note_text(a.purpose, false, engine.provider(), &format!("{}{}", crate::egress::render_simple(&system, &prompt), if a.jpeg.is_some() { "\n[a picture]" } else { "" }));
    let started_ms = crate::jobs::now_ms() as i64;
    let started = Instant::now();
    let limit = a.limit.max(AT_LEAST);
    let cannot_start = |e: std::io::Error| {
        println!("[own-ai] {} could not be started: {e}", engine.name());
        fail(format!("{name} didn't start. Check it is installed, then try again."))
    };

    let mut reading = Reading::default();
    let ran = {
        let mut on_line = |line: &str| {
            let grew = read_line(engine, &mut reading, line);
            match (grew, a.on_text) {
                (true, Some(show)) => show(&reading.so_far),
                _ => true,
            }
        };
        match engine {
            Engine::Claude => {
                let system_file = Private::write("instructions.txt", system.as_bytes()).map_err(cannot_start)?;
                // Always the stream: only there does the app report how
                // much of the plan is used (seen live, 2026-12-02).
                let mut args: Vec<String> = ["-p", "--output-format", "stream-json", "--verbose"].map(String::from).to_vec();
                if a.on_text.is_some() {
                    args.push("--include-partial-messages".into());
                }
                args.extend(["--no-session-persistence", "--max-turns"].map(String::from));
                args.push(if relay.is_some() { TOOL_TURNS.to_string() } else { "1".into() });
                // None of the app's own tools, and no server but Jelly's.
                args.extend(["--tools", "", "--strict-mcp-config", "--setting-sources", "project"].map(String::from));
                let mut config_file = None;
                if let Some(relay) = &relay {
                    let config = serde_json::json!({ "mcpServers": { SERVER: { "command": relay.to_string_lossy(), "args": ["--as", "Jelly"] } } });
                    let file = Private::write("memory.json", config.to_string().as_bytes()).map_err(cannot_start)?;
                    args.extend(["--mcp-config".to_string(), file.arg(), "--allowedTools".to_string(), tool_names(READ_TOOLS), "--disallowedTools".to_string(), tool_names(WRITE_TOOLS)]);
                    config_file = Some(file);
                }
                if let Some(m) = &model {
                    args.extend(["--model".to_string(), m.clone()]);
                }
                if let Some(e) = &effort {
                    args.extend(["--effort".to_string(), e.clone()]);
                }
                args.extend(["--system-prompt-file".to_string(), system_file.arg()]);
                let stdin = match a.jpeg {
                    Some(jpeg) => {
                        use base64::Engine as _;
                        args.extend(["--input-format".to_string(), "stream-json".to_string()]);
                        let message = serde_json::json!({ "type": "user", "message": { "role": "user", "content": [
                            { "type": "text", "text": prompt },
                            { "type": "image", "source": { "type": "base64", "media_type": "image/jpeg", "data": base64::engine::general_purpose::STANDARD.encode(jpeg) } }
                        ] } });
                        format!("{message}\n").into_bytes()
                    }
                    None => prompt.clone().into_bytes(),
                };
                let ran = run(command(engine, &bin, &args), stdin, limit, a.stop, &mut on_line).map_err(cannot_start);
                drop((system_file, config_file));
                ran?
            }
            Engine::Codex => {
                // NOT RUN against a real, signed-in Codex (see
                // `read_codex`): every flag is one its documentation
                // lists for `codex exec`. Read-only, no repository needed,
                // no session kept. Jelly's memory tools are not offered to
                // it here.
                let mut args: Vec<String> = vec!["exec".into()];
                let mut picture = None;
                if let Some(jpeg) = a.jpeg {
                    let file = Private::write("picture.jpg", jpeg).map_err(cannot_start)?;
                    args.extend(["-i".to_string(), file.arg()]);
                    picture = Some(file);
                }
                args.extend(["--json", "-s", "read-only", "--skip-git-repo-check", "--ephemeral"].map(String::from));
                if let Some(m) = &model {
                    args.extend(["-m".to_string(), m.clone()]);
                }
                if let Some(e) = &effort {
                    args.extend(["-c".to_string(), format!("model_reasoning_effort=\"{e}\"")]);
                }
                // The prompt is read from its input, instructions first.
                args.push("-".into());
                let stdin = format!("{system}\n\n{prompt}").into_bytes();
                let ran = run(command(engine, &bin, &args), stdin, limit, a.stop, &mut on_line).map_err(cannot_start);
                drop(picture);
                ran?
            }
            Engine::Gemini => {
                // NOT RUN against a real, signed-in Antigravity (see
                // `read_gemini`): one message on its input, then its input
                // closes, which ends the session.
                let args = gemini_args(model.as_deref(), effort.as_deref());
                run(command(engine, &bin, &args), input_for(engine, &system, &prompt), limit, a.stop, &mut on_line).map_err(cannot_start)?
            }
            Engine::Grok => {
                // NOT RUN against a real, signed-in Grok Build (see
                // `read_grok`): the prompt goes in a private file, not on
                // its command line.
                let file = Private::write("prompt.txt", &input_for(engine, &system, &prompt)).map_err(cannot_start)?;
                let args = grok_args(&file.arg(), 1, false, model.as_deref(), effort.as_deref());
                let ran = run(command(engine, &bin, &args), Vec::new(), limit, a.stop, &mut on_line).map_err(cannot_start);
                drop(file);
                ran?
            }
        }
    };

    note_usage(engine, &reading.windows);
    if ran.stopped {
        return Err(fail(crate::openai::STOPPED_ERROR));
    }
    if reading.limited {
        note_limit(engine, reading.resets_at);
        return Err(fail(limit_sentence_of(engine)));
    }
    // Ended on purpose by the reader of the words: what came is the answer.
    let text = if ran.cut { Some(reading.so_far.clone()) } else { reading.result.clone().filter(|_| ran.exit_ok && reading.failed.is_none()) };
    let Some(text) = text.filter(|t| !t.trim().is_empty()) else {
        let why = if ran.timed_out { "timed out".to_string() } else { reading.failed.clone().unwrap_or_else(|| format!("exit ok {}, no answer; {}", ran.exit_ok, ran.stderr.trim().chars().take(300).collect::<String>())) };
        println!("[own-ai] {} ({}) failed: {why}", a.purpose, engine.name());
        crate::usage::note_reasoning_failure(&why);
        return Err(fail(if ran.timed_out { format!("{name} took too long to answer. Try again.") } else { format!("{name} didn't answer. Check that it is signed in, then try again.") }));
    };
    clear_limit(engine);
    SIGNED_OUT.store(false, Ordering::Relaxed);
    let text = if a.wants_json {
        first_json(&text).ok_or_else(|| {
            println!("[own-ai] {} ({}): the answer held no JSON", a.purpose, engine.name());
            fail(format!("{name} didn't answer in the form Jelly asked for."))
        })?
    } else {
        // Prose is Jelly's own words.
        crate::openai::plain_dashes(text.trim())
    };
    let answered = reading.model.clone().or(model.clone()).unwrap_or_else(|| "default".into());
    println!("[own-ai] {} ({}, {answered}): {} in, {} out, {} ms{}", a.purpose, engine.name(), reading.tokens.0, reading.tokens.1, started.elapsed().as_millis(), if reading.used_tools.is_empty() { String::new() } else { format!(", tools {}", reading.used_tools.join(" ")) });
    crate::usage::note_reasoning_success();
    crate::usage::note_last_backend(engine.id(), &answered, a.purpose);
    if crate::answers::enabled() {
        crate::answers::note(crate::answers::Answer {
            purpose: a.purpose.to_string(),
            at_ms: started_ms,
            model_asked: model.unwrap_or_else(|| "default".into()),
            model_answered: answered,
            system_sha: crate::answers::sha(&system),
            user_prompt: prompt,
            ok: crate::answers::usable(&text, a.wants_json),
            response: text.clone(),
            prompt_tokens: reading.tokens.0,
            completion_tokens: reading.tokens.1,
            latency_ms: started.elapsed().as_millis() as i64,
            ..Default::default()
        });
    }
    Ok(text)
}

/// One line of whichever app's output.
fn read_line(engine: Engine, r: &mut Reading, line: &str) -> bool {
    match engine {
        Engine::Claude => read_claude(r, line),
        Engine::Codex => read_codex(r, line),
        Engine::Gemini => read_gemini(r, line),
        Engine::Grok => read_grok(r, line),
    }
}

/// What is said when the app is not on this computer.
fn not_here(engine: Engine) -> String {
    format!("{}'s command-line app isn't on {}.", engine.says(), crate::os_words::here())
}

/// One real, tiny question to one app, in use or not: the proof it
/// answers on the person's plan.
fn check(engine: Engine) -> Result<String, DeliberationError> {
    ask(Ask { engine: Some(engine), ..Ask::new("Answer in one word.", "Reply with the single word ready.", CHECK_PURPOSE) })
}

/// Text or JSON from instructions and a prompt.
pub fn complete(system: &str, prompt: &str, purpose: &'static str, wants_json: bool) -> Result<String, DeliberationError> {
    ask(Ask { wants_json, ..Ask::new(system, prompt, purpose) })
}

/// The same about a picture.
pub fn complete_with_image(system: &str, prompt: &str, jpeg: &[u8], purpose: &'static str, wants_json: bool) -> Result<String, DeliberationError> {
    ask(Ask { wants_json, jpeg: Some(jpeg), ..Ask::new(system, prompt, purpose) })
}

/// An Ask Jelly answer: the memory tools through the app's own relay when
/// `tools`, the words handed to `sink` as they are written (all of them so
/// far, each time), ended when `stop` says so.
pub fn answer(system: &str, prompt: &str, purpose: &'static str, tools: bool, sink: Option<&dyn Fn(&str)>, stop: &dyn Fn() -> bool) -> Result<String, DeliberationError> {
    let show = |so_far: &str| {
        if let Some(sink) = sink {
            sink(so_far);
        }
        true
    };
    ask(Ask { tools, on_text: sink.is_some().then_some(&show as &dyn Fn(&str) -> bool), stop: Some(stop), ..Ask::new(system, prompt, purpose) })
}

/// A streamed answer with no tools, for the live meeting helper:
/// `on_text` gets the words so far and may end the answer by saying false.
pub fn stream(system: &str, prompt: &str, purpose: &'static str, on_text: &dyn Fn(&str) -> bool) -> Result<String, DeliberationError> {
    ask(Ask { on_text: Some(on_text), limit: AT_LEAST, ..Ask::new(system, prompt, purpose) })
}

// ---- one whole to-do (local_runner.rs) -------------------------------------------------

/// The app's own tools a to-do may use: looking things up, nothing else.
/// No file is written, no command is run and nothing is edited.
const TASK_OWN_TOOLS: &str = "WebSearch,WebFetch";
/// The relay's writes a to-do needs: it says it started, and hands in.
const TASK_WRITE_TOOLS: &[&str] = &["start_task", "hand_in_result"];
const TASK_TURNS: usize = 30;

/// The app for one to-do, found on the caller's thread.
pub(crate) struct TaskSetup {
    pub engine: Engine,
    bin: PathBuf,
    relay: Option<PathBuf>,
    model: Option<String>,
    effort: Option<String>,
    /// Whether it may say it started a to-do and hand one in. An agent's
    /// chat (`local_agents.rs`) has no to-do: it only reads.
    hand_in: bool,
}

impl TaskSetup {
    /// Whether Jelly's tools reach the app in this run.
    pub fn has_relay(&self) -> bool {
        self.relay.is_some()
    }

    /// For an agent's chat: Jelly's reading tools only, and none when the
    /// person switched its memory off.
    pub(crate) fn for_chat(mut self, memory: bool) -> Self {
        self.hand_in = false;
        if !memory {
            self.relay = None;
        }
        self
    }

    fn writes(&self) -> &'static [&'static str] {
        if self.hand_in { TASK_WRITE_TOOLS } else { &[] }
    }
}

/// Finds the chosen app for a to-do. Refused, in words for the person,
/// when no AI app is chosen, it is not here, or its limit is reached.
pub(crate) fn task_setup() -> Result<TaskSetup, String> {
    let engine = chosen().ok_or(crate::own_ai::ADD_YOUR_AI)?;
    if limited_until_of(engine).is_some() {
        return Err(limit_sentence_of(engine));
    }
    let bin = binary(engine).ok_or_else(|| not_here(engine))?;
    let (model, effort) = picked(engine);
    // The person's own work: their model and effort, as their answers get.
    let relay = if engine.takes_relay() { relay() } else { None };
    Ok(TaskSetup { engine, bin, relay, model: model_arg(engine, Tier::Flagship, model.as_deref()), effort: effort_arg(Tier::Flagship, effort.as_deref()), hand_in: true })
}

/// How a to-do's run ended. At most one of the flags is set.
#[derive(Default, Debug)]
pub(crate) struct TaskRan {
    /// The app's closing words, when it ended well.
    pub answer: Option<String>,
    pub limited: bool,
    pub timed_out: bool,
    pub stopped: bool,
    /// Other requests held the app for too long: it was never started.
    pub busy: bool,
    pub could_not_start: bool,
}

/// `system_file` is Claude's instructions file, or Grok's prompt file
/// with the instructions ahead of the brief.
fn task_args(setup: &TaskSetup, system_file: Option<&str>, config_file: Option<&str>) -> Vec<String> {
    let mut args: Vec<String> = Vec::new();
    match setup.engine {
        Engine::Claude => {
            args.extend(["-p", "--output-format", "stream-json", "--verbose", "--no-session-persistence", "--max-turns"].map(String::from));
            args.push(TASK_TURNS.to_string());
            // Looking things up only, and no server but Jelly's.
            args.extend(["--tools", TASK_OWN_TOOLS, "--strict-mcp-config", "--setting-sources", "project"].map(String::from));
            let mut allowed = TASK_OWN_TOOLS.to_string();
            if let Some(file) = config_file {
                let writes = setup.writes();
                allowed = if writes.is_empty() { format!("{},{allowed}", tool_names(READ_TOOLS)) } else { format!("{},{},{allowed}", tool_names(READ_TOOLS), tool_names(writes)) };
                let refused: Vec<&str> = WRITE_TOOLS.iter().copied().filter(|t| !writes.contains(t)).collect();
                args.extend(["--mcp-config".to_string(), file.to_string(), "--disallowedTools".to_string(), tool_names(&refused)]);
            }
            args.extend(["--allowedTools".to_string(), allowed]);
            if let Some(m) = &setup.model {
                args.extend(["--model".to_string(), m.clone()]);
            }
            if let Some(e) = &setup.effort {
                args.extend(["--effort".to_string(), e.clone()]);
            }
            if let Some(file) = system_file {
                args.extend(["--system-prompt-file".to_string(), file.to_string()]);
            }
        }
        Engine::Codex => {
            // NOT RUN against a real, signed-in Codex (see `read_codex`).
            // It may read and may not write, and of the relay's tools it
            // is given the same ones Claude is, through the allow list
            // its settings document for a server.
            args.extend(["exec", "--json", "-s", "read-only", "--skip-git-repo-check", "--ephemeral"].map(String::from));
            if let Some(relay) = &setup.relay {
                let quoted = |v: serde_json::Value| v.to_string();
                let allowed: Vec<&str> = READ_TOOLS.iter().chain(setup.writes()).copied().collect();
                args.extend(["-c".to_string(), format!("mcp_servers.{SERVER}.command={}", quoted(serde_json::json!(relay.to_string_lossy())))]);
                args.extend(["-c".to_string(), format!("mcp_servers.{SERVER}.args={}", quoted(serde_json::json!(["--as", setup.engine.name()])))]);
                args.extend(["-c".to_string(), format!("mcp_servers.{SERVER}.enabled_tools={}", quoted(serde_json::json!(allowed)))]);
            }
            if let Some(m) = &setup.model {
                args.extend(["-m".to_string(), m.clone()]);
            }
            if let Some(e) = &setup.effort {
                args.extend(["-c".to_string(), format!("model_reasoning_effort=\"{e}\"")]);
            }
            args.push("-".into());
        }
        // NOT RUN against the real apps (see `read_gemini`, `read_grok`).
        // No relay: Jelly's tools are not given to them.
        Engine::Gemini => args = gemini_args(setup.model.as_deref(), setup.effort.as_deref()),
        Engine::Grok => args = grok_args(system_file.unwrap_or_default(), TASK_TURNS, true, setup.model.as_deref(), setup.effort.as_deref()),
    }
    args
}

/// Runs the app on one to-do to its end: background work, one run at a
/// time and no background request beside it, ended at `limit` and when
/// `stop` says so. A request the person waits for still goes ahead, as
/// its own short start of the app. The
/// relay is named after the app, so what it hands in shows under its own
/// name and under the switches the person set for it.
pub(crate) fn run_task(setup: &TaskSetup, system: &str, prompt: &str, limit: Duration, stop: &dyn Fn() -> bool) -> TaskRan {
    let (engine, name) = (setup.engine, setup.engine.name());
    let prompt = crate::prompts::plain(&crate::scrub::for_model(prompt)).into_owned();
    let system = crate::prompts::plain(system).into_owned();
    // In line behind what people wait for, giving up as other background work does.
    let waiting = Instant::now();
    let _pass = loop {
        if stop() {
            return TaskRan { stopped: true, ..Default::default() };
        }
        if waiting.elapsed() >= PATIENCE {
            return TaskRan { busy: true, ..Default::default() };
        }
        if let Some(pass) = GATE.enter_run(Duration::from_millis(500)) {
            break pass;
        }
    };
    if limited_until_of(engine).is_some() {
        return TaskRan { limited: true, ..Default::default() };
    }
    crate::egress::note_text(TASK_PURPOSE, false, engine.provider(), &crate::egress::render_simple(&system, &prompt));
    let started = Instant::now();
    let mut reading = Reading::default();
    let mut on_line = |line: &str| {
        read_line(engine, &mut reading, line);
        true
    };
    let ran = match engine {
        Engine::Claude => (|| {
            let system_file = Private::write("instructions.txt", system.as_bytes())?;
            let config_file = match &setup.relay {
                Some(relay) => Some(Private::write("memory.json", serde_json::json!({ "mcpServers": { SERVER: { "command": relay.to_string_lossy(), "args": ["--as", name] } } }).to_string().as_bytes())?),
                None => None,
            };
            let args = task_args(setup, Some(&system_file.arg()), config_file.as_ref().map(Private::arg).as_deref());
            run_known(background_command(engine, &setup.bin, &args), prompt.clone().into_bytes(), limit, Some(stop), &mut on_line, Some(&TASK_CHILD))
        })(),
        Engine::Codex | Engine::Gemini => run_known(background_command(engine, &setup.bin, &task_args(setup, None, None)), input_for(engine, &system, &prompt), limit, Some(stop), &mut on_line, Some(&TASK_CHILD)),
        Engine::Grok => (|| {
            let file = Private::write("prompt.txt", &input_for(engine, &system, &prompt))?;
            run_known(background_command(engine, &setup.bin, &task_args(setup, Some(&file.arg()), None)), Vec::new(), limit, Some(stop), &mut on_line, Some(&TASK_CHILD))
        })(),
    };
    let ran = match ran {
        Ok(ran) => ran,
        Err(e) => {
            println!("[own-ai] {name} could not be started for a to-do: {e}");
            return TaskRan { could_not_start: true, ..Default::default() };
        }
    };
    let tools = if reading.used_tools.is_empty() { String::new() } else { format!(", tools {}", reading.used_tools.join(" ")) };
    note_usage(engine, &reading.windows);
    if ran.stopped {
        return TaskRan { stopped: true, ..Default::default() };
    }
    if reading.limited {
        note_limit(engine, reading.resets_at);
        return TaskRan { limited: true, ..Default::default() };
    }
    if ran.timed_out {
        println!("[own-ai] {TASK_PURPOSE} ({name}) ran out of time after {} s{tools}", started.elapsed().as_secs());
        return TaskRan { timed_out: true, ..Default::default() };
    }
    let answer = reading.result.clone().filter(|t| ran.exit_ok && reading.failed.is_none() && !t.trim().is_empty());
    match &answer {
        Some(_) => {
            clear_limit(engine);
            SIGNED_OUT.store(false, Ordering::Relaxed);
            crate::usage::note_reasoning_success();
            println!("[own-ai] {TASK_PURPOSE} ({name}): {} in, {} out, {} s{tools}", reading.tokens.0, reading.tokens.1, started.elapsed().as_secs());
        }
        None => {
            let why = reading.failed.clone().unwrap_or_else(|| format!("exit ok {}, no answer; {}", ran.exit_ok, ran.stderr.trim().chars().take(300).collect::<String>()));
            println!("[own-ai] {TASK_PURPOSE} ({name}) failed: {why}{tools}");
            crate::usage::note_reasoning_failure(&why);
        }
    }
    TaskRan { answer, ..Default::default() }
}

const TASK_PURPOSE: &str = "local_run";

/// The app running a to-do now, by process id (0 when none): one at a time.
static TASK_CHILD: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

/// Smart Jelly is closing: the app at work on a to-do goes with it, so it
/// does not keep using the person's plan with nobody to hand in to.
pub(crate) fn end_task_now() {
    let pid = TASK_CHILD.swap(0, Ordering::SeqCst);
    if pid == 0 {
        return;
    }
    #[cfg(unix)]
    unsafe {
        libc::kill(-(pid as i32), libc::SIGKILL);
    }
    #[cfg(windows)]
    crate::win_shell::end_process(pid, true);
}

/// A test elsewhere stands the app in, on its own thread.
#[cfg(test)]
pub(crate) fn test_use(engine: Engine, bin: PathBuf, relay: Option<PathBuf>) {
    TEST.with(|t| *t.borrow_mut() = Some(TestSetup { engine, bin, relay }));
    Engine::ALL.into_iter().for_each(|e| set_picked(e, "", ""));
}

#[cfg(test)]
pub(crate) fn test_clear() {
    TEST.with(|t| *t.borrow_mut() = None);
    TEST_BINS.with(|t| *t.borrow_mut() = None);
    Engine::ALL.into_iter().for_each(clear_limit);
}

/// Stand-ins for several apps at once, on this thread; which one is in
/// use follows `own_ai::test_mode`.
#[cfg(test)]
pub(crate) fn test_use_all(bins: Vec<(Engine, PathBuf)>) {
    TEST.with(|t| *t.borrow_mut() = None);
    TEST_BINS.with(|t| *t.borrow_mut() = Some(bins));
    Engine::ALL.into_iter().for_each(|e| set_picked(e, "", ""));
}

/// The app said its limit is reached, for a test on this thread.
#[cfg(test)]
pub(crate) fn test_limit() {
    if let Some(engine) = chosen() {
        note_limit(engine, None);
    }
}

// ---- for the screens -----------------------------------------------------------------

#[derive(serde::Serialize, Debug, Clone)]
pub struct EngineRow {
    pub id: &'static str,
    pub name: &'static str,
    /// The app is on this computer; for the key, one is saved.
    pub found: bool,
    pub signed_in: bool,
    /// The plan the app says it is signed in to, in its words.
    pub account: Option<String>,
    pub in_use: bool,
    pub note: Option<String>,
}

fn row_for(tool: &crate::coding::Tool, in_use: bool) -> EngineRow {
    let note = if !tool.found {
        Some(format!("{} isn't installed on {}.", tool.name, crate::os_words::here()))
    } else {
        match tool.signed_in {
            Some(true) => None,
            Some(false) => Some(format!("Sign in to {} first.", tool.name)),
            None => Some(format!("Jelly couldn't tell if {} is signed in.", tool.name)),
        }
    };
    EngineRow { id: tool.id, name: tool.name, found: tool.found, signed_in: tool.signed_in == Some(true), account: tool.plan.clone(), in_use, note }
}

/// The choices for "Choose your AI". The sign-in is the app's own report
/// (`coding_setup::sign_in`, kept a minute), never read from its files.
/// `fresh` ("Check again") asks each app anew.
#[tauri::command(async)]
pub fn own_ai_engines(fresh: Option<bool>) -> Vec<EngineRow> {
    if fresh == Some(true) {
        crate::coding_setup::forget_sign_ins();
        *FOUND.lock().unwrap() = None;
    }
    let with = crate::own_ai::thinks_with();
    let mut rows: Vec<EngineRow> = crate::coding::tools()
        .iter()
        .map(|t| {
            let in_use = with.and_then(Engine::of).is_some_and(|e| e.id() == t.id);
            if in_use {
                SIGNED_OUT.store(t.signed_in == Some(false), Ordering::Relaxed);
            }
            row_for(t, in_use)
        })
        .collect();
    let key = crate::backend::own_openai_key_saved();
    rows.push(EngineRow { id: "key", name: "Your own key", found: key, signed_in: key, account: None, in_use: with == Some(ThinksWith::Key), note: (!key).then(|| "No key is added yet.".to_string()) });
    rows
}

#[derive(serde::Serialize, Debug)]
pub struct Switched {
    pub ok: bool,
    pub note: Option<String>,
}

// ---- the accounts: Claude, ChatGPT -------------------------------------------------------

/// How the person gets an account ready themselves. Jelly does none of it.
#[derive(serde::Serialize, Debug, Clone)]
pub struct How {
    pub title: String,
    pub steps: Vec<String>,
    /// The one command to copy, when there is one.
    pub command: Option<String>,
}

#[derive(serde::Serialize, Debug, Clone)]
pub struct AccountRow {
    pub id: &'static str,
    pub name: &'static str,
    /// "missing" or "found": the company's own app, on this computer.
    pub tool: &'static str,
    pub signed_in: bool,
    pub in_use: bool,
    /// The account's email or name, as the app's own status says it.
    pub who: Option<String>,
    pub plan: Option<String>,
    /// Present while the app is missing or signed out.
    pub how: Option<How>,
    pub usage: Option<Usage>,
}

fn how_for(engine: Engine, found: bool) -> How {
    let (says, here) = (engine.says(), crate::os_words::here());
    let (install, sign_in) = crate::coding_setup::commands_for(engine.id());
    let sign_in = sign_in.unwrap_or_default();
    let open = crate::os_words::by_os!("Open Terminal.", "Open PowerShell.").to_string();
    // Antigravity has no sign-in command: the app itself asks the first
    // time it opens, and stays open after (its install guide).
    let plan = match engine {
        Engine::Gemini => format!("Choose to sign in with Google, then sign in with your {says} plan in the browser that opens. When it is done, close the window."),
        _ => format!("Sign in with your {says} plan in the browser that opens."),
    };
    let back = "Come back here and press Check again.".to_string();
    if found {
        return How { title: format!("{says} isn't signed in on {here}"), steps: vec![open, "Paste the command below and press Return.".into(), plan, back], command: Some(sign_in.to_string()) };
    }
    let title = format!("{says} isn't set up on {here} yet");
    let then = format!("When it finishes, type {sign_in} and press Return.");
    // The install commands kept are a Mac's. On a PC the person gets the
    // app from its maker.
    match install.filter(|_| !cfg!(windows)) {
        Some(command) => How { title, steps: vec![open, format!("Paste the command below and press Return. It installs {says}'s own command-line app."), then, plan, back], command: Some(command.to_string()) },
        None => How { title, steps: vec![format!("Install {says}'s own command-line app from {says}'s website."), open, format!("Type {sign_in} and press Return."), plan, back], command: None },
    }
}

/// What one account's own app says of itself: asked of the app, never
/// read from its files, and no model is asked.
fn row_of(account: Account, engine: Engine) -> AccountRow {
    let found = binary(engine);
    let said = found.as_deref().map(|bin| {
        // A test asks its stand-in each time: the kept answer is one for
        // the whole process.
        if cfg!(test) { crate::coding_setup::ask_sign_in(engine.id(), bin, &crate::coding::tool_path()) } else { crate::coding_setup::sign_in(engine.id(), bin, &crate::coding::tool_path()) }
    });
    // A key is not the person's plan.
    let signed_in = said.as_ref().is_some_and(|s| s.signed_in == Some(true) && !s.key_only);
    let in_use = chosen() == Some(engine);
    if in_use {
        SIGNED_OUT.store(found.is_some() && said.as_ref().is_some_and(|s| s.signed_in == Some(false)), Ordering::Relaxed);
    }
    AccountRow {
        id: account.id(),
        name: account.name(),
        tool: if found.is_some() { "found" } else { "missing" },
        signed_in,
        in_use,
        who: said.as_ref().filter(|_| signed_in).and_then(|s| s.who.clone()),
        plan: said.as_ref().filter(|_| signed_in).and_then(|s| s.plan.clone()),
        how: (!signed_in).then(|| how_for(engine, found.is_some())),
        usage: usage_of(engine),
    }
}

fn account_rows() -> Vec<AccountRow> {
    Account::ALL.into_iter().filter_map(|a| a.engine().map(|e| row_of(a, e))).collect()
}

/// The AI plans this build can think with, each as its own app reports
/// it. `fresh` ("Check again") asks each app anew.
#[tauri::command(async)]
pub fn ai_accounts(fresh: Option<bool>) -> Vec<AccountRow> {
    if fresh == Some(true) {
        crate::coding_setup::forget_sign_ins();
        *FOUND.lock().unwrap() = None;
    }
    account_rows()
}

const NOT_A_CHOICE: &str = "That isn't one of the choices.";
const NOT_SAVED: &str = "That didn't save. Try again.";

fn save_choice(with: ThinksWith) -> Result<(), String> {
    crate::own_ai::set_engine(with).map_err(|e| {
        println!("[own-ai] {e}");
        NOT_SAVED.to_string()
    })?;
    *FOUND.lock().unwrap() = None;
    SIGNED_OUT.store(false, Ordering::Relaxed);
    Ok(())
}

/// Puts an account, or the key, in use, only after it answered one real
/// tiny question. When it does not answer, what thinks stays as it was.
fn switch(with: ThinksWith, key_saved: bool, check_key: &dyn Fn() -> Result<String, DeliberationError>) -> Result<Switched, String> {
    let no = |note: String| Ok(Switched { ok: false, note: Some(note) });
    match Engine::of(with) {
        Some(engine) => match check(engine) {
            Ok(_) => save_choice(with)?,
            Err(e) => return no(e.0),
        },
        None => {
            if !key_saved {
                return no("No key is added yet.".into());
            }
            // The key answers only while it is the choice, so it is the
            // choice for the length of the question.
            let before = crate::own_ai::thinks_with();
            save_choice(with)?;
            if check_key().is_err() {
                match before {
                    Some(was) => save_choice(was)?,
                    None => crate::own_ai::turn_off(),
                }
                return no("Your key didn't answer. Check it, then try again.".into());
            }
        }
    }
    changed();
    Ok(Switched { ok: true, note: None })
}

fn use_account(app: &tauri::AppHandle, storage: &Storage, id: &str) -> Result<Switched, String> {
    let with = match id {
        "key" => ThinksWith::Key,
        other => Account::parse(other).and_then(Account::with).ok_or(NOT_A_CHOICE)?,
    };
    let before = crate::own_ai::thinks_with();
    if with == ThinksWith::Key {
        crate::own_ai::load_keys(storage);
    }
    let did = switch(with, crate::backend::own_openai_key_saved(), &|| crate::openai::generate_text("Answer in one word.", "Reply with the single word ready.", CHECK_PURPOSE))?;
    if did.ok {
        // The mode is new here: its own data folder, as `use_own_ai`.
        if before.is_none() && !crate::backend::is_hosted() && crate::accounts::place_local() == crate::accounts::Switch::Restart {
            println!("[own-ai] switching to this mode's own data folder");
            app.restart();
        }
        crate::own_ai::start_here(app, storage);
    }
    Ok(did)
}

/// Uses one account ("claude", "chatgpt") or the person's own key
/// ("key"). Among ready ones no restart is needed once the mode is on;
/// turning the mode on for the first time may restart the app into the
/// mode's own data folder, as `use_own_ai` does, and then this never
/// answers.
#[tauri::command(async)]
pub fn ai_account_use(app: tauri::AppHandle, storage: State<Storage>, id: String) -> Result<Switched, String> {
    use_account(&app, &storage, &id)
}

/// The earlier name for `ai_account_use`, with one difference today's
/// screens rely on: the key becomes the choice before one is added,
/// since adding it is their next step.
#[tauri::command(async)]
pub fn set_own_ai_engine(app: tauri::AppHandle, storage: State<Storage>, id: String) -> Result<Switched, String> {
    if id == "key" {
        crate::own_ai::load_keys(&storage);
        if !crate::backend::own_openai_key_saved() {
            save_choice(ThinksWith::Key)?;
            changed();
            return Ok(Switched { ok: false, note: Some(crate::own_ai::ADD_YOUR_AI.to_string()) });
        }
    }
    use_account(&app, &storage, &id)
}

#[derive(serde::Serialize, Debug)]
pub struct Choice {
    pub value: &'static str,
    pub label: &'static str,
    pub note: Option<&'static str>,
}

#[derive(serde::Serialize, Debug)]
pub struct Options {
    /// "claude", "codex" or "key"; None when the mode is off.
    pub engine: Option<&'static str>,
    /// "" is unset.
    pub model: String,
    pub effort: String,
    pub models: Vec<Choice>,
    pub efforts: Vec<Choice>,
}

fn choices(engine: Option<Engine>) -> (Vec<Choice>, Vec<Choice>) {
    let c = |value, label, note| Choice { value, label, note };
    match engine {
        Some(Engine::Claude) => (
            vec![
                c("sonnet", "Sonnet", Some("Balanced. This is what Jelly uses unless you pick another.")),
                c("opus", "Opus", Some("More capable. Uses more of your plan.")),
                c("haiku", "Haiku", Some("Fastest. Lightest on your plan.")),
                c("fable", "Fable", None),
                c("default", "Your app's own choice", Some("Whatever your Claude app is set to use.")),
            ],
            vec![c("", "Your app's own choice", None), c("low", "Low", None), c("medium", "Medium", None), c("high", "High", None), c("xhigh", "Extra high", None), c("max", "Maximum", None)],
        ),
        // The models and efforts its documentation names (read
        // 2026-12-02); which of them a plan may use is the app's to say.
        // Its highest effort is left out: it starts helpers of its own.
        Some(Engine::Codex) => (
            vec![
                c("", "Your app's own choice", Some("Whatever your ChatGPT app is set to use.")),
                c("gpt-6.2-sol", "Sol", Some("For everyday work.")),
                c("gpt-6.2-astra", "Astra", Some("For demanding work. Uses more of your plan.")),
                c("gpt-6.1-terra", "Terra", Some("For fast writing and visual work.")),
                c("gpt-6-luna", "Luna", Some("For focused, high-volume work.")),
            ],
            vec![c("", "Your app's own choice", None), c("low", "Low", None), c("medium", "Medium", None), c("high", "High", None), c("xhigh", "Extra high", None), c("max", "Maximum", None)],
        ),
        // Both take a model and an effort (read 2026-12-03), but their
        // documentation lists no model ids a plan can count on, and the
        // efforts a model accepts are its own: the app's own model, and
        // the three efforts every one of their thinking models lists.
        Some(Engine::Gemini) => (
            vec![c("", "Your app's own choice", Some("Whatever your Gemini app is set to use."))],
            vec![c("", "Your app's own choice", None), c("low", "Low", None), c("medium", "Medium", None), c("high", "High", None)],
        ),
        Some(Engine::Grok) => (
            vec![c("", "Your app's own choice", Some("Whatever your Grok app is set to use."))],
            vec![c("", "Your app's own choice", None), c("low", "Low", None), c("medium", "Medium", None), c("high", "High", None)],
        ),
        None => (Vec::new(), Vec::new()),
    }
}

/// The model and effort picked for one account, and what may be picked.
#[derive(serde::Serialize, Debug)]
pub struct AccountOptions {
    pub id: &'static str,
    /// "" is unset.
    pub model: String,
    pub effort: String,
    pub models: Vec<Choice>,
    pub efforts: Vec<Choice>,
}

fn engine_for(id: &str) -> Result<Engine, String> {
    Account::parse(id).and_then(Account::engine).ok_or_else(|| NOT_A_CHOICE.to_string())
}

fn account_options(storage: &Storage, engine: Engine) -> AccountOptions {
    let (models, efforts) = choices(Some(engine));
    let (model, effort) = option_keys(engine);
    AccountOptions { id: Account::of(engine).id(), model: storage.get_string_setting(model, ""), effort: storage.get_string_setting(effort, ""), models, efforts }
}

/// Saves one account's model and effort. Only a listed value is kept: it
/// goes on the app's command line.
fn save_account_options(storage: &Storage, engine: Engine, model: &str, effort: &str) -> Result<AccountOptions, String> {
    let (models, efforts) = choices(Some(engine));
    let (model, effort) = (model.trim(), effort.trim());
    if !(model.is_empty() || models.iter().any(|m| m.value == model)) || !efforts.iter().any(|e| e.value == effort) {
        return Err(NOT_A_CHOICE.into());
    }
    let (model_key, effort_key) = option_keys(engine);
    storage.set_string_setting(model_key, model);
    storage.set_string_setting(effort_key, effort);
    set_picked(engine, model, effort);
    changed();
    Ok(account_options(storage, engine))
}

#[tauri::command(async)]
pub fn ai_account_options(storage: State<Storage>, id: String) -> Result<AccountOptions, String> {
    Ok(account_options(&storage, engine_for(&id)?))
}

#[tauri::command(async)]
pub fn set_ai_account_options(storage: State<Storage>, id: String, model: String, effort: String) -> Result<AccountOptions, String> {
    save_account_options(&storage, engine_for(&id)?, &model, &effort)
}

fn options_now(storage: &Storage) -> Options {
    let with = crate::own_ai::thinks_with();
    let engine = with.and_then(Engine::of);
    let (models, efforts) = choices(engine);
    let saved = |key: fn(Engine) -> &'static str| engine.map(|e| storage.get_string_setting(key(e), "")).unwrap_or_default();
    Options { engine: with.map(ThinksWith::as_str), model: saved(|e| option_keys(e).0), effort: saved(|e| option_keys(e).1), models, efforts }
}

/// The picks of the account in use: the earlier name for
/// `ai_account_options`.
#[tauri::command(async)]
pub fn own_ai_options(storage: State<Storage>) -> Options {
    options_now(&storage)
}

#[tauri::command(async)]
pub fn set_own_ai_options(storage: State<Storage>, model: String, effort: String) -> Result<Options, String> {
    let engine = crate::own_ai::thinks_with().and_then(Engine::of).ok_or(NOT_A_CHOICE)?;
    save_account_options(&storage, engine, &model, &effort)?;
    Ok(options_now(&storage))
}

#[derive(serde::Serialize, Debug)]
pub struct Limit {
    pub limited: bool,
    /// When the app said it can be used again, in ms. None when it gave
    /// no time, as in `limit_sentence`.
    pub until: Option<i64>,
}

/// Whether the app in use said its limit is reached.
#[tauri::command(async)]
pub fn own_ai_limit() -> Limit {
    let until = limited_until();
    Limit { limited: until.is_some(), until: until.filter(|_| chosen().is_some_and(|e| limit(e, |l| l.1.load(Ordering::SeqCst)))) }
}

// ---- what thinks now, for the top bar ------------------------------------------------------

/// Sent to the window, with `Thinking`, when any of it changes.
#[cfg_attr(test, allow(dead_code))]
pub const THINKING_EVENT: &str = "ai-thinking-changed";

#[derive(serde::Serialize, Debug, Clone, PartialEq)]
pub struct Thinking {
    /// "account" (an AI plan on this computer), "key" (the person's own
    /// key), "cloud" (their Smart Jelly account) or "none".
    pub kind: &'static str,
    /// The account's id, or "key".
    pub id: Option<&'static str>,
    pub name: Option<&'static str>,
    /// The model picked for their answers, when one is known.
    pub model_label: Option<String>,
    pub usage: Option<Usage>,
    /// While the account's limit is reached: when it may be used again, in ms.
    pub limited_until: Option<i64>,
}

fn thinking_of(engine: Option<Engine>, own_key: bool, hosted: bool, own_model: Option<&str>) -> Thinking {
    let none = Thinking { kind: "none", id: None, name: None, model_label: None, usage: None, limited_until: None };
    if let Some(engine) = engine {
        let account = Account::of(engine);
        // What their answers run on: Claude's is named unless they chose
        // the app's own; ChatGPT's is the app's own unless they chose.
        let pick = picked(engine).0.unwrap_or_else(|| if engine == Engine::Claude { "sonnet".into() } else { String::new() });
        let model_label = choices(Some(engine)).0.into_iter().find(|c| c.value == pick && !matches!(c.value, "" | "default")).map(|c| c.label.to_string());
        return Thinking { kind: "account", id: Some(account.id()), name: Some(account.name()), model_label, usage: usage_of(engine), limited_until: limited_until_of(engine) };
    }
    if own_key {
        return Thinking { kind: "key", id: Some("key"), name: Some("Your own key"), model_label: own_model.map(str::to_string), ..none };
    }
    if hosted {
        return Thinking { kind: "cloud", name: Some("Smart Jelly"), ..none };
    }
    none
}

fn thinking_now() -> Thinking {
    // Signed in on their own AI, our servers are not what thinks.
    thinking_of(chosen(), crate::backend::using_own_keys(), crate::backend::relay_thinks(), crate::backend::own_model())
}

/// What thinks now, for a pill in the top bar. Cheap: nothing is asked
/// of any app and no database is read.
#[tauri::command(async)]
pub fn ai_thinking() -> Thinking {
    thinking_now()
}

#[cfg_attr(test, allow(dead_code))]
static APP: std::sync::OnceLock<tauri::AppHandle> = std::sync::OnceLock::new();

pub fn set_app(app: &tauri::AppHandle) {
    let _ = APP.set(app.clone());
}

/// The person's own key was saved, removed or given another model: the
/// top bar's pill reads it again.
pub fn thinking_changed() {
    changed();
}

/// Tells the window that what thinks, its model, its usage or its limit
/// changed. Never called with a lock of this file held.
fn changed() {
    #[cfg(not(test))]
    if let Some(app) = APP.get() {
        use tauri::Emitter;
        let _ = app.emit(THINKING_EVENT, thinking_now());
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    /// A stand-in for the app: it writes down how it was started and what
    /// it was sent, then prints what the test canned for it.
    const FAKE: &str = r#"#!/bin/sh
me="$0"
if [ "$1" = "auth" ] || [ "$1" = "login" ] || [ "$1" = "models" ]; then
  printf '%s\n' "$*" >> "$me.asked"
  cat "$me.status" 2>/dev/null
  if [ -f "$me.statuscode" ]; then exit "$(cat "$me.statuscode")"; fi
  exit 0
fi
: > "$me.argv"
prev=""
for a in "$@"; do
  printf '%s\n' "$a" >> "$me.argv"
  if [ "$prev" = "--system-prompt-file" ]; then cat "$a" > "$me.system"; stat -f '%Lp' "$a" > "$me.mode" 2>/dev/null || stat -c '%a' "$a" > "$me.mode"; fi
  if [ "$prev" = "--mcp-config" ]; then cat "$a" > "$me.mcp"; fi
  if [ "$prev" = "--prompt-file" ]; then cat "$a" > "$me.promptfile"; stat -f '%Lp' "$a" > "$me.mode" 2>/dev/null || stat -c '%a' "$a" > "$me.mode"; fi
  prev="$a"
done
pwd > "$me.cwd"
cat > "$me.stdin"
if [ -f "$me.sleep" ]; then sleep "$(cat "$me.sleep")"; fi
cat "$me.out"
if [ -f "$me.code" ]; then exit "$(cat "$me.code")"; fi
exit 0
"#;

    struct Fake {
        dir: PathBuf,
        bin: PathBuf,
    }

    impl Fake {
        fn new(engine: Engine, out: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("jelly-fake-ai-{}", uuid::Uuid::new_v4()));
            std::fs::create_dir_all(&dir).unwrap();
            let bin = dir.join(engine.id());
            std::fs::write(&bin, FAKE).unwrap();
            std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
            std::fs::write(dir.join(format!("{}.out", engine.id())), out).unwrap();
            TEST.with(|t| *t.borrow_mut() = Some(TestSetup { engine, bin: bin.clone(), relay: None }));
            Engine::ALL.into_iter().for_each(|e| set_picked(e, "", ""));
            Fake { dir, bin }
        }

        fn with_relay(self) -> Self {
            let relay = self.dir.join("relay");
            std::fs::write(&relay, "").unwrap();
            TEST.with(|t| t.borrow_mut().as_mut().unwrap().relay = Some(relay));
            self
        }

        fn set(&self, what: &str, value: &str) {
            std::fs::write(format!("{}.{what}", self.bin.display()), value).unwrap();
        }

        fn got(&self, what: &str) -> String {
            std::fs::read_to_string(format!("{}.{what}", self.bin.display())).unwrap_or_default()
        }

        fn argv(&self) -> Vec<String> {
            self.got("argv").lines().map(str::to_string).collect()
        }
    }

    impl Drop for Fake {
        fn drop(&mut self) {
            TEST.with(|t| *t.borrow_mut() = None);
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    fn after<'a>(argv: &'a [String], flag: &str) -> Option<&'a str> {
        argv.iter().position(|a| a == flag).and_then(|i| argv.get(i + 1)).map(String::as_str)
    }

    const READY: &str = r#"{"type":"result","subtype":"success","is_error":false,"api_error_status":null,"result":"ready","usage":{"input_tokens":2,"cache_creation_input_tokens":673,"cache_read_input_tokens":0,"output_tokens":6},"modelUsage":{"claude-haiku-5-5":{"inputTokens":1174}}}"#;

    #[test]
    fn claude_is_started_as_documented_with_the_prompt_on_its_input() {
        let fake = Fake::new(Engine::Claude, READY);
        let system = crate::prompts::named("some_name", &[], "You are Jelly.");
        let got = complete(&system, "<<jelly:x>>What is up?<</jelly>>", "ask", false).unwrap();
        assert_eq!(got, "ready");
        let argv = fake.argv();
        assert_eq!(&argv[..4], ["-p", "--output-format", "stream-json", "--verbose"]);
        for flag in ["--no-session-persistence", "--strict-mcp-config"] {
            assert!(argv.iter().any(|a| a == flag), "{flag} missing: {argv:?}");
        }
        assert_eq!(after(&argv, "--max-turns"), Some("1"));
        assert_eq!(after(&argv, "--tools"), Some(""));
        assert_eq!(after(&argv, "--setting-sources"), Some("project"));
        // "ask" is a flagship purpose: the person's model, sonnet unless picked.
        assert_eq!(after(&argv, "--model"), Some("sonnet"));
        assert!(!argv.iter().any(|a| a == "--bare" || a == "--effort" || a == "--mcp-config"), "{argv:?}");
        // The prompt and the instructions never ride on the command line.
        assert!(!argv.iter().any(|a| a.contains("What is up") || a.contains("You are Jelly")), "{argv:?}");
        assert_eq!(fake.got("stdin"), "What is up?", "marks are taken off");
        assert_eq!(fake.got("system"), "You are Jelly.");
        assert_eq!(fake.got("mode").trim(), "600");
        assert!(!Path::new(after(&argv, "--system-prompt-file").unwrap()).exists(), "the file is removed afterwards");
        assert!(fake.got("cwd").trim().ends_with("own-ai-work"));
        assert_eq!(std::fs::read_dir(work_dir()).unwrap().count(), 0, "the working folder stays empty");
    }

    #[test]
    fn keys_and_a_parent_session_are_taken_out_of_the_apps_surroundings() {
        let names = ["PATH", "HOME", "CLAUDE_CODE_ENTRYPOINT", "CLAUDE_CODE_SSE_PORT", "CLAUDECODE", "ANTHROPIC_API_KEY", "ANTHROPIC_BASE_URL"];
        let out = scrubbed(Engine::Claude, names.into_iter());
        for gone in ["ANTHROPIC_API_KEY", "ANTHROPIC_AUTH_TOKEN", "CLAUDE_CODE_OAUTH_TOKEN", "CLAUDECODE", "CLAUDE_CODE_ENTRYPOINT", "CLAUDE_CODE_SSE_PORT"] {
            assert!(out.iter().any(|n| n == gone), "{gone} stays");
        }
        assert!(!out.iter().any(|n| n == "PATH" || n == "HOME"));
        assert!(scrubbed(Engine::Codex, names.into_iter()).iter().any(|n| n == "OPENAI_API_KEY"));
        // And on the command that is really built.
        let cmd = command(Engine::Claude, Path::new("/bin/echo"), &[]);
        let removed: Vec<String> = cmd.get_envs().filter(|(_, v)| v.is_none()).map(|(k, _)| k.to_string_lossy().to_string()).collect();
        for gone in ["ANTHROPIC_API_KEY", "ANTHROPIC_AUTH_TOKEN", "CLAUDE_CODE_OAUTH_TOKEN", "CLAUDECODE"] {
            assert!(removed.iter().any(|n| n == gone), "{gone} is not removed");
        }
    }

    #[test]
    fn json_is_asked_for_in_words_and_taken_out_of_the_answer() {
        let out = serde_json::json!({ "type": "result", "subtype": "success", "is_error": false, "result": "Here it is:\n```json\n{\"kind\": \"a – b\", \"n\": [1, 2]}\n```\nDone." });
        let fake = Fake::new(Engine::Claude, &out.to_string());
        let got = complete("Sort it.", "this", "route", true).unwrap();
        assert_eq!(got, "{\"kind\": \"a – b\", \"n\": [1, 2]}", "exact, dashes kept");
        assert!(fake.got("system").ends_with(JSON_ONLY));
        assert!(!fake.argv().iter().any(|a| a == "--json-schema"));
        // A small purpose runs on the small model.
        assert_eq!(after(&fake.argv(), "--model"), Some("haiku"));
        assert_eq!(first_json("[1] and {\"a\":2}").as_deref(), Some("[1]"));
        assert_eq!(first_json("a { b then {\"a\": \"}\"} x").as_deref(), Some("{\"a\": \"}\"}"));
        assert_eq!(first_json("no json here"), None);
    }

    #[test]
    fn prose_loses_its_dashes_and_an_answer_with_no_json_fails_plainly() {
        let out = serde_json::json!({ "type": "result", "subtype": "success", "is_error": false, "result": "One \u{2014} two" });
        let _fake = Fake::new(Engine::Claude, &out.to_string());
        assert_eq!(complete("s", "p", "ask", false).unwrap(), "One, two");
        let e = complete("s", "p", "ask", true).unwrap_err().0;
        assert_eq!(e, "Claude didn't answer in the form Jelly asked for.");
    }

    #[test]
    fn a_failure_is_one_plain_sentence() {
        let plain = |e: &str| assert!(!e.contains("exit") && !e.contains("is_error") && !e.contains("http") && !e.contains('\u{2014}') && e.ends_with('.'), "{e}");
        // The app says it failed.
        let fake = Fake::new(Engine::Claude, r#"{"type":"result","subtype":"error_during_execution","is_error":true,"result":"Invalid API key · Please run /login"}"#);
        let e = complete("s", "p", "ask", false).unwrap_err().0;
        assert_eq!(e, "Claude didn't answer. Check that it is signed in, then try again.");
        plain(&e);
        // It left with an error and printed nothing useful.
        fake.set("out", "");
        fake.set("code", "1");
        plain(&complete("s", "p", "ask", false).unwrap_err().0);
        // It answered with nothing.
        fake.set("code", "0");
        fake.set("out", r#"{"type":"result","subtype":"success","is_error":false,"result":""}"#);
        plain(&complete("s", "p", "ask", false).unwrap_err().0);
        drop(fake);
        // It is not there at all.
        TEST.with(|t| *t.borrow_mut() = Some(TestSetup { engine: Engine::Codex, bin: PathBuf::from("/nonexistent/codex"), relay: None }));
        let e = complete("s", "p", "ask", false).unwrap_err().0;
        TEST.with(|t| *t.borrow_mut() = None);
        assert_eq!(e, "ChatGPT didn't start. Check it is installed, then try again.");
    }

    #[test]
    fn a_reached_limit_stops_background_work_and_tells_the_person() {
        assert_eq!(limit_words(None), "Your AI app has reached its usage limit. Try again later.");
        assert_eq!(limit_words(Some("6:20 PM".into())), "Your AI app has reached its usage limit. Try again after 6:20 PM.");
        // The single-object form: the app's words, a status, no time.
        let fake = Fake::new(Engine::Claude, r#"{"type":"result","subtype":"success","is_error":true,"api_error_status":429,"result":"You've hit your limit"}"#);
        let e = complete("s", "p", "ask", false).unwrap_err().0;
        assert_eq!(e, "Your AI app has reached its usage limit. Try again later.");
        let until = limited_until().expect("background work is stopped");
        assert!((until - now_ms() - LIMIT_GUESS.as_millis() as i64).abs() < 5_000, "15 minutes when no time is given");
        // Background work is not even started while it holds.
        fake.set("argv", "untouched");
        assert!(complete("s", "p", "extraction", false).is_err());
        assert_eq!(fake.got("argv"), "untouched");
        // The stream form gives the reset time.
        let resets = now_ms() / 1000 + 3_600;
        fake.set("out", &format!("{}\n{}\n", serde_json::json!({ "type": "rate_limit_event", "rate_limit_info": { "status": "rejected", "resetsAt": resets, "utilization": 1.0 } }), r#"{"type":"result","subtype":"success","is_error":true,"result":"limit"}"#));
        let e = answer("s", "p", "ask", false, Some(&|_| {}), &|| false).unwrap_err().0;
        assert!(e.starts_with("Your AI app has reached its usage limit. Try again after ") && e.ends_with("M."), "{e}");
        assert_eq!(limited_until(), Some(resets * 1000));
        // A warning is not a limit, and an answer lifts it.
        fake.set("out", &format!("{}\n{READY}\n", serde_json::json!({ "type": "rate_limit_event", "rate_limit_info": { "status": "allowed_warning", "resetsAt": resets, "utilization": 0.99 } })));
        assert_eq!(answer("s", "p", "ask", false, Some(&|_| {}), &|| false).unwrap(), "ready");
        assert_eq!(limited_until(), None);
    }

    #[test]
    fn each_tier_has_its_model() {
        use Engine::*;
        use Tier::*;
        let m = |e, t, c: Option<&str>| model_arg(e, t, c);
        assert_eq!(m(Claude, Small, Some("opus")).as_deref(), Some("haiku"));
        assert_eq!(m(Claude, Middle, Some("opus")).as_deref(), Some("sonnet"));
        assert_eq!(m(Claude, Flagship, None).as_deref(), Some("sonnet"));
        assert_eq!(m(Claude, Flagship, Some(" ")).as_deref(), Some("sonnet"));
        assert_eq!(m(Claude, Flagship, Some("opus")).as_deref(), Some("opus"));
        assert_eq!(m(Claude, Flagship, Some("default")), None);
        for tier in [Small, Middle, Flagship] {
            assert_eq!(m(Codex, tier, None), None);
            assert_eq!(m(Codex, tier, Some("some-model")).as_deref(), Some("some-model"));
        }
        assert_eq!(effort_arg(Flagship, Some("high")).as_deref(), Some("high"));
        assert_eq!(effort_arg(Flagship, None), None);
        assert_eq!(effort_arg(Middle, Some("high")), None, "lighter work runs without the person's effort");
        assert_eq!((tier_for("classify_mail"), tier_for("extraction"), tier_for("ask")), (Small, Middle, Flagship));
        // Every purpose the app's table gives its small model is small here.
        let source = include_str!("openai.rs");
        let table = &source[source.find("fn model_for_full").unwrap()..];
        let table = &table[..table.find("\nfn ").unwrap_or(table.len())];
        let mut seen = 0;
        for line in table.lines().filter(|l| l.contains("=> NANO_MODEL")) {
            for purpose in line.split("=>").next().unwrap().split('|').map(|p| p.trim().trim_matches('"')) {
                assert!(SMALL.contains(&purpose), "{purpose} is small in openai.rs and not here");
                seen += 1;
            }
        }
        assert_eq!(seen, SMALL.len() - 1, "a purpose here is no longer small in openai.rs");
    }

    #[test]
    fn the_persons_model_and_effort_reach_their_answers_only() {
        let fake = Fake::new(Engine::Claude, READY);
        set_picked(Engine::Claude, "opus", "high");
        complete("s", "p", "ask", false).unwrap();
        assert_eq!((after(&fake.argv(), "--model"), after(&fake.argv(), "--effort")), (Some("opus"), Some("high")));
        complete("s", "p", "route", false).unwrap();
        assert_eq!((after(&fake.argv(), "--model"), after(&fake.argv(), "--effort")), (Some("haiku"), None));
    }

    #[test]
    fn one_at_a_time_and_a_waiting_person_goes_first() {
        let gate = Arc::new(Gate::new(Duration::from_millis(1)));
        let (inside, most) = (Arc::new(AtomicI64::new(0)), Arc::new(AtomicI64::new(0)));
        let threads: Vec<_> = (0..8)
            .map(|i| {
                let (gate, inside, most) = (gate.clone(), inside.clone(), most.clone());
                std::thread::spawn(move || {
                    let _pass = gate.enter(i % 2 == 0, Duration::from_secs(20)).unwrap();
                    most.fetch_max(inside.fetch_add(1, Ordering::SeqCst) + 1, Ordering::SeqCst);
                    std::thread::sleep(Duration::from_millis(5));
                    inside.fetch_sub(1, Ordering::SeqCst);
                })
            })
            .collect();
        threads.into_iter().for_each(|t| t.join().unwrap());
        assert_eq!(most.load(Ordering::SeqCst), 1);

        // Background work queued first still lets the person through first.
        let gate = Arc::new(Gate::new(Duration::from_millis(1)));
        let order = Arc::new(Mutex::new(Vec::new()));
        let held = gate.enter(true, PATIENCE).unwrap();
        let start = |foreground: bool| {
            let (gate, order) = (gate.clone(), order.clone());
            std::thread::spawn(move || {
                let _pass = gate.enter(foreground, Duration::from_secs(20)).unwrap();
                order.lock().unwrap().push(foreground);
            })
        };
        let background = start(false);
        std::thread::sleep(Duration::from_millis(60));
        let person = start(true);
        std::thread::sleep(Duration::from_millis(60));
        drop(held);
        person.join().unwrap();
        background.join().unwrap();
        assert_eq!(*order.lock().unwrap(), vec![true, false]);
    }

    #[test]
    fn background_work_is_spaced_and_gives_up_in_time() {
        let gap = Duration::from_millis(120);
        let gate = Gate::new(gap);
        drop(gate.enter(false, PATIENCE).unwrap());
        let ended = Instant::now();
        // A person does not wait for the gap.
        drop(gate.enter(true, PATIENCE).unwrap());
        assert!(ended.elapsed() < gap);
        drop(gate.enter(false, PATIENCE).unwrap());
        assert!(ended.elapsed() >= gap, "the second background request waited {:?}", ended.elapsed());
        {
            let _held = gate.enter(true, PATIENCE).unwrap();
            assert!(gate.enter(false, Duration::from_millis(50)).is_none(), "it gives up, it does not hang");
            assert!(gate.enter_run(Duration::from_millis(50)).is_none(), "a run waits its turn too");
        }
        // A to-do's run keeps background work and another run out, and
        // never a person.
        let gate = Gate::new(Duration::from_millis(1));
        let run = gate.enter_run(PATIENCE).unwrap();
        drop(gate.enter(true, PATIENCE).unwrap());
        assert!(gate.enter(false, Duration::from_millis(50)).is_none());
        assert!(gate.enter_run(Duration::from_millis(50)).is_none());
        drop(run);
        drop(gate.enter(false, PATIENCE).unwrap());
        drop(gate.enter_run(PATIENCE).unwrap());
        assert!(waited_for("ask") && waited_for("type_check") && waited_for("look_explain") && waited_for(CHECK_PURPOSE));
        assert!(!waited_for("extraction") && !waited_for("chat_title") && !waited_for("episode") && !waited_for("classify_mail"));
    }

    /// The whole path, with stand-ins for the app: one slow, on a to-do,
    /// and one quick, for the requests beside it.
    #[test]
    fn a_person_is_answered_while_a_to_do_runs_and_background_work_waits() {
        let slow = Fake::new(Engine::Claude, READY);
        slow.set("sleep", "60");
        let quick = Fake::new(Engine::Claude, READY);
        let on = |bin: &Path| TEST.with(|t| *t.borrow_mut() = Some(TestSetup { engine: Engine::Claude, bin: bin.to_path_buf(), relay: None }));
        let stop = Arc::new(AtomicBool::new(false));
        let run = {
            let (bin, stop) = (slow.bin.clone(), stop.clone());
            std::thread::spawn(move || {
                on(&bin);
                let setup = task_setup().unwrap();
                run_task(&setup, "s", "the to-do", Duration::from_secs(120), &|| stop.load(Ordering::SeqCst))
            })
        };
        // The run is going once its app has read what it was sent.
        let sent = PathBuf::from(format!("{}.stdin", slow.bin.display()));
        let waited = Instant::now();
        while std::fs::read_to_string(&sent).map(|s| s.is_empty()).unwrap_or(true) {
            assert!(waited.elapsed() < Duration::from_secs(60), "the run never started");
            std::thread::sleep(Duration::from_millis(20));
        }
        // Background work asked for now does not start beside it.
        let done = Arc::new(AtomicBool::new(false));
        let background = {
            let (bin, done) = (quick.bin.clone(), done.clone());
            std::thread::spawn(move || {
                on(&bin);
                let got = complete("s", "p", "extraction", false);
                done.store(true, Ordering::SeqCst);
                got
            })
        };
        // A person is answered while the run is still going.
        let asked = Instant::now();
        assert_eq!(complete("s", "p", "ask", false).unwrap(), "ready");
        assert!(asked.elapsed() < Duration::from_secs(20), "the answer waited {:?}", asked.elapsed());
        std::thread::sleep(Duration::from_millis(400));
        assert!(!run.is_finished(), "the run was still going");
        assert!(!done.load(Ordering::SeqCst), "background work ran beside the to-do");
        // The run ends, and the background request gets its turn.
        stop.store(true, Ordering::SeqCst);
        assert!(run.join().unwrap().stopped);
        assert_eq!(background.join().unwrap().unwrap(), "ready");
        on(&quick.bin);
        drop(slow);
    }

    fn stream_lines(lines: &[serde_json::Value]) -> String {
        lines.iter().map(|l| format!("{l}\n")).collect()
    }

    fn delta(text: &str) -> serde_json::Value {
        serde_json::json!({ "type": "stream_event", "event": { "type": "content_block_delta", "delta": { "type": "text_delta", "text": text } } })
    }

    #[test]
    fn ask_jelly_gets_only_the_reading_tools_and_its_words_as_they_come() {
        let start = serde_json::json!({ "type": "stream_event", "event": { "type": "message_start" } });
        let out = stream_lines(&[
            start.clone(),
            delta("Let me look."),
            serde_json::json!({ "type": "assistant", "message": { "content": [{ "type": "tool_use", "name": "mcp__smart-jelly__search_memory", "input": {} }] } }),
            start,
            delta("You met "),
            delta("Asha."),
            serde_json::json!({ "type": "result", "subtype": "success", "is_error": false, "result": "You met Asha.", "num_turns": 2 }),
        ]);
        let fake = Fake::new(Engine::Claude, &out).with_relay();
        let seen = std::cell::RefCell::new(Vec::<String>::new());
        let got = answer("You can use draft_email and search_memory.", "Who did I meet?", "ask", true, Some(&|t| seen.borrow_mut().push(t.to_string())), &|| false).unwrap();
        assert_eq!(got, "You met Asha.");
        assert_eq!(*seen.borrow(), vec!["Let me look.", "You met ", "You met Asha."], "each message starts over");
        let argv = fake.argv();
        assert_eq!(after(&argv, "--output-format"), Some("stream-json"));
        assert!(argv.iter().any(|a| a == "--verbose") && argv.iter().any(|a| a == "--include-partial-messages") && argv.iter().any(|a| a == "--strict-mcp-config"));
        assert_eq!(after(&argv, "--tools"), Some(""), "none of the app's own tools");
        assert_eq!(after(&argv, "--max-turns"), Some("8"));
        let allowed = after(&argv, "--allowedTools").unwrap();
        assert!(allowed.split(',').all(|t| t.starts_with("mcp__smart-jelly__")) && allowed.contains("mcp__smart-jelly__search_memory"));
        for write in WRITE_TOOLS {
            assert!(!allowed.contains(write), "{write} is allowed");
            assert!(after(&argv, "--disallowedTools").unwrap().contains(write));
        }
        // The server is named in a private file, not on the command line.
        let config: serde_json::Value = serde_json::from_str(&fake.got("mcp")).unwrap();
        assert_eq!(config["mcpServers"]["smart-jelly"]["args"], serde_json::json!(["--as", "Jelly"]));
        assert!(!argv.iter().any(|a| a.contains("mcpServers")));
        let system = fake.got("system");
        assert!(system.contains("The only tools you have here are these") && system.contains("search_memory, read_memory"), "{system}");
        // With no relay beside the app it says there are no tools.
        drop(fake);
        let fake = Fake::new(Engine::Claude, READY);
        answer("s", "p", "ask", true, None, &|| false).unwrap();
        assert!(fake.got("system").contains("You have no tools here."));
        assert!(!fake.argv().iter().any(|a| a == "--mcp-config" || a == "--allowedTools"));
    }

    #[test]
    fn the_tools_named_here_are_the_relays() {
        let relay = include_str!("bin/jellysync_mcp.rs");
        let list = &relay[relay.find("fn tool_list").unwrap()..relay.find("fn hand_back_request").unwrap()];
        let offered: Vec<&str> = list.lines().filter_map(|l| l.trim().strip_prefix("\"name\": \"")).filter_map(|l| l.split('"').next()).collect();
        assert!(offered.len() >= READ_TOOLS.len());
        for tool in &offered {
            assert!(READ_TOOLS.contains(tool) != WRITE_TOOLS.contains(tool), "{tool} must be allowed or refused, one of the two");
        }
        for tool in READ_TOOLS.iter().chain(WRITE_TOOLS) {
            assert!(offered.contains(tool), "{tool} is not a relay tool");
        }
    }

    #[test]
    fn stop_and_the_time_limit_end_the_app() {
        let fake = Fake::new(Engine::Claude, READY);
        fake.set("sleep", "20");
        let started = Instant::now();
        let e = answer("s", "p", "ask", false, None, &|| started.elapsed() > Duration::from_millis(300)).unwrap_err().0;
        assert_eq!(e, crate::openai::STOPPED_ERROR);
        assert!(started.elapsed() < Duration::from_secs(5), "it was ended, not waited for");
        // The time limit, on the runner itself.
        let started = Instant::now();
        let ran = run(command(Engine::Claude, &fake.bin, &[]), Vec::new(), Duration::from_millis(300), None, &mut |_| true).unwrap();
        assert!(ran.timed_out && !ran.exit_ok && started.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn a_picture_goes_in_as_one_message_on_the_apps_input() {
        let fake = Fake::new(Engine::Claude, &format!("{}\n", serde_json::json!({ "type": "result", "subtype": "success", "is_error": false, "result": "red" })));
        assert_eq!(complete_with_image("s", "What colour?", &[0xFF, 0xD8, 0xFF], "screen_read", false).unwrap(), "red");
        let argv = fake.argv();
        assert_eq!((after(&argv, "--input-format"), after(&argv, "--output-format")), (Some("stream-json"), Some("stream-json")));
        let sent: serde_json::Value = serde_json::from_str(fake.got("stdin").trim()).unwrap();
        assert_eq!(sent["message"]["content"][0]["text"], "What colour?");
        assert_eq!(sent["message"]["content"][1]["source"], serde_json::json!({ "type": "base64", "media_type": "image/jpeg", "data": "/9j/" }));
    }

    #[test]
    fn a_reader_of_the_words_can_end_the_answer_early() {
        let out = stream_lines(&[delta("NO"), delta(" more")]);
        let fake = Fake::new(Engine::Claude, &out);
        fake.set("sleep", "0");
        assert_eq!(stream("s", "p", "meeting_assist", &|so_far| !so_far.starts_with("NO")).unwrap(), "NO");
    }

    /// Codex is not on the computer this was written on: this checks how
    /// it is started and that both shapes of its events are read, against
    /// the stand-in only.
    #[test]
    fn codex_is_started_read_only_with_instructions_ahead_of_the_prompt() {
        let fake = Fake::new(Engine::Codex, &stream_lines(&[serde_json::json!({ "type": "item.completed", "item": { "type": "agent_message", "text": "ready" } }), serde_json::json!({ "type": "turn.completed", "usage": { "input_tokens": 5, "output_tokens": 1 } })]));
        set_picked(Engine::Codex, "", "low");
        assert_eq!(complete("Be brief.", "Say ready.", "ask", false).unwrap(), "ready");
        let argv = fake.argv();
        assert_eq!(argv, ["exec", "--json", "-s", "read-only", "--skip-git-repo-check", "--ephemeral", "-c", "model_reasoning_effort=\"low\"", "-"]);
        assert_eq!(fake.got("stdin"), "Be brief.\n\nSay ready.");
        fake.set("out", &stream_lines(&[serde_json::json!({ "id": "0", "msg": { "type": "agent_message", "message": "older shape" } })]));
        assert_eq!(complete("s", "p", "ask", false).unwrap(), "older shape");
        fake.set("out", &stream_lines(&[serde_json::json!({ "type": "error", "message": "stream error: unexpected status 401" })]));
        assert_eq!(complete("s", "p", "ask", false).unwrap_err().0, "ChatGPT didn't answer. Check that it is signed in, then try again.");
    }

    #[test]
    fn the_choices_for_the_screens_are_plain() {
        let (models, efforts) = choices(Some(Engine::Claude));
        assert_eq!(models.iter().map(|m| m.value).collect::<Vec<_>>(), ["sonnet", "opus", "haiku", "fable", "default"]);
        assert_eq!(efforts.iter().map(|e| e.value).collect::<Vec<_>>(), ["", "low", "medium", "high", "xhigh", "max"]);
        let (models, efforts) = choices(Some(Engine::Codex));
        assert!(models.iter().any(|m| m.value.is_empty()) && efforts.iter().any(|e| e.value.is_empty()));
        assert!(!efforts.iter().any(|e| e.value == "ultra"));
        for c in choices(Some(Engine::Claude)).0.iter().chain(&choices(Some(Engine::Codex)).0) {
            let words = format!("{} {}", c.label, c.note.unwrap_or(""));
            assert!(!words.chars().any(|ch| ch.is_ascii_digit() || ch == '\u{2014}' || ch == '\u{2013}'), "{words}");
        }
        let tool = |found, signed_in| crate::coding::Tool { id: "claude", name: "Claude Code", found, version: None, signed_in, plan: Some("Claude Max".into()), install: None, sign_in: None };
        let row = row_for(&tool(true, Some(true)), true);
        assert!(row.found && row.signed_in && row.in_use && row.note.is_none() && row.account.as_deref() == Some("Claude Max"));
        assert_eq!(row_for(&tool(true, Some(false)), false).note.as_deref(), Some("Sign in to Claude Code first."));
        assert!(row_for(&tool(false, None), false).note.unwrap().starts_with("Claude Code isn't installed on this "));
    }

    // ---- the accounts ------------------------------------------------------------------

    /// What `claude auth status --text` printed on the computer this was
    /// written on (2026-12-02), with the person's own details replaced.
    const CLAUDE_STATUS: &str = "Login method: Claude Max account\nOrganization: Asha's Organization\nEmail: asha@example.com\nSign-in ends: between 2026-12-27 and 2026-12-30 (2026-12-30T20:21:34.693Z)\n";
    /// Antigravity's documented stream, shortened (headless docs, read 2026-12-03).
    const GEMINI_READY: &str = "{\"event\":\"init\",\"conversation_id\":\"c1\",\"init\":{\"cwd\":\"/x\",\"tools\":[],\"permission_mode\":\"request-review\"}}\n{\"event\":\"step_update\",\"step_update\":{\"conversation_id\":\"c1\",\"step_index\":3,\"state\":\"DONE\",\"step_type\":\"agent_response\",\"text_delta\":\"ready\\n\"}}\n{\"event\":\"result\",\"result\":{\"conversation_id\":\"c1\",\"status\":\"SUCCESS\",\"response\":\"ready\\n\",\"num_turns\":1,\"usage\":{\"input_tokens\":10,\"output_tokens\":1,\"thinking_tokens\":0,\"cache_read_tokens\":0,\"total_tokens\":11}}}\n";
    /// Grok Build's documented stream, shortened (its user guide, read 2026-12-03).
    const GROK_READY: &str = "{\"type\":\"text\",\"data\":\"rea\"}\n{\"type\":\"text\",\"data\":\"dy\"}\n{\"type\":\"end\",\"stopReason\":\"end_turn\",\"sessionId\":\"s1\",\"usage\":{\"input_tokens\":8,\"output_tokens\":1},\"num_turns\":1,\"modelUsage\":{\"grok-model\":{\"inputTokens\":8}}}\n";
    const CODEX_READY: &str = "{\"type\":\"item.completed\",\"item\":{\"id\":\"item_1\",\"type\":\"agent_message\",\"text\":\"ready\"}}\n{\"type\":\"turn.completed\",\"usage\":{\"input_tokens\":5,\"cached_input_tokens\":0,\"output_tokens\":1,\"reasoning_output_tokens\":0}}\n";
    /// The line Claude's app printed in its stream on a real request
    /// (2026-12-02), exactly, but for the two ids.
    const LIMITS: &str = r#"{"type":"rate_limit_event","rate_limit_info":{"status":"allowed","resetsAt":1796197800,"rateLimitType":"five_hour","overageStatus":"rejected","overageDisabledReason":"org_level_disabled","isUsingOverage":false,"unifiedWindows":{"five_hour":{"utilization":0.21,"resetsAt":1796197800,"status":"allowed"},"seven_day":{"utilization":0.03,"resetsAt":1796778000,"status":"allowed"}}},"uuid":"00000000-0000-0000-0000-000000000000","session_id":"00000000-0000-0000-0000-000000000000"}"#;

    /// Stand-ins for both apps at once, each signed in and answering.
    /// The mode starts off, on this thread only.
    struct Both {
        dir: PathBuf,
    }

    impl Both {
        fn new() -> Self {
            let dir = std::env::temp_dir().join(format!("jelly-fake-accounts-{}", uuid::Uuid::new_v4()));
            std::fs::create_dir_all(&dir).unwrap();
            let both = Both { dir };
            for engine in Engine::ALL {
                std::fs::write(both.bin(engine), FAKE).unwrap();
                std::fs::set_permissions(both.bin(engine), std::fs::Permissions::from_mode(0o755)).unwrap();
            }
            both.set(Engine::Claude, "out", READY);
            both.set(Engine::Claude, "status", CLAUDE_STATUS);
            both.set(Engine::Codex, "out", CODEX_READY);
            both.set(Engine::Codex, "status", "Logged in using ChatGPT\n");
            both.set(Engine::Gemini, "out", GEMINI_READY);
            both.set(Engine::Gemini, "status", "Gemini 4 Neon\nGemini 4 Hydrogen\n");
            both.set(Engine::Grok, "out", GROK_READY);
            std::fs::write(both.grok_auth(), "{}").unwrap();
            crate::coding_setup::test_grok_auth(Some(both.grok_auth()));
            both.here(&Engine::ALL);
            crate::own_ai::test_mode(Some(None));
            both
        }

        fn bin(&self, engine: Engine) -> PathBuf {
            self.dir.join(engine.id())
        }

        /// Where the stand-in Grok Build keeps its sign-in.
        fn grok_auth(&self) -> PathBuf {
            self.dir.join("grok-auth.json")
        }

        /// Which of the apps are on this computer.
        fn here(&self, engines: &[Engine]) {
            test_use_all(engines.iter().map(|e| (*e, self.bin(*e))).collect());
        }

        fn set(&self, engine: Engine, what: &str, value: &str) {
            std::fs::write(format!("{}.{what}", self.bin(engine).display()), value).unwrap();
        }

        fn got(&self, engine: Engine, what: &str) -> String {
            std::fs::read_to_string(format!("{}.{what}", self.bin(engine).display())).unwrap_or_default()
        }

        fn argv(&self, engine: Engine) -> Vec<String> {
            self.got(engine, "argv").lines().map(str::to_string).collect()
        }
    }

    impl Drop for Both {
        fn drop(&mut self) {
            test_clear();
            crate::own_ai::test_mode(None);
            crate::coding_setup::test_grok_auth(None);
            usages(|all| *all = [const { None }; ENGINES]);
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    fn never() -> Result<String, DeliberationError> {
        panic!("the key was asked")
    }

    #[test]
    fn each_account_is_listed_as_its_own_app_reports_it() {
        let both = Both::new();
        let here = crate::os_words::here();
        let rows = account_rows();
        assert_eq!(rows.iter().map(|r| (r.id, r.name)).collect::<Vec<_>>(), [("claude", "Claude"), ("chatgpt", "ChatGPT"), ("gemini", "Gemini"), ("grok", "Grok")], "in order");
        let (claude, chatgpt) = (&rows[0], &rows[1]);
        for row in &rows[2..] {
            assert!(row.tool == "found" && row.signed_in && row.how.is_none() && row.who.is_none() && row.plan.is_none() && row.usage.is_none(), "{}", row.id);
        }
        assert!(claude.tool == "found" && claude.signed_in && !claude.in_use && claude.how.is_none() && claude.usage.is_none());
        assert_eq!((claude.who.as_deref(), claude.plan.as_deref()), (Some("asha@example.com"), Some("Claude Max")));
        assert!(chatgpt.tool == "found" && chatgpt.signed_in && chatgpt.how.is_none());
        assert_eq!((chatgpt.who.as_deref(), chatgpt.plan.as_deref()), (None, Some("ChatGPT")), "its status names nobody");
        // Each was asked its own status command, and no question.
        assert_eq!(both.got(Engine::Claude, "asked").trim(), "auth status --text");
        assert_eq!(both.got(Engine::Codex, "asked").trim(), "login status");
        assert_eq!(both.got(Engine::Gemini, "asked").trim(), "models", "a list of models, no question");
        assert!(both.got(Engine::Grok, "asked").is_empty(), "Grok Build is not started to tell");
        for engine in Engine::ALL {
            assert!(both.got(engine, "argv").is_empty(), "{engine:?} was asked a question");
        }

        // Signed out: the steps to sign in, with the one command.
        both.set(Engine::Claude, "status", "Not logged in\n");
        both.set(Engine::Claude, "statuscode", "1");
        // A key in ChatGPT's app is not the person's plan.
        both.set(Engine::Codex, "status", "Logged in using an API key\n");
        both.set(Engine::Gemini, "status", "error: authentication required\n");
        both.set(Engine::Gemini, "statuscode", "1");
        std::fs::remove_file(both.grok_auth()).unwrap();
        let rows = account_rows();
        for (row, command) in [(&rows[0], "claude auth login"), (&rows[1], "codex login"), (&rows[2], "agy"), (&rows[3], "grok login")] {
            assert!(row.tool == "found" && !row.signed_in && row.who.is_none() && row.plan.is_none(), "{}", row.id);
            let how = row.how.as_ref().unwrap();
            assert_eq!(how.title, format!("{} isn't signed in on {here}", row.name));
            assert_eq!(how.command.as_deref(), Some(command));
            assert!(how.steps.last().unwrap().contains("Check again"));
        }

        // Missing: the steps to get it, for the person to do.
        both.here(&[Engine::Claude]);
        let rows = account_rows();
        assert_eq!(rows.len(), 4, "a missing app is still an account they may have");
        for (row, install) in [(&rows[2], "agy"), (&rows[3], "grok")] {
            let how = row.how.as_ref().unwrap();
            assert!(row.tool == "missing" && !row.signed_in, "{}", row.id);
            assert_eq!(how.command.as_deref(), crate::coding_setup::commands_for(install).0);
            assert!(how.steps.iter().any(|s| s.contains(crate::coding_setup::commands_for(install).1.unwrap())), "{:?}", how.steps);
        }
        let how = rows[1].how.clone().unwrap();
        assert!(rows[1].tool == "missing" && !rows[1].signed_in);
        assert_eq!(how.title, format!("ChatGPT isn't set up on {here} yet"));
        assert_eq!(how.command.as_deref(), crate::coding_setup::commands_for("codex").0);
        assert!(how.steps.iter().any(|s| s.contains("codex login")));
        for row in &rows {
            let how = row.how.as_ref().unwrap();
            let words = format!("{} {}", how.title, how.steps.join(" "));
            assert!(!words.contains("Claude Code") && !words.contains("Codex"), "{words}");
            assert!(!words.to_lowercase().contains("coding") && !words.contains('\u{2014}') && !words.contains('\u{2013}') && !words.contains("http"), "{words}");
        }
    }

    #[test]
    fn every_account_has_its_app_and_its_own_word() {
        let _both = Both::new();
        assert_eq!(Account::ALL.map(Account::id), ["claude", "chatgpt", "gemini", "grok"]);
        for account in Account::ALL {
            let engine = account.engine().unwrap();
            assert_eq!(Account::of(engine), account);
            assert_eq!(account.with().map(ThinksWith::as_str), Some(account.id()), "the file keeps the account's id");
            assert_eq!(Engine::of(account.with().unwrap()), Some(engine));
            assert_eq!(engine.says(), account.name());
            assert_eq!(engine_for(account.id()), Ok(engine));
            assert!(account_rows().iter().any(|r| r.id == account.id()));
        }
        assert_eq!((Engine::Gemini.id(), Engine::Grok.id()), ("agy", "grok"), "the commands their makers install");
        assert_eq!(Account::parse("codex"), Some(Account::ChatGpt), "the id an earlier copy used");
        assert_eq!(Account::parse("something"), None);
    }

    #[test]
    fn an_account_is_in_use_only_after_it_answered_and_a_failure_changes_nothing() {
        let both = Both::new();
        let in_use = || account_rows().into_iter().filter(|r| r.in_use).map(|r| r.id).collect::<Vec<_>>();
        // It does not answer: the mode stays off.
        both.set(Engine::Claude, "out", r#"{"type":"result","subtype":"error_during_execution","is_error":true,"result":"Invalid API key"}"#);
        let did = switch(ThinksWith::Claude, false, &never).unwrap();
        assert_eq!((did.ok, did.note.as_deref()), (false, Some("Claude didn't answer. Check that it is signed in, then try again.")));
        assert_eq!(crate::own_ai::thinks_with(), None);
        assert!(in_use().is_empty());
        // It answers one tiny question, on its small model: now it is in use.
        both.set(Engine::Claude, "out", READY);
        let did = switch(ThinksWith::Claude, false, &never).unwrap();
        assert!(did.ok && did.note.is_none());
        assert_eq!(both.got(Engine::Claude, "stdin"), "Reply with the single word ready.");
        assert_eq!(after(&both.argv(Engine::Claude), "--model"), Some("haiku"));
        assert_eq!((crate::own_ai::thinks_with(), in_use()), (Some(ThinksWith::Claude), vec!["claude"]));

        // The other account fails its question: Claude stays.
        both.set(Engine::Codex, "out", "{\"type\":\"error\",\"message\":\"not signed in\"}\n");
        let did = switch(ThinksWith::Codex, false, &never).unwrap();
        assert_eq!((did.ok, did.note.as_deref()), (false, Some("ChatGPT didn't answer. Check that it is signed in, then try again.")));
        assert_eq!(in_use(), vec!["claude"]);
        // It answers: the two ready accounts switch with nothing else done.
        both.set(Engine::Codex, "out", CODEX_READY);
        assert!(switch(ThinksWith::Codex, false, &never).unwrap().ok);
        assert_eq!(in_use(), vec!["chatgpt"]);
        both.set(Engine::Claude, "argv", "");
        assert_eq!(complete("s", "p", "ask", false).unwrap(), "ready");
        assert!(both.got(Engine::Claude, "argv").is_empty() && both.argv(Engine::Codex)[0] == "exec", "a request goes to the account in use");

        // The key: none saved, then one that does not answer, then one that does.
        let did = switch(ThinksWith::Key, false, &never).unwrap();
        assert_eq!((did.ok, did.note.as_deref()), (false, Some("No key is added yet.")));
        let did = switch(ThinksWith::Key, true, &|| Err(DeliberationError("refused".into()))).unwrap();
        assert_eq!((did.ok, did.note.as_deref()), (false, Some("Your key didn't answer. Check it, then try again.")));
        assert_eq!(in_use(), vec!["chatgpt"], "what thought before still does");
        let asked_as = std::cell::Cell::new(None);
        let did = switch(ThinksWith::Key, true, &|| {
            asked_as.set(crate::own_ai::thinks_with());
            Ok("ready".into())
        });
        assert!(did.unwrap().ok);
        assert_eq!(asked_as.get(), Some(ThinksWith::Key), "the key itself answered");
        assert_eq!((crate::own_ai::thinks_with(), chosen()), (Some(ThinksWith::Key), None));
        assert!(in_use().is_empty());
        // And back to an account.
        assert!(switch(ThinksWith::Claude, true, &never).unwrap().ok);
        assert_eq!(in_use(), vec!["claude"]);
    }

    /// Using an account to think is not the yes to read that app's
    /// conversations or project files.
    #[test]
    fn using_an_account_to_think_is_not_the_yes_to_read_its_app() {
        let _both = Both::new();
        crate::agent_apps::test_in_settings(Some(true));
        let s = Storage::in_memory_for_tests();
        for with in [ThinksWith::Claude, ThinksWith::Codex] {
            assert!(switch(with, false, &never).unwrap().ok);
            for id in ["claude_code", "claude", "codex", "chatgpt"] {
                assert!(!crate::agent_apps::connected_here(&s, id) && !crate::agent_apps::shares_memory(&s, id), "{id}");
            }
            assert!(crate::coding_memory::sharing(&s).is_empty());
        }
        crate::agent_apps::test_in_settings(None);
    }

    #[test]
    fn each_account_keeps_its_own_model_and_effort() {
        let both = Both::new();
        let s = Storage::in_memory_for_tests();
        // What was picked when there was one pick for everything is Claude's.
        s.set_string_setting("own_ai_model", "opus");
        s.set_string_setting("own_ai_effort", "high");
        load_picked(&s);
        let claude = account_options(&s, Engine::Claude);
        assert_eq!((claude.id, claude.model.as_str(), claude.effort.as_str()), ("claude", "opus", "high"));
        let chatgpt = account_options(&s, Engine::Codex);
        assert_eq!((chatgpt.id, chatgpt.model.as_str(), chatgpt.effort.as_str()), ("chatgpt", "", ""));
        assert!(chatgpt.models.iter().any(|m| m.value == "gpt-6.2-sol"));
        // ChatGPT's picks are its own.
        let saved = save_account_options(&s, Engine::Codex, "gpt-6.2-sol", "low").unwrap();
        assert_eq!((saved.model.as_str(), saved.effort.as_str()), ("gpt-6.2-sol", "low"));
        assert_eq!(account_options(&s, Engine::Claude).model, "opus");
        // Only a listed value is kept, and one account's model is not another's.
        assert_eq!(save_account_options(&s, Engine::Codex, "opus", "low").unwrap_err(), NOT_A_CHOICE);
        assert_eq!(save_account_options(&s, Engine::Claude, "sonnet", "ultra").unwrap_err(), NOT_A_CHOICE);
        assert_eq!(account_options(&s, Engine::Codex).model, "gpt-6.2-sol");
        assert_eq!(engine_for("chatgpt"), Ok(Engine::Codex));
        // Each reaches its own app's command line.
        crate::own_ai::test_mode(Some(Some(ThinksWith::Claude)));
        complete("s", "p", "ask", false).unwrap();
        let argv = both.argv(Engine::Claude);
        assert_eq!((after(&argv, "--model"), after(&argv, "--effort")), (Some("opus"), Some("high")));
        crate::own_ai::test_mode(Some(Some(ThinksWith::Codex)));
        complete("s", "p", "ask", false).unwrap();
        let argv = both.argv(Engine::Codex);
        assert_eq!(after(&argv, "-m"), Some("gpt-6.2-sol"));
        assert!(argv.iter().any(|a| a == "model_reasoning_effort=\"low\""), "{argv:?}");
        // The earlier command answers for the account in use.
        let now = options_now(&s);
        assert_eq!((now.engine, now.model.as_str(), now.effort.as_str()), (Some("chatgpt"), "gpt-6.2-sol", "low"));
        // A new start reads both back.
        Engine::ALL.into_iter().for_each(|e| set_picked(e, "", ""));
        load_picked(&s);
        assert_eq!((picked(Engine::Claude).0.as_deref(), picked(Engine::Codex).0.as_deref()), (Some("opus"), Some("gpt-6.2-sol")));
    }

    /// Signed in with their own AI chosen: an answer comes from their app,
    /// what thinks is named as theirs, and a failure is their app's plain
    /// words, never an answer from our servers instead.
    #[test]
    fn signed_in_their_ai_answers_and_its_failure_is_never_ours_instead() {
        let _g = crate::backend::test_lock();
        crate::backend::set_session_token(Some("session-token".into()));
        crate::own_ai::test_mode(Some(Some(ThinksWith::Claude)));
        let fake = Fake::new(Engine::Claude, READY);
        assert_eq!(crate::openai::generate_text("s", "Reply with the single word ready.", "ask").unwrap(), "ready");
        assert_eq!(fake.got("stdin"), "Reply with the single word ready.", "the question went to their app");
        let t = thinking_now();
        assert_eq!((t.kind, t.id), ("account", Some("claude")));
        fake.set("out", r#"{"type":"result","subtype":"error_during_execution","is_error":true,"result":"Please run /login"}"#);
        let e = crate::openai::generate_text("s", "p", "ask").unwrap_err().0;
        assert_eq!(e, "Claude didn't answer. Check that it is signed in, then try again.");
        drop(fake);
        // Only this thread's own-AI mode decides from here: the session and
        // the saved key are global, and other tests change them.
        // A key chosen but not added: nothing thinks, and it is not ours.
        crate::own_ai::test_mode(Some(Some(ThinksWith::Key)));
        assert!(chosen().is_none() && !crate::backend::relay_thinks());
        assert_eq!(thinking_of(chosen(), false, crate::backend::relay_thinks(), None).kind, "none");
        // Our servers again: the relay is no longer shut for this choice.
        crate::own_ai::test_mode(Some(None));
        assert!(!crate::backend::own_ai_only());
        assert_eq!(thinking_of(chosen(), false, true, None).kind, "cloud");
        crate::own_ai::test_mode(None);
        crate::backend::set_session_token(None);
    }

    #[test]
    fn what_thinks_now_is_named_for_each_kind() {
        let _both = Both::new();
        let t = thinking_of(None, false, false, None);
        assert_eq!((t.kind, t.id, t.name, t.model_label.as_deref()), ("none", None, None, None));
        let t = thinking_of(None, false, true, None);
        assert_eq!((t.kind, t.id, t.name), ("cloud", None, Some("Smart Jelly")));
        let t = thinking_of(None, true, true, Some("their-model"));
        assert_eq!((t.kind, t.id, t.name, t.model_label.as_deref()), ("key", Some("key"), Some("Your own key"), Some("their-model")));
        assert!(t.usage.is_none() && t.limited_until.is_none());
        // An account, with the model their answers run on.
        let t = thinking_of(Some(Engine::Claude), true, true, None);
        assert_eq!((t.kind, t.id, t.name, t.model_label.as_deref()), ("account", Some("claude"), Some("Claude"), Some("Sonnet")));
        set_picked(Engine::Claude, "opus", "");
        assert_eq!(thinking_of(Some(Engine::Claude), false, false, None).model_label.as_deref(), Some("Opus"));
        set_picked(Engine::Claude, "default", "");
        assert_eq!(thinking_of(Some(Engine::Claude), false, false, None).model_label, None, "the app's own choice is not named");
        let t = thinking_of(Some(Engine::Codex), false, false, None);
        assert_eq!((t.id, t.name, t.model_label.as_deref()), (Some("chatgpt"), Some("ChatGPT"), None));
        set_picked(Engine::Codex, "gpt-6.2-astra", "");
        assert_eq!(thinking_of(Some(Engine::Codex), false, false, None).model_label.as_deref(), Some("Astra"));
        // A reached limit and the usage are each account's own.
        let resets = now_ms() / 1000 + 3_600;
        note_limit(Engine::Claude, Some(resets));
        note_usage(Engine::Claude, &[window("five_hour", &serde_json::json!({ "utilization": 1.0, "resetsAt": resets }))]);
        let t = thinking_of(Some(Engine::Claude), false, false, None);
        assert_eq!(t.limited_until, Some(resets * 1000));
        assert_eq!(t.usage.unwrap().windows[0].left_percent, Some(0.0));
        let t = thinking_of(Some(Engine::Codex), false, false, None);
        assert!(t.limited_until.is_none() && t.usage.is_none());
        // The whole of it, with the mode on this thread.
        crate::own_ai::test_mode(Some(Some(ThinksWith::Claude)));
        assert_eq!(thinking_now().id, Some("claude"));
        assert_eq!(serde_json::to_value(thinking_now()).unwrap().as_object().unwrap().keys().cloned().collect::<Vec<_>>(), ["id", "kind", "limited_until", "model_label", "name", "usage"]);
    }

    #[test]
    fn usage_is_only_what_the_app_itself_reported() {
        // The recorded line, as it is.
        let mut r = Reading::default();
        read_claude(&mut r, LIMITS);
        assert!(!r.limited);
        let five = Window { kind: "five_hour", label: "5 hour limit".into(), used_percent: Some(21.0), left_percent: Some(79.0), resets_at: Some(1_796_197_800_000) };
        let week = Window { kind: "week", label: "Weekly limit".into(), used_percent: Some(3.0), left_percent: Some(97.0), resets_at: Some(1_796_778_000_000) };
        assert_eq!(r.windows, vec![five, week]);

        // The same line on a real path, its times moved to come.
        let both = Both::new();
        crate::own_ai::test_mode(Some(Some(ThinksWith::Claude)));
        let now = now_ms() / 1000;
        let (soon, later) = (now + 3_600, now + 5 * 86_400);
        let line = LIMITS.replace("1796197800", &soon.to_string()).replace("1796778000", &later.to_string());
        both.set(Engine::Claude, "out", &format!("{line}\n{READY}\n"));
        assert!(usage_of(Engine::Claude).is_none(), "nothing before the app said anything");
        assert_eq!(complete("s", "p", "route", false).unwrap(), "ready");
        let usage = usage_of(Engine::Claude).unwrap();
        assert_eq!(usage.windows.iter().map(|w| (w.kind, w.used_percent, w.resets_at)).collect::<Vec<_>>(), [("five_hour", Some(21.0), Some(soon * 1000)), ("week", Some(3.0), Some(later * 1000))]);
        assert!((usage.checked_at - now_ms()).abs() < 5_000);
        assert!(usage_of(Engine::Codex).is_none(), "ChatGPT's app reports none");
        assert_eq!(account_rows()[0].usage, Some(usage));

        // An event about one window only: the other keeps what was last seen.
        let one = serde_json::json!({ "type": "rate_limit_event", "rate_limit_info": { "status": "allowed_warning", "resetsAt": later, "rateLimitType": "seven_day", "utilization": 0.905 } });
        both.set(Engine::Claude, "out", &format!("{one}\n{READY}\n"));
        complete("s", "p", "route", false).unwrap();
        let usage = usage_of(Engine::Claude).unwrap();
        assert_eq!(usage.windows.iter().map(|w| (w.kind, w.used_percent, w.left_percent)).collect::<Vec<_>>(), [("five_hour", Some(21.0), Some(79.0)), ("week", Some(90.5), Some(9.5))]);

        // Nothing is guessed: no figure reported is no figure, and a
        // window Jelly has no name for keeps the app's word.
        let w = window("seven_day_opus", &serde_json::json!({ "resetsAt": later }));
        assert_eq!((w.kind, w.label.as_str(), w.used_percent, w.left_percent), ("other", "seven day opus", None, None));
        assert_eq!(read_windows(&serde_json::json!({ "status": "allowed", "resetsAt": later }))[0].kind, "other");
        // A window whose time has passed is no longer shown.
        note_usage(Engine::Claude, &[window("five_hour", &serde_json::json!({ "utilization": 0.5, "resetsAt": now - 10 }))]);
        assert_eq!(usage_of(Engine::Claude).unwrap().windows.iter().map(|w| w.kind).collect::<Vec<_>>(), ["week"]);
        // An answer with no such line changes nothing.
        both.set(Engine::Claude, "out", READY);
        complete("s", "p", "route", false).unwrap();
        assert_eq!(usage_of(Engine::Claude).unwrap().windows.len(), 1);
    }

    // ---- Gemini (Antigravity CLI) and Grok (Grok Build) --------------------------------

    fn gemini_step(at: i64, state: &str, text: &str) -> serde_json::Value {
        serde_json::json!({ "event": "step_update", "step_update": { "conversation_id": "c1", "step_index": at, "state": state, "step_type": "agent_response", "text_delta": text } })
    }

    fn gemini_result(status: &str, response: &str, error: Option<&str>) -> serde_json::Value {
        let mut r = serde_json::json!({ "conversation_id": "c1", "status": status, "response": response, "num_turns": 1, "usage": { "input_tokens": 9, "output_tokens": 2 } });
        if let Some(e) = error {
            r["error"] = serde_json::json!(e);
        }
        serde_json::json!({ "event": "result", "result": r })
    }

    /// Antigravity is not on the computer this was written on: how it is
    /// started and how its documented stream is read, against the stand-in.
    #[test]
    fn gemini_is_started_with_one_message_on_its_input_and_nothing_on_its_command_line() {
        let fake = Fake::new(Engine::Gemini, GEMINI_READY);
        assert_eq!(complete("Be brief.", "<<jelly:x>>Say ready.<</jelly>>", "ask", false).unwrap(), "ready");
        let argv = fake.argv();
        assert_eq!(argv, ["--input-format", "stream-json", "--output-format", "stream-json", "--mode", "default", "--sandbox", "--disable-slash-commands"]);
        // Never the flag that approves everything, never a prompt flag.
        assert!(!argv.iter().any(|a| a.contains("skip-permissions") || a == "-p" || a.contains("Say ready") || a.contains("Be brief")), "{argv:?}");
        let sent: serde_json::Value = serde_json::from_str(fake.got("stdin").trim()).unwrap();
        assert_eq!(sent, serde_json::json!({ "event": "user", "message": { "content": "Be brief.\n\nSay ready." } }), "one message, instructions first, marks taken off");
        assert!(fake.got("cwd").trim().ends_with("own-ai-work"));
        // The person's model and effort reach their answers only.
        set_picked(Engine::Gemini, "", "high");
        complete("s", "p", "ask", false).unwrap();
        assert_eq!((after(&fake.argv(), "--effort"), after(&fake.argv(), "--model")), (Some("high"), None));
        complete("s", "p", "route", false).unwrap();
        assert_eq!(after(&fake.argv(), "--effort"), None);
        // Words as they come: pieces, then the finished step, which may repeat them.
        let out = stream_lines(&[gemini_step(2, "ACTIVE", "You met "), gemini_step(2, "ACTIVE", "Asha."), gemini_step(2, "DONE", "You met Asha."), gemini_result("SUCCESS", "You met Asha.", None)]);
        fake.set("out", &out);
        let seen = std::cell::RefCell::new(Vec::<String>::new());
        assert_eq!(answer("s", "Who?", "ask", true, Some(&|t| seen.borrow_mut().push(t.to_string())), &|| false).unwrap(), "You met Asha.");
        assert_eq!(*seen.borrow(), ["You met ", "You met Asha.", "You met Asha."]);
        let sent: serde_json::Value = serde_json::from_str(fake.got("stdin").trim()).unwrap();
        assert!(sent["message"]["content"].as_str().unwrap().contains("You have no tools here."), "Jelly's tools are not given to it");
    }

    /// Grok Build is not on the computer this was written on: the same,
    /// against the stand-in.
    #[test]
    fn grok_is_started_with_its_prompt_in_a_private_file_and_no_tool_that_writes() {
        let fake = Fake::new(Engine::Grok, GROK_READY);
        assert_eq!(complete("Be brief.", "<<jelly:x>>Say ready.<</jelly>>", "ask", false).unwrap(), "ready");
        let argv = fake.argv();
        assert_eq!(fake.got("promptfile"), "Be brief.\n\nSay ready.");
        assert_eq!(fake.got("mode").trim(), "600");
        assert!(!Path::new(after(&argv, "--prompt-file").unwrap()).exists(), "the file is removed afterwards");
        assert!(fake.got("stdin").is_empty());
        assert!(!argv.iter().any(|a| a.contains("Say ready") || a.contains("Be brief") || a == "-p"), "{argv:?}");
        assert_eq!((after(&argv, "--output-format"), after(&argv, "--max-turns"), after(&argv, "--permission-mode"), after(&argv, "--disallowed-tools")), (Some("streaming-json"), Some("1"), Some("dontAsk"), Some("Agent")));
        let denied: Vec<&str> = argv.windows(2).filter(|w| w[0] == "--deny").map(|w| w[1].as_str()).collect();
        assert_eq!(denied, ["Bash", "Edit", "Write", "Read", "Grep", "MCPTool", "WebFetch"]);
        for never in ["--yolo", "--always-approve", "--dangerously-skip-permissions", "bypassPermissions", "--tools"] {
            assert!(!argv.iter().any(|a| a == never), "{never}: {argv:?}");
        }
        assert!(argv.iter().any(|a| a == "--disable-web-search") && argv.iter().any(|a| a == "--no-auto-update") && argv.iter().any(|a| a == "--no-memory"));
        set_picked(Engine::Grok, "", "low");
        complete("s", "p", "ask", false).unwrap();
        assert_eq!((after(&fake.argv(), "--effort"), after(&fake.argv(), "-m")), (Some("low"), None));
        // Its words as they come.
        let seen = std::cell::RefCell::new(Vec::<String>::new());
        assert_eq!(answer("s", "p", "ask", false, Some(&|t| seen.borrow_mut().push(t.to_string())), &|| false).unwrap(), "ready");
        assert_eq!(*seen.borrow(), ["rea", "ready"]);
    }

    /// A failure is the account's plain words, a reached limit stops
    /// background work, and nothing goes to our servers instead, signed in
    /// or not.
    #[test]
    fn gemini_and_grok_fail_in_plain_words_and_never_fall_back_to_our_servers() {
        let _g = crate::backend::test_lock();
        crate::backend::set_session_token(Some("session-token".into()));
        let plain = |e: &str| assert!(!e.contains("exit") && !e.contains("ERROR") && !e.contains("http") && !e.contains("authentication") && !e.contains('\u{2014}') && e.ends_with('.'), "{e}");
        let cases = [
            (Engine::Gemini, ThinksWith::Gemini, stream_lines(&[gemini_result("ERROR", "", Some("authentication required"))]), stream_lines(&[gemini_result("ERROR", "", Some("RESOURCE_EXHAUSTED: quota exceeded for this plan"))])),
            (Engine::Grok, ThinksWith::Grok, stream_lines(&[serde_json::json!({ "type": "error", "message": "Couldn't start session: 401 Unauthorized" })]), stream_lines(&[serde_json::json!({ "type": "error", "message": "Rate limit reached, try again later" })])),
        ];
        for (engine, with, refused, limited) in cases {
            crate::own_ai::test_mode(Some(Some(with)));
            let fake = Fake::new(engine, &refused);
            fake.set("code", "1");
            let e = crate::openai::generate_text("s", "p", "ask").unwrap_err().0;
            assert_eq!(e, format!("{} didn't answer. Check that it is signed in, then try again.", engine.says()));
            plain(&e);
            assert!(!fake.got("stdin").is_empty() || !fake.got("promptfile").is_empty(), "the question went to their app");
            // It printed nothing at all.
            fake.set("out", "");
            plain(&crate::openai::generate_text("s", "p", "ask").unwrap_err().0);
            // The limit, in its own words: no time is given, so none is said.
            fake.set("out", &limited);
            let e = crate::openai::generate_text("s", "p", "ask").unwrap_err().0;
            assert_eq!(e, "Your AI app has reached its usage limit. Try again later.");
            assert!(limited_until().is_some());
            fake.set("argv", "untouched");
            assert!(complete("s", "p", "extraction", false).is_err());
            assert_eq!(fake.got("argv"), "untouched", "background work waits");
            // What thinks is theirs, not ours.
            let t = thinking_now();
            assert_eq!((t.kind, t.id, t.name), ("account", Some(Account::of(engine).id()), Some(engine.says())));
            assert!(t.usage.is_none(), "their app reports no plan usage here, so none is shown");
            assert!(!crate::backend::relay_thinks());
            // A picture is refused plainly, and the app is not started.
            clear_limit(engine);
            let e = complete_with_image("s", "p", &[0xFF, 0xD8], "screen_read", false).unwrap_err().0;
            assert_eq!(e, format!("{} can't look at pictures here. Pick Claude or ChatGPT in Settings \u{203a} How Jelly thinks for that.", engine.says()));
            assert_eq!(fake.got("argv"), "untouched");
            drop(fake);
            // Not on this computer.
            TEST.with(|t| *t.borrow_mut() = Some(TestSetup { engine, bin: PathBuf::from("/nonexistent/x"), relay: None }));
            assert_eq!(complete("s", "p", "ask", false).unwrap_err().0, format!("{} didn't start. Check it is installed, then try again.", engine.says()));
            TEST.with(|t| *t.borrow_mut() = None);
        }
        crate::own_ai::test_mode(None);
        crate::backend::set_session_token(None);
    }

    /// An agent's chat and a to-do on these two: none of Jelly's tools
    /// (their apps take a server only from settings Jelly does not
    /// write), and none of their own that writes or runs anything.
    #[test]
    fn an_agent_on_gemini_or_grok_gets_nothing_that_writes() {
        for engine in [Engine::Gemini, Engine::Grok] {
            let out = if engine == Engine::Gemini { GEMINI_READY } else { GROK_READY };
            let fake = Fake::new(engine, out).with_relay();
            let setup = task_setup().unwrap();
            assert!(!setup.has_relay(), "{engine:?} was given Jelly's tools");
            let chat = task_setup().unwrap().for_chat(true);
            assert!(!chat.has_relay() && chat.writes().is_empty());
            let ran = run_task(&chat, "You are the Launch agent.", "What is next?", Duration::from_secs(30), &|| false);
            assert_eq!(ran.answer.as_deref(), Some("ready"));
            let argv = fake.argv();
            assert!(!argv.iter().any(|a| a.contains("smart-jelly") || a.contains("mcp") || a.contains("skip-permissions") || a == "--yolo" || a == "--always-approve"), "{argv:?}");
            match engine {
                Engine::Gemini => {
                    assert_eq!(after(&argv, "--mode"), Some("default"));
                    assert!(argv.iter().any(|a| a == "--sandbox"));
                    let sent: serde_json::Value = serde_json::from_str(fake.got("stdin").trim()).unwrap();
                    assert_eq!(sent["message"]["content"], "You are the Launch agent.\n\nWhat is next?");
                }
                _ => {
                    // A to-do may look things up on the web; nothing else.
                    assert_eq!((after(&argv, "--tools"), after(&argv, "--max-turns"), after(&argv, "--permission-mode")), (Some("web_search,web_fetch"), Some("30"), Some("dontAsk")));
                    let denied: Vec<&str> = argv.windows(2).filter(|w| w[0] == "--deny").map(|w| w[1].as_str()).collect();
                    assert_eq!(denied, ["Bash", "Edit", "Write", "Read", "Grep", "MCPTool"]);
                    assert_eq!(fake.got("promptfile"), "You are the Launch agent.\n\nWhat is next?");
                }
            }
            drop(fake);
        }
    }

    #[test]
    fn gemini_and_grok_are_chosen_only_after_they_answered_and_keep_their_own_picks() {
        let both = Both::new();
        let s = Storage::in_memory_for_tests();
        // Gemini fails its one question: nothing changes.
        both.set(Engine::Gemini, "out", &stream_lines(&[gemini_result("ERROR", "", Some("authentication required"))]));
        let did = switch(ThinksWith::Gemini, false, &never).unwrap();
        assert_eq!((did.ok, did.note.as_deref()), (false, Some("Gemini didn't answer. Check that it is signed in, then try again.")));
        assert_eq!(crate::own_ai::thinks_with(), None);
        both.set(Engine::Gemini, "out", GEMINI_READY);
        assert!(switch(ThinksWith::Gemini, false, &never).unwrap().ok);
        assert_eq!(account_rows().into_iter().filter(|r| r.in_use).map(|r| r.id).collect::<Vec<_>>(), ["gemini"]);
        assert!(switch(ThinksWith::Grok, false, &never).unwrap().ok);
        assert_eq!(crate::own_ai::thinks_with(), Some(ThinksWith::Grok));
        // Their own picks: only a listed value, and never another account's model.
        for (engine, id) in [(Engine::Gemini, "gemini"), (Engine::Grok, "grok")] {
            let o = account_options(&s, engine);
            assert_eq!((o.id, o.model.as_str(), o.effort.as_str()), (id, "", ""));
            assert_eq!(o.models.iter().map(|m| m.value).collect::<Vec<_>>(), [""]);
            assert_eq!(o.efforts.iter().map(|e| e.value).collect::<Vec<_>>(), ["", "low", "medium", "high"]);
            assert_eq!(save_account_options(&s, engine, "gpt-6.2-sol", "").unwrap_err(), NOT_A_CHOICE);
            assert_eq!(save_account_options(&s, engine, "", "max").unwrap_err(), NOT_A_CHOICE);
            assert_eq!(save_account_options(&s, engine, "", "medium").unwrap().effort, "medium");
        }
        assert_eq!(account_options(&s, Engine::Claude).effort, "", "one account's picks are not another's");
        let t = thinking_of(Some(Engine::Gemini), false, false, None);
        assert_eq!((t.kind, t.id, t.name, t.model_label), ("account", Some("gemini"), Some("Gemini"), None));
        for c in choices(Some(Engine::Gemini)).0.iter().chain(&choices(Some(Engine::Grok)).0) {
            let words = format!("{} {}", c.label, c.note.unwrap_or(""));
            assert!(!words.chars().any(|ch| ch.is_ascii_digit() || ch == '\u{2014}' || ch == '\u{2013}'), "{words}");
        }
    }

    /// One real question to the real Antigravity or Grok Build, on the
    /// person's own plan. Run by name only, once each is installed and
    /// signed in: `cargo test --lib own_engine::tests::live_gemini -- --ignored`.
    #[test]
    #[ignore]
    fn live_gemini_one_tiny_question() {
        let bin = crate::coding::find("agy").expect("agy is installed");
        assert_eq!(crate::coding_setup::ask_sign_in("agy", &bin, &crate::coding::tool_path()).signed_in, Some(true), "agy models did not list models");
        TEST.with(|t| *t.borrow_mut() = Some(TestSetup { engine: Engine::Gemini, bin, relay: None }));
        let got = check(Engine::Gemini);
        TEST.with(|t| *t.borrow_mut() = None);
        assert!(got.unwrap().to_lowercase().contains("ready"));
    }

    #[test]
    #[ignore]
    fn live_grok_one_tiny_question() {
        let bin = crate::coding::find("grok").expect("grok is installed");
        assert_eq!(crate::coding_setup::ask_sign_in("grok", &bin, &crate::coding::tool_path()).signed_in, Some(true), "grok is not signed in");
        TEST.with(|t| *t.borrow_mut() = Some(TestSetup { engine: Engine::Grok, bin, relay: None }));
        let got = check(Engine::Grok);
        TEST.with(|t| *t.borrow_mut() = None);
        assert!(got.unwrap().to_lowercase().contains("ready"));
    }

    /// One real question to the real app, on the person's own plan. Run by
    /// name only: `cargo test --lib own_engine::tests::live -- --ignored`.
    #[test]
    #[ignore]
    fn live_one_tiny_question_to_the_real_app() {
        let bin = crate::coding::find("claude").expect("claude is installed");
        TEST.with(|t| *t.borrow_mut() = Some(TestSetup { engine: Engine::Claude, bin, relay: None }));
        let got = check(Engine::Claude);
        let usage = usage_of(Engine::Claude);
        TEST.with(|t| *t.borrow_mut() = None);
        assert!(got.unwrap().to_lowercase().contains("ready"));
        // The real app said how much of the plan is used, with nothing personal in it.
        let usage = usage.expect("the app reported its limits");
        println!("{}", serde_json::to_string(&usage).unwrap());
        assert!(usage.windows.iter().any(|w| w.kind == "five_hour" && w.used_percent.is_some() && w.resets_at.is_some()));
    }
}
