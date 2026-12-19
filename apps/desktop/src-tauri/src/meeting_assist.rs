//! Real-time assist: answers to what was just asked on a call, whether or
//! not memory holds the answer.
//!
//! The meeting helper (`meeting_helper.rs`) only speaks when memory has a
//! source, so a general question -- "what database would you pick for an
//! event log?", "what's the capital of Australia?" -- met silence, while
//! the reader answered wrong (live test, 2026-09-30). This answers it:
//! from memory where memory knows, from general knowledge where it does
//! not, and from the web when the question is about something current.
//! Each answer says which, so general knowledge is never mistaken for the
//! reader's own record.
//!
//! When it answers. The live transcript ends a "sentence" on a 0.3 s
//! pause, which split three of four real questions in two ("…what
//! database would you" / "pick for an event log…", 3.5 s apart). So the
//! other side's lines are gathered into one TURN, answered only once they
//! have stopped: no live guess in progress, and 1.2 s with nothing new.
//! One call both decides and answers -- its first line is `NONE`,
//! `WEB: <query>` or `ANSWER` -- so small talk costs one short reply and a
//! real question streams straight onto the card (~1.7 s to first words,
//! measured). Several questions in one turn get one card answering each.
//!
//! ⌥Space ("help me now") asks for the most useful thing to say right
//! now, whether or not a question was asked, and skips the card queue.
//!
//! The card queue lives here too (`present`), shared with the memory
//! cards: one card on screen, a card never swapped out before it has had
//! time to be read (except by ⌥Space), at most two waiting, stale ones
//! dropped. Every answer is saved to the call's helper history, shown or
//! not.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use tauri::{AppHandle, Emitter, Manager};

use crate::meeting_helper::Card;
use crate::meeting_transcribe::{log_meeting, Line, Speaker};
use crate::storage::Storage;

/// "Answer questions as they're asked": on, with a switch.
pub const AUTO_SETTING: &str = "meeting_assist_auto";
/// "Hide Jelly Assisted Messages for Others": keeps the card and the notch
/// out of screen shares and recordings.
pub const PRIVATE_SETTING: &str = "meeting_assist_private";
/// "Suggest answers about me and my choices": when someone asks the reader
/// to decide, prefer, plan or describe their own work, a card offers a
/// framed answer marked (suggestion), built on what Jelly knows about them.
/// Off: those get no card, and only questions about the world do. Some
/// people want help where memory can't give it, like framing an answer
/// about design choices and preferences -- so it is the reader's to
/// choose. Off for someone who never chose.
pub const SUGGEST_SETTING: &str = "meeting_assist_suggest";
/// ⌥Space, claimed only while a meeting is being assisted: other apps
/// use it too, and taking it for good would break theirs.
pub const HELP_NOW_HOTKEY: &str = "alt+space";

/// How long the other side must have stopped before their turn is over,
/// by how their last sentence ended (the live transcript punctuates):
/// a question is answered at once -- the transcript already waited 0.3 s
/// to call it finished -- a finished sentence after a short beat, and an
/// unfinished one ("What did the Addit…", "…would you") after a long one,
/// because more is coming. Measured on the 2026-09-30 test call: waiting
/// a flat 1.2 s cost every answer that 1.2 s, and still split questions
/// that paused mid-way.
const QUESTION_SETTLE: Duration = Duration::from_millis(150);
const TURN_SILENCE: Duration = Duration::from_millis(1200);
const UNFINISHED_SILENCE: Duration = Duration::from_millis(3000);
const POLL: Duration = Duration::from_millis(100);
/// More of the same turn arriving this soon after an answer started means
/// the question was not finished: the answer restarts with all of it, in
/// the same card.
const RESTART_WINDOW: Duration = Duration::from_secs(4);
/// A question asked again this soon is not answered again (the test call
/// repeated six of its questions, and each repeat was a fresh card).
const REPEAT_WINDOW: Duration = Duration::from_secs(150);
/// The transcript lines the model sees around the turn.
const CONTEXT_LINES: usize = 16;
/// Memory hits the answer sees, and how much of each. Was 4 x 280 chars;
/// the reader-free memory benchmark (2026-09-29) answered 40/46 with eight
/// fuller hits against 33/46 with the narrow window.
const RETRIEVED: usize = 8;
const RETRIEVED_CHARS: usize = 450;
/// A hard ceiling per call, so a runaway loop cannot become a bill.
const MAX_ANSWERS: u64 = 300;

/// Card queue rules.
const QUEUE_MAX: usize = 2;
const QUEUE_STALE: Duration = Duration::from_secs(45);

pub const CARD_OPACITY_SETTING: &str = "helper_card_opacity";

/// What someone who never chose gets: Subtle, no suggestions about
/// them, Light cards, hidden from others. A stored choice always wins.
pub const AUTO_DEFAULT: bool = true;
pub const SUGGEST_DEFAULT: bool = false;
pub const PRIVATE_DEFAULT: bool = true;
/// "Light" in Settings: 85% of the card's background kept.
pub const CARD_OPACITY_DEFAULT: i64 = 85;

pub fn auto_enabled(storage: &Storage) -> bool {
    storage.get_bool_setting(AUTO_SETTING, AUTO_DEFAULT)
}

pub fn suggest_enabled(storage: &Storage) -> bool {
    storage.get_bool_setting(SUGGEST_SETTING, SUGGEST_DEFAULT)
}

pub fn private_enabled(storage: &Storage) -> bool {
    storage.get_bool_setting(PRIVATE_SETTING, PRIVATE_DEFAULT)
}

struct Assist {
    on: AtomicBool,
    generation: AtomicU64,
    /// Transcript lines already answered or passed over.
    consumed: AtomicU64,
    busy: AtomicBool,
    answers: AtomicU64,
}

fn assist() -> &'static Assist {
    static A: OnceLock<Assist> = OnceLock::new();
    A.get_or_init(|| Assist {
        on: AtomicBool::new(false),
        generation: AtomicU64::new(0),
        consumed: AtomicU64::new(0),
        busy: AtomicBool::new(false),
        answers: AtomicU64::new(0),
    })
}

/// Starts listening for turns. Called when the meeting helper starts.
pub fn start(app: &AppHandle) {
    let a = assist();
    let gen = a.generation.fetch_add(1, Ordering::SeqCst) + 1;
    a.on.store(true, Ordering::SeqCst);
    a.answers.store(0, Ordering::Relaxed);
    a.busy.store(false, Ordering::SeqCst);
    // Nothing said before the helper came on is answered.
    let already = app.state::<crate::meeting_audio::MeetingAudio>().transcript.snapshot().lines.len();
    a.consumed.store(already as u64, Ordering::SeqCst);
    answered_cards().lock().unwrap().clear();
    {
        let storage = app.state::<Storage>();
        *about_you().lock().unwrap() = format!(
            "{}{}{}",
            crate::profile::about_block(&storage),
            crate::profile::told_block(&storage),
            crate::picker::pick_now(&storage, &crate::picker::talk_work(&storage, "A live call they are in now: Jelly suggests answers about them during it."), 3_000, "meeting").block
        );
    }
    *call_state().lock().unwrap() = CallState { kind: CallKind::Unsure, judged_at: None, judging: false };
    screen().lock().unwrap().reset();
    claim_hotkey(app, true);
    let app = app.clone();
    std::thread::spawn(move || {
        let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run(&app, gen)));
        if res.is_err() {
            log_meeting("assist thread panicked -- notes are unaffected");
        }
    });
}

pub fn stop(app: &AppHandle) {
    let a = assist();
    if !a.on.swap(false, Ordering::SeqCst) {
        return;
    }
    a.generation.fetch_add(1, Ordering::SeqCst);
    claim_hotkey(app, false);
    screen().lock().unwrap().reset();
    log_meeting(&format!("assist off: {} answer(s)", a.answers.load(Ordering::Relaxed)));
}

/// Whether a call is being assisted right now: ⌥Space is "help now"
/// while it is, and quick ask otherwise.
pub fn is_on() -> bool {
    assist().on.load(Ordering::SeqCst)
}

fn claim_hotkey(app: &AppHandle, claim: bool) {
    use tauri_plugin_global_shortcut::GlobalShortcutExt;
    // Quick ask already holds ⌥Space for the whole session, and the
    // shortcut handler sends it here while a call is assisted.
    if crate::quick_ask_holds_key() {
        return;
    }
    let gs = app.global_shortcut();
    if claim {
        // The overlay can be set to ⌥Space by the reader; never take it
        // from them.
        if crate::overlay_hotkey() == HELP_NOW_HOTKEY {
            log_meeting("assist: ⌥Space is the overlay's chord here -- help-now has no key this call");
            return;
        }
        if let Err(e) = gs.register(HELP_NOW_HOTKEY) {
            log_meeting(&format!("assist: could not claim ⌥Space ({e}) -- another app holds it"));
        }
    } else {
        let _ = gs.unregister(HELP_NOW_HOTKEY);
    }
}

/// ⌥Space: the most useful thing to say right now.
pub fn help_now(app: &AppHandle) {
    run_on_demand(app, Trigger::HelpNow);
}

/// A quick action from the card. Returns false outside an assisted call
/// or for an unknown action.
pub fn quick_action(app: &AppHandle, action: &str) -> bool {
    let Some(a) = QuickAction::parse(action) else { return false };
    if !assist().on.load(Ordering::SeqCst) {
        return false;
    }
    run_on_demand(app, Trigger::Action(a));
    true
}

/// A question the reader typed into the card during the call.
pub fn ask(app: &AppHandle, question: &str) -> bool {
    let a = assist();
    let q = question.trim().to_string();
    if !a.on.load(Ordering::SeqCst) || q.is_empty() {
        return false;
    }
    let lines = app.state::<crate::meeting_audio::MeetingAudio>().transcript.snapshot().lines;
    let app = app.clone();
    let gen = a.generation.load(Ordering::SeqCst);
    log_meeting(&format!("assist: typed question ({} words)", q.split_whitespace().count()));
    std::thread::spawn(move || answer(&app, gen, &q, &lines, Trigger::Typed, None, None));
    true
}

fn run_on_demand(app: &AppHandle, trigger: Trigger) {
    let a = assist();
    if !a.on.load(Ordering::SeqCst) {
        return;
    }
    let lines = app.state::<crate::meeting_audio::MeetingAudio>().transcript.snapshot().lines;
    // The latest thing the other side said, not everything since the last
    // answer: on the test call, Fact-check checked an iPhone question from
    // minutes before instead of "The Eiffel Tower is in Rome, right?".
    // The older lines are still in the context.
    let turn = latest_turn(&lines);
    a.consumed.store(lines.len() as u64, Ordering::SeqCst);
    let app = app.clone();
    let gen = a.generation.load(Ordering::SeqCst);
    log_meeting(&format!("assist: on demand ({trigger:?})"));
    std::thread::spawn(move || answer(&app, gen, &turn, &lines, trigger, None, None));
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Trigger {
    Turn,
    HelpNow,
    /// A quick action the reader chose on the card.
    Action(QuickAction),
    /// A question the reader typed into the card.
    Typed,
}

impl Trigger {
    /// What the card calls itself for this kind of answer.
    fn label(self) -> &'static str {
        match self {
            Trigger::Turn => "Live answer",
            Trigger::HelpNow | Trigger::Action(QuickAction::WhatToSay) => "What to say",
            Trigger::Action(QuickAction::FollowUps) => "Follow-ups",
            Trigger::Action(QuickAction::FactCheck) => "Fact-check",
            Trigger::Action(QuickAction::Explain) => "Explain",
            Trigger::Action(QuickAction::Recap) => "Recap",
            Trigger::Typed => "You asked",
        }
    }
}

/// The card's quick actions.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum QuickAction {
    WhatToSay,
    FollowUps,
    FactCheck,
    Explain,
    Recap,
}

impl QuickAction {
    pub fn parse(s: &str) -> Option<QuickAction> {
        Some(match s {
            "say" | "what_to_say" => QuickAction::WhatToSay,
            "followups" | "follow_ups" => QuickAction::FollowUps,
            "factcheck" | "fact_check" => QuickAction::FactCheck,
            "explain" => QuickAction::Explain,
            "recap" => QuickAction::Recap,
            _ => return None,
        })
    }
    fn instruction(self) -> &'static str {
        match self {
            QuickAction::WhatToSay => HELP_NOW,
            QuickAction::FollowUps => crate::named_prompt!("meeting_assist.follow_ups", "The reader asked for FOLLOW-UP QUESTIONS. Do not answer NONE: give two or three sharp questions they could ask next about what was just discussed, each as a headline line followed by 'Say: ' with the question as they would ask it."),
            QuickAction::FactCheck => crate::named_prompt!("meeting_assist.fact_check", "The reader asked to FACT-CHECK the last claim made (by anyone). Do not answer NONE: headline with the verdict (true, partly true, false or can't tell), one or two lines of why, and 'Say: ' with a tactful line. Use WEB: if it needs current facts."),
            QuickAction::Explain => crate::named_prompt!("meeting_assist.explain", "The reader asked to EXPLAIN the term, name or idea just used that they may not know. Do not answer NONE: headline with the term, one or two plain lines, and 'Say: ' with a line that shows they follow."),
            QuickAction::Recap => crate::named_prompt!("meeting_assist.recap", "The reader asked for a RECAP of the call so far. Do not answer NONE: up to three headlines (decided, open, next), each with one line, and a final 'Say: ' summing up in one sentence."),
        }
    }
}

/// An answer being written, and how to call it off.
struct Inflight {
    /// Where its turn started in the transcript.
    from: usize,
    /// How many of the other side's lines it was answering.
    others_at_fire: usize,
    id: String,
    cancel: Arc<AtomicBool>,
    done: Arc<AtomicBool>,
    fired: Instant,
}

fn run(app: &AppHandle, gen: u64) {
    let a = assist();
    let audio = app.state::<crate::meeting_audio::MeetingAudio>();
    let storage = app.state::<Storage>();
    let mut last_len = 0usize;
    let mut last_partial = String::new();
    let mut last_change = Instant::now();
    let mut inflight: Option<Inflight> = None;
    let mut answered: Vec<(Vec<String>, Instant)> = Vec::new();
    let mut prefetch = Prefetcher::default();
    loop {
        std::thread::sleep(POLL);
        if a.generation.load(Ordering::SeqCst) != gen || !a.on.load(Ordering::SeqCst) {
            return;
        }
        pump(app);
        let snap = audio.transcript.snapshot();
        if snap.lines.len() != last_len || snap.partial_others != last_partial {
            last_len = snap.lines.len();
            last_partial = snap.partial_others.clone();
            last_change = Instant::now();
        }
        let quiet = last_change.elapsed();
        let from = a.consumed.load(Ordering::SeqCst) as usize;

        // Memory, searched while they are still talking, so it is ready
        // the moment they stop (it took ~1.5 s after, on the test call).
        let so_far = format!("{} {}", others_since(&snap.lines, from), snap.partial_others).trim().to_string();
        prefetch.maybe_start(app, &so_far);
        maybe_judge_call(gen, &snap.lines);

        // More of a turn whose answer is still being written: the question
        // was not finished. Call that answer off and answer all of it, in
        // the same card.
        if let Some(f) = inflight.as_ref().filter(|f| !f.done.load(Ordering::SeqCst)) {
            let now_others = others_count(&snap.lines, f.from);
            if now_others > f.others_at_fire && f.fired.elapsed() < RESTART_WINDOW {
                let turn = others_since(&snap.lines, f.from);
                if turn_is_over(&turn, &snap.partial_others, quiet) {
                    f.cancel.store(true, Ordering::SeqCst);
                    log_meeting("assist: more of the same question arrived -- answering all of it");
                    a.consumed.store(snap.lines.len() as u64, Ordering::SeqCst);
                    let next = fire(app, gen, &turn, &snap.lines, f.from, now_others, Some(f.id.clone()));
                    inflight = Some(next);
                }
            }
            continue;
        }

        let turn = others_since(&snap.lines, from);
        if !turn_is_over(&turn, &snap.partial_others, quiet) {
            continue;
        }
        a.consumed.store(snap.lines.len() as u64, Ordering::SeqCst);
        let mode = crate::meeting_helper::mode(&storage);
        if !auto_enabled(&storage) || !mode.allows("answer") || crate::meeting_helper::dismissed() {
            continue;
        }
        if a.answers.load(Ordering::Relaxed) >= MAX_ANSWERS {
            continue;
        }
        if let Some(why) = off_language(&snap.lines, from) {
            log_meeting(&format!("assist: not answered -- {why}"));
            continue;
        }
        answered.retain(|(_, at)| at.elapsed() < REPEAT_WINDOW);
        let words = turn_words(&turn);
        if answered.iter().any(|(w, _)| same_question(w, &words)) {
            log_meeting("assist: asked again -- already answered");
            continue;
        }
        answered.push((words, Instant::now()));
        let n = others_count(&snap.lines, from);
        inflight = Some(fire(app, gen, &turn, &snap.lines, from, n, None));
    }
}

/// A call needs this many words with a language tag before a language
/// counts as one it is not speaking, and a language under this share of
/// them is one it is not.
const LANG_MIN_CALL_WORDS: usize = 60;
const LANG_MIN_SHARE: f64 = 0.05;
/// A turn is off-language when at least this share of its tagged words is.
const LANG_TURN_SHARE: f64 = 0.6;

/// Why the other side's latest turn should not be answered on its own:
/// most of it was heard in a language the call has hardly used. On the
/// 2026-10-02 Hindi and English call, short Hindi phrases came back from
/// the recogniser as Spanish ("¿Viste a buscar una pareja?") and were
/// answered. Uses the recogniser's own per-word language, never a guess
/// from the text. The line stays in the transcript; only the automatic
/// card is held back -- ⌥Space and a typed question still answer.
///
/// A call that really does switch language is followed: each skipped
/// line still counts towards the call's languages, so after a few lines
/// the new language is one the call speaks.
pub fn off_language(lines: &[Line], from: usize) -> Option<String> {
    let words = |l: &Line| l.text.split_whitespace().count();
    let mut call: std::collections::BTreeMap<&str, usize> = Default::default();
    for l in lines.iter().take(from) {
        if let Some(lang) = l.lang.as_deref() {
            *call.entry(lang).or_default() += words(l);
        }
    }
    let total: usize = call.values().sum();
    if total < LANG_MIN_CALL_WORDS {
        return None;
    }
    let share = |lang: &str| call.get(lang).copied().unwrap_or(0) as f64 / total as f64;
    let (mut tagged, mut off) = (0usize, std::collections::BTreeMap::<&str, usize>::new());
    for l in lines.iter().skip(from).filter(|l| l.speaker == Speaker::Others) {
        let Some(lang) = l.lang.as_deref() else { continue };
        tagged += words(l);
        if share(lang) < LANG_MIN_SHARE {
            *off.entry(lang).or_default() += words(l);
        }
    }
    let off_words: usize = off.values().sum();
    if tagged == 0 || (off_words as f64) < LANG_TURN_SHARE * tagged as f64 {
        return None;
    }
    let heard = off.keys().copied().collect::<Vec<_>>().join("/");
    let mut mix: Vec<(&str, usize)> = call.into_iter().collect();
    mix.sort_by(|a, b| b.1.cmp(&a.1));
    let mix = mix.iter().take(3).map(|(l, n)| format!("{l} {:.0}%", 100.0 * *n as f64 / total as f64)).collect::<Vec<_>>().join(", ");
    Some(format!("heard as {heard} in a call that is {mix} (likely misheard)"))
}

/// Starts answering a turn, on its own thread.
fn fire(app: &AppHandle, gen: u64, turn: &str, lines: &[Line], from: usize, others: usize, id: Option<String>) -> Inflight {
    let cancel = Arc::new(AtomicBool::new(false));
    let done = Arc::new(AtomicBool::new(false));
    let id = id.unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
    let (app2, turn2, lines2, id2, cancel2, done2) = (app.clone(), turn.to_string(), lines.to_vec(), id.clone(), cancel.clone(), done.clone());
    std::thread::spawn(move || {
        answer(&app2, gen, &turn2, &lines2, Trigger::Turn, Some(id2), Some(cancel2));
        done2.store(true, Ordering::SeqCst);
    });
    Inflight { from, others_at_fire: others, id, cancel, done, fired: Instant::now() }
}

fn others_count(lines: &[Line], from: usize) -> usize {
    lines.iter().skip(from).filter(|l| l.speaker == Speaker::Others).count()
}

/// The other side's most recent turn: their lines since the reader last
/// spoke, at most the last four.
pub fn latest_turn(lines: &[Line]) -> String {
    let mut picked: Vec<&str> = Vec::new();
    for l in lines.iter().rev() {
        if l.speaker == Speaker::Me {
            if picked.is_empty() {
                continue;
            }
            break;
        }
        picked.push(l.text.trim());
        if picked.len() == 4 {
            break;
        }
    }
    picked.reverse();
    picked.join(" ")
}

/// A turn's words, for telling a repeated question from a new one.
fn turn_words(turn: &str) -> Vec<String> {
    let mut w: Vec<String> = turn
        .split(|c: char| !c.is_alphanumeric())
        .filter(|t| t.chars().count() >= 3)
        .map(|t| t.to_lowercase())
        .collect();
    w.sort();
    w.dedup();
    w
}

/// The same question asked again: most of its words are the same words.
/// Word overlap, not meaning -- a repeat on a call is near-verbatim ("What's
/// the time difference between Pune and San Francisco?" twice).
pub fn same_question(a: &[String], b: &[String]) -> bool {
    if a.is_empty() || b.is_empty() {
        return false;
    }
    let shared = a.iter().filter(|w| b.contains(w)).count() as f64;
    let smaller = a.len().min(b.len()) as f64;
    shared / smaller >= 0.75
}

/// Memory, looked up while the other side is still talking.
#[derive(Default)]
struct Prefetcher {
    asked: String,
    at: Option<Instant>,
}

/// Cards answered on this call, newest last, so a question asked again in
/// other words is seen as answered. Word overlap (`same_question`) misses
/// those: "credits खाएगा" and "costing करके देखो" share no words and got
/// a card each on the 2026-10-02 call.
fn answered_cards() -> &'static Mutex<Vec<(String, Instant)>> {
    static C: OnceLock<Mutex<Vec<(String, Instant)>>> = OnceLock::new();
    C.get_or_init(|| Mutex::new(Vec::new()))
}

/// How long a card counts as already answered, and how many are named.
const ANSWERED_FOR: Duration = Duration::from_secs(300);
const ANSWERED_SHOWN: usize = 3;

fn note_answered(body: &str) {
    let mut c = answered_cards().lock().unwrap();
    c.push((headline(body), Instant::now()));
    c.retain(|(_, at)| at.elapsed() < ANSWERED_FOR);
}

fn recent_headlines() -> Vec<String> {
    let c = answered_cards().lock().unwrap();
    let fresh: Vec<String> = c.iter().filter(|(_, at)| at.elapsed() < ANSWERED_FOR).map(|(h, _)| h.clone()).collect();
    fresh[fresh.len().saturating_sub(ANSWERED_SHOWN)..].to_vec()
}

fn prefetched() -> &'static Mutex<Option<(String, Vec<String>)>> {
    static P: OnceLock<Mutex<Option<(String, Vec<String>)>>> = OnceLock::new();
    P.get_or_init(|| Mutex::new(None))
}

/// The look-up still running, by the text it was asked for. On the
/// 2026-09-30 re-test the answer looked only at FINISHED look-ups, and the
/// one for the whole question was nearly always still running when the
/// question ended -- so 7 of 8 answers searched again from scratch
/// (1.5-1.9 s). Waiting for the one in flight costs only what is left of it.
fn running() -> &'static Mutex<Option<(String, Instant)>> {
    static R: OnceLock<Mutex<Option<(String, Instant)>>> = OnceLock::new();
    R.get_or_init(|| Mutex::new(None))
}

/// How much of a question's words a look-up's text contains.
fn coverage(query: &[String], text: &str) -> f64 {
    let t = turn_words(text);
    query.iter().filter(|w| t.contains(w)).count() as f64 / (query.len().max(1) as f64)
}

impl Prefetcher {
    fn maybe_start(&mut self, app: &AppHandle, text: &str) {
        if text.split_whitespace().count() < 3 {
            return;
        }
        let grew = text.split_whitespace().count() >= self.asked.split_whitespace().count() + 2 || !text.starts_with(self.asked.split_whitespace().next().unwrap_or(""));
        if !grew || self.at.is_some_and(|t| t.elapsed() < Duration::from_millis(500)) {
            return;
        }
        self.asked = text.to_string();
        self.at = Some(Instant::now());
        *running().lock().unwrap() = Some((text.to_string(), Instant::now()));
        let (app, text) = (app.clone(), text.to_string());
        std::thread::spawn(move || {
            let t = Instant::now();
            let found = retrieve(&app.state::<Storage>(), &app.state::<crate::vector_store::VectorStore>(), &text);
            log_meeting(&format!("assist: memory looked up ahead in {} ms", t.elapsed().as_millis()));
            *prefetched().lock().unwrap() = Some((text.clone(), found));
            let mut r = running().lock().unwrap();
            if r.as_ref().is_some_and(|(t, _)| *t == text) {
                *r = None;
            }
        });
    }
}

/// Everything Jelly keeps, not captures alone -- see
/// `memory_search::recall_lines`.
fn retrieve(storage: &Storage, vectors: &crate::vector_store::VectorStore, query: &str) -> Vec<String> {
    crate::memory_search::recall_lines(storage, vectors, query, crate::jobs::now_ms(), RETRIEVED, RETRIEVED_CHARS, true)
}

/// Memory for this turn: the lookup made while they talked when it covers
/// the turn, else a fresh one.
fn memory_for(storage: &Storage, vectors: &crate::vector_store::VectorStore, query: &str) -> Vec<String> {
    let q = turn_words(query);
    // "Okay, bye" has nothing to look up.
    if q.len() < 2 {
        return Vec::new();
    }
    // A look-up covering this question is still running: wait for it,
    // briefly, rather than starting another from nothing.
    let waiting_for = running().lock().unwrap().clone().filter(|(text, _)| coverage(&q, text) >= 0.6);
    if let Some((text, started)) = waiting_for {
        let t = Instant::now();
        while t.elapsed() < Duration::from_millis(2500) {
            if let Some((done, found)) = prefetched().lock().unwrap().clone() {
                if done == text {
                    log_meeting(&format!(
                        "assist: memory from the look-up already running (waited {} ms of its {} ms)",
                        t.elapsed().as_millis(),
                        started.elapsed().as_millis()
                    ));
                    return found;
                }
            }
            std::thread::sleep(Duration::from_millis(40));
        }
    }
    if let Some((text, found)) = prefetched().lock().unwrap().clone() {
        if coverage(&q, &text) >= 0.6 {
            return found;
        }
    }
    let t = Instant::now();
    let found = retrieve(storage, vectors, query);
    log_meeting(&format!("assist: memory looked up on the spot in {} ms", t.elapsed().as_millis()));
    found
}

/// The other side's words since `from`, as one turn. The reader's own
/// lines in between are left out of the turn (they stay in the context):
/// overlap is normal, and "Wait, what's the" / "price per seat?" arrive
/// either side of whatever the reader was saying.
pub fn others_since(lines: &[Line], from: usize) -> String {
    lines
        .iter()
        .skip(from)
        .filter(|l| l.speaker == Speaker::Others)
        .map(|l| l.text.trim())
        .filter(|t| !t.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

/// Whether the other side has finished: something new, nothing mid-word,
/// and quiet for as long as the way their last sentence ended calls for.
pub fn turn_is_over(turn: &str, partial_others: &str, quiet_for: Duration) -> bool {
    let t = turn.trim_end();
    if t.split_whitespace().count() < 2 || !partial_others.trim().is_empty() {
        return false;
    }
    let need = if t.ends_with('?') || t.ends_with('？') {
        QUESTION_SETTLE
    } else if !t.ends_with("...") && !t.ends_with('…') && (t.ends_with('.') || t.ends_with('!') || t.ends_with('।') || t.ends_with('。')) {
        TURN_SILENCE
    } else {
        UNFINISHED_SILENCE
    };
    quiet_for >= need
}

/// The live answer prompt. Its first line is a label (`verdict`), and only
/// a gap in what the reader knows earns a card.
const SYSTEM: &str = crate::named_prompt!("meeting_assist.system", "You are Jelly, helping the reader live in a meeting. You see TODAY, who the call is with, what it is about, PREP, what the reader's memory holds (MEMORY), cards you already gave (ALREADY ANSWERED), the recent transcript ('You' is the reader, 'Them' is everyone else), and THEIR TURN: what the other side just said.\nA card costs the reader attention mid-conversation. It is worth it only when THEIR TURN asks something the reader may not know right now and must answer well. Most turns in a conversation are not that, and a line ending in '?' is not enough.\nYour FIRST LINE is exactly one label:\nANSWER: a factual, technical, how-to or general-knowledge question; a question the reader is being tested on in an interview, sales or client call (a situational or 'how would you handle' question, 'do you have any questions for me?', and prompts like 'imagine...', 'tell me about a time...' even with no question mark); a factually wrong claim worth correcting; or anything MEMORY truly answers. Alone on the line; the answer starts on the next line. A turn can hold several things: if ANY part of it earns ANSWER, the label is ANSWER and you answer that part, whatever else was said around it ('Click that. What port does HTTPS use by default?').\nWEB: <search query>: a question that earns a card, when the answer may have changed since your training, which ended months before TODAY: the latest or newest anything (phones, models, versions, releases), current prices and rates, news, scores, weather, schedules, who holds a role now. These are ALWAYS WEB, never ANSWER: a card saying you cannot verify it is worth nothing. When in doubt about recency, WEB. If ANY question in THEIR TURN needs WEB, the label is WEB, with one query for that part; the web answer covers the others too. Nothing after that line.\nINSTRUCTION: they tell the reader to do something: click, select, upload, share the screen, continue, try, ask, show.\nOPINION: they ask what the reader thinks, likes, prefers or plans ('how is the UI?', 'is it good?', 'what should the video show?'). The reader has their own view.\nOWN: about the reader's own facts, work, product, plans or history (what they did, sent, decided, built, priced; how their product works, was built or tested, or what it can do; their name, age or availability), and MEMORY does not state it. The reader knows their own work better than any card. OWN outranks every other rule, whatever the CALL: in an interview or a pitch too, a question about the reader's own product, work, plans or history earns a card only when MEMORY states the answer, never a general-knowledge guess at it.\nREMARK: a statement, story, complaint, reaction, suggestion, thinking aloud, a rhetorical question, or a question they answer themselves.\nCHECK: a greeting, audio or video check ('can you hear me?', 'should I repeat?'), small talk, a goodbye.\nGARBLED: THEIR TURN does not fit this conversation: a misheard line, words that make no sense here, or a sudden language nobody on the call is speaking (a Spanish line in a Hindi and English call is a mishearing).\nREPEAT: a card in ALREADY ANSWERED covers this same question, even in other words. Only those cards count: a question asked twice in the transcript with no card yet is NOT a repeat, and a new question is never one.\nHow much to offer depends on the call. CALL, when given, says which kind this is; without it, judge from the transcript. In an interview, sales or client call, the reader must answer well: lean ANSWER for any question put to them that general knowledge can help with (skills, situations, facts of the world), but never for their own facts (OWN). In a working session with a colleague, where they are building, testing or chatting together, only a clear factual question earns ANSWER: their remarks, suggestions, plans and questions about the work in front of them are not questions for a card, even when phrased as one.\nLabels belong on the first line only. After ANSWER, cover EVERY question in THEIR TURN that earns one, in the order asked, and leave out any part that does not, silently: never write a label, or a note that you cannot help, inside the answer. For each: a headline of at most 6 words on its own line, then one or two lines starting '- ' of at most 15 words each, then a line starting 'Say: ' with words the reader can use as they are. End each headline with (from memory) when MEMORY answers it, otherwise (general knowledge). These two marks are always in English exactly as written, whatever language the answer is in. (from memory) means the MEMORY section above states it; what was said earlier in this call is not MEMORY. Use MEMORY only when it truly answers; never invent the reader's own facts (promises, dates, prices they quoted) from general knowledge. No preamble, no markdown headers, no bold. Answer in the language of THEIR TURN.");

/// Added to `SYSTEM` while "Suggest answers about me and my choices" is on.
const SUGGEST_RULES: &str = crate::named_prompt!("meeting_assist.suggest_rules", "\nSUGGESTIONS ARE ON: the reader wants help framing answers about themselves. This replaces OPINION and narrows OWN:\n- A question asking the reader to decide, choose, prefer or plan, or to explain or describe their own work or product, earns ANSWER with a suggestion: what they could say, built on ABOUT THE USER, what THE USER TOLD JELLY, and MEMORY. End its headline with (suggestion), in English exactly. Suggest; never state as fact anything those sections do not say. Frame it as their choice ('I'd lean towards...', 'One way to put it...').\n- OWN stays, with no card, only for a bare fact that nothing here states and no suggestion can stand in for: whether they sent or did something, a date they promised, a price they quoted, their age, address or availability.\n- In a working session, a suggestion only when the colleague asks the reader directly for their view or decision and waits for it ('how did you test it?', 'whose audience is it? you tell me'). Their own opinion, a plan, a complaint, a tag question ('isn't it?', 'right?') or thinking aloud is not asking: REMARK.\n- A suggestion card looks like every card: a headline naming the topic, the lines, Say:. Never describe the task ('this calls for a decision...', 'offer a view...').\n");

/// The system prompt for this reader's choice of suggestions.
pub fn system_prompt(suggest: bool) -> String {
    if suggest {
        format!("{SYSTEM}{SUGGEST_RULES}")
    } else {
        SYSTEM.to_string()
    }
}

/// Labels that mean "no card". `NONE` and `UNKNOWN` are the labels before
/// 2026-10-03, still understood so a replay of the old prompt scores on
/// the same parser.
const NO_CARD: &[&str] = &["NONE", "UNKNOWN", "INSTRUCTION", "OPINION", "OWN", "REMARK", "CHECK", "GARBLED", "REPEAT", "INCOMPLETE", "UNCLEAR"];

const HELP_NOW: &str = crate::named_prompt!("meeting_assist.help_now", "The reader pressed 'help me now'. Do not answer NONE: give the single most useful thing for them right now: an answer to what was just asked, or else what to say or ask next.");

fn prompt(storage: &Storage, vectors: &crate::vector_store::VectorStore, turn: &str, lines: &[Line], trigger: Trigger) -> String {
    let (agenda, participants, prep) = crate::meeting_helper::assist_context();
    let now = crate::jobs::now_ms();
    let query = if turn.trim().is_empty() {
        lines.iter().rev().take(3).map(|l| l.text.as_str()).collect::<Vec<_>>().join(" ")
    } else {
        turn.to_string()
    };
    let _ = now;
    let memory = memory_for(storage, vectors, &query);
    // A recap reads the whole call; everything else the last few minutes.
    let take = if trigger == Trigger::Action(QuickAction::Recap) { 400 } else { CONTEXT_LINES };
    let recent: Vec<String> = lines
        .iter()
        .rev()
        .take(take)
        .rev()
        .map(|l| format!("{}: {}", if l.speaker == Speaker::Me { "You" } else { "Them" }, l.text))
        .collect();
    let on_screen = recent_headlines();
    let call = call_state().lock().unwrap().kind;
    let about = about_you().lock().unwrap().clone();
    render_prompt(&PromptParts { participants: &participants, agenda: &agenda, prep: &prep, memory: &memory, recent: &recent, on_screen: &on_screen, call, about: &about, turn }, trigger)
}

// ---- what kind of call this is ------------------------------------------

/// What kind of call this is, judged once the call has some length and
/// again every few minutes. Only `Working` raises the bar; `Unsure`, the
/// default, adds nothing to the prompt.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum CallKind {
    Unsure,
    Working,
    Stakes,
}

impl CallKind {
    fn prompt_line(self) -> Option<&'static str> {
        match self {
            CallKind::Unsure => None,
            CallKind::Working => Some(
                crate::named_prompt!("meeting_assist.call_working", "CALL: a working session. The reader and the others are building, testing or talking things over together; nobody is assessing the reader. Only a clear factual question earns ANSWER (and, when SUGGESTIONS ARE ON, a decision put directly to the reader).\n"),
            ),
            CallKind::Stakes => Some(
                crate::named_prompt!("meeting_assist.call_stakes", "CALL: the reader is being interviewed, selling, pitching or presenting, and they must answer well. Lean ANSWER for questions put to them that general knowledge can help with; their own facts still come only from MEMORY.\n"),
            ),
        }
    }
}

/// The call needs this many transcript lines before its kind is judged,
/// and is judged again this often.
const KIND_AFTER_LINES: usize = 12;
const KIND_EVERY: Duration = Duration::from_secs(300);
/// Transcript lines the judgement reads: the newest, up to this many.
const KIND_LINES: usize = 40;

const KIND_SYSTEM: &str = crate::named_prompt!("meeting_assist.kind_system", "You read the start of a call the reader ('You') is on, and say what kind of call it is for them. 'Them' is everyone else. The transcript is machine-made: names and words may be misheard. Answer with one word on the first line:\nWORKING: the reader and the others are working, building, testing, reviewing or chatting together as colleagues, collaborators or friends; nobody on the call is assessing the reader or deciding on them.\nSTAKES: the reader is being interviewed or assessed, or is selling, pitching, presenting to or supporting a client, customer, investor or anyone outside their team who expects good answers from them.\nUNSURE: it is not clear yet which.\nSay WORKING only when the transcript plainly shows it. Between WORKING and anything else, choose the other.");

/// The judgement's first word, or `Unsure` for anything else.
pub fn parse_call_kind(reply: &str) -> CallKind {
    let word: String = reply.trim_start().chars().take_while(|c| c.is_ascii_alphabetic()).collect::<String>().to_uppercase();
    match word.as_str() {
        "WORKING" => CallKind::Working,
        "STAKES" => CallKind::Stakes,
        _ => CallKind::Unsure,
    }
}

fn kind_prompt(participants: &[String], agenda: &str, lines: &[String]) -> String {
    let mut p = String::new();
    if !participants.is_empty() {
        p.push_str(&format!("WITH: {}\n", participants.join(", ")));
    }
    if !agenda.trim().is_empty() {
        p.push_str(&format!("ABOUT: {}\n", clip(agenda, 300)));
    }
    let from = lines.len().saturating_sub(KIND_LINES);
    p.push_str(&format!("TRANSCRIPT:\n{}\n", lines[from..].join("\n")));
    p
}

/// One judgement. A failed call is `Unsure`: the bar stays where it was.
fn judge_call(participants: &[String], agenda: &str, lines: &[String]) -> CallKind {
    match crate::openai::generate_text(KIND_SYSTEM, &kind_prompt(participants, agenda, lines), "meeting_call_kind") {
        Ok(reply) => parse_call_kind(&reply),
        Err(e) => {
            log_meeting(&format!("assist: call kind not judged: {}", e.0));
            CallKind::Unsure
        }
    }
}

struct CallState {
    kind: CallKind,
    judged_at: Option<Instant>,
    judging: bool,
}

fn call_state() -> &'static Mutex<CallState> {
    static S: OnceLock<Mutex<CallState>> = OnceLock::new();
    S.get_or_init(|| Mutex::new(CallState { kind: CallKind::Unsure, judged_at: None, judging: false }))
}

/// Judges the call's kind in the background when it is due. Never waits:
/// a turn answered while the judgement runs uses the kind already known.
fn maybe_judge_call(gen: u64, lines: &[Line]) {
    if lines.len() < KIND_AFTER_LINES {
        return;
    }
    {
        let mut st = call_state().lock().unwrap();
        if st.judging || st.judged_at.is_some_and(|t| t.elapsed() < KIND_EVERY) {
            return;
        }
        st.judging = true;
    }
    let text: Vec<String> = lines
        .iter()
        .map(|l| format!("{}: {}", if l.speaker == Speaker::Me { "You" } else { "Them" }, l.text))
        .collect();
    std::thread::spawn(move || {
        let (agenda, participants, _) = crate::meeting_helper::assist_context();
        let kind = judge_call(&participants, &agenda, &text);
        let mut st = call_state().lock().unwrap();
        st.judging = false;
        // A judgement for a call that has since ended is dropped.
        if assist().generation.load(Ordering::SeqCst) != gen {
            return;
        }
        st.judged_at = Some(Instant::now());
        if st.kind != kind {
            log_meeting(&format!("assist: this call looks like {kind:?} (from {} lines)", text.len()));
        }
        st.kind = kind;
    });
}

/// How much of the reader's profile the answer sees.
const ABOUT_CHARS: usize = 1800;

/// The reader's profile for this call, read once when the call starts:
/// it changes over days, not minutes, and every answer reads it.
fn about_you() -> &'static Mutex<String> {
    static A: OnceLock<Mutex<String>> = OnceLock::new();
    A.get_or_init(|| Mutex::new(String::new()))
}

/// What a prompt is made of, apart from where each part is looked up --
/// so the replay (`live_assist_replay`) builds a logged turn's prompt with
/// the very code the live path uses.
pub struct PromptParts<'a> {
    pub participants: &'a [String],
    pub agenda: &'a str,
    pub prep: &'a str,
    pub memory: &'a [String],
    /// "You: ..." / "Them: ..." lines, oldest first.
    pub recent: &'a [String],
    /// Headlines of the cards answered in the last few minutes.
    pub on_screen: &'a [String],
    /// What kind of call this is, once known (`CallKind`).
    pub call: CallKind,
    /// Who the reader is (`profile::about_block` + `told_block`), so a
    /// question about their work is answered from their work: on the
    /// 2026-10-03 test call a card advised calendar integrations for an
    /// app that reads the screen and needs none.
    pub about: &'a str,
    pub turn: &'a str,
}

const TYPED_QUESTION: &str = crate::named_prompt!("meeting_assist.typed_question", "\nTHEIR TURN above is not from the call: it is a question the READER typed to you. Do not answer NONE; answer it for them, using the call and MEMORY where they help.\n");

fn render_prompt(parts: &PromptParts, trigger: Trigger) -> String {
    let PromptParts { participants, agenda, prep, memory, recent, on_screen, call, about, turn } = parts;
    let mut p = format!("TODAY: {}\n", chrono::Local::now().format("%A %-d %B %Y"));
    if let Some(line) = call.prompt_line() {
        p.push_str(line);
    }
    if !participants.is_empty() {
        p.push_str(&format!("WITH: {}\n", participants.join(", ")));
    }
    if !agenda.trim().is_empty() {
        p.push_str(&format!("ABOUT: {}\n", clip(agenda, 300)));
    }
    if !prep.trim().is_empty() {
        p.push_str(&format!("PREP:\n{}\n", clip(prep, 900)));
    }
    if !about.trim().is_empty() {
        p.push_str(&clip(about.trim(), ABOUT_CHARS));
        p.push('\n');
    }
    p.push_str("MEMORY:\n");
    if memory.is_empty() {
        p.push_str("(nothing relevant)\n");
    }
    for m in memory.iter() {
        p.push_str(&format!("- {m}\n"));
    }
    if !on_screen.is_empty() {
        p.push_str("\nALREADY ANSWERED (cards from the last few minutes):\n");
        for h in on_screen.iter() {
            p.push_str(&format!("- {h}\n"));
        }
    }
    p.push_str(&format!("\nRECENT TRANSCRIPT:\n{}\n\nTHEIR TURN: {}\n", recent.join("\n"), if turn.trim().is_empty() { "(nothing new)" } else { turn }));
    match trigger {
        Trigger::HelpNow => p.push_str(&format!("\n{HELP_NOW}\n")),
        Trigger::Action(a) => p.push_str(&format!("\n{}\n", a.instruction())),
        Trigger::Typed => p.push_str(
            TYPED_QUESTION,
        ),
        Trigger::Turn => {}
    }
    p
}

/// What the first line of the reply decided.
#[derive(Debug, PartialEq)]
pub enum Verdict {
    None,
    Web(String),
    Answer,
}

/// The verdict line, once it has arrived. A reply that skips the protocol
/// and starts answering is treated as an answer, not dropped.
pub fn verdict(first_line: &str) -> Verdict {
    let t = first_line.trim();
    let upper = t.to_uppercase();
    // The label's first word, without trailing punctuation: "REMARK.",
    // "OWN -- he asks about Jelly", "Opinion".
    let word: String = upper.chars().take_while(|c| c.is_ascii_alphabetic()).collect();
    // A label stands alone, or is written in capitals, or is followed by
    // punctuation -- so an answer that skipped the protocol and opened
    // with a headline ("Check the API docs", "Own the rollout") is still
    // an answer.
    // `get`, not slicing: uppercasing can change a character's length.
    let rest = t.get(word.len()..).unwrap_or("").trim_start();
    let is_label = NO_CARD.contains(&word.as_str())
        && (rest.is_empty() || t.starts_with(&word) || !rest.starts_with(|c: char| c.is_alphanumeric()));
    // A label the model made up ("INCOMPLETE", on the 2026-10-03 replay,
    // for a turn cut off mid-sentence): a long word in capitals opening
    // the reply is a label, never the start of an answer. Short capitals
    // are acronyms that open real headlines ("AWS pricing", "NASA").
    let invented = word.len() >= 7 && t.starts_with(&word) && !word.starts_with("ANSWER");
    if is_label || invented {
        // OWN / UNKNOWN: the reader's own fact, which memory does not
        // hold -- nothing worth a card (2026-09-30 test call: "I don't
        // know, I'll confirm with the team" cards).
        Verdict::None
    } else if upper.starts_with("WEB:") {
        let q = t[4..].trim().to_string();
        if q.is_empty() { Verdict::Answer } else { Verdict::Web(q) }
    } else {
        Verdict::Answer
    }
}

/// The answer itself, without the verdict. The model often puts the first
/// headline on the verdict's own line ("ANSWER Canberra (general
/// knowledge)"); that line is the answer's start, not something to drop.
/// A reply that skipped the protocol altogether is all answer.
pub fn answer_body(text: &str) -> String {
    // Bold markers, which the prompt asks the model not to write and it
    // sometimes still does ("**कमरे की तस्वीरें अपलोड करना **", 2026-10-03
    // replay): the web path already drops them; this path did not.
    let body = answer_body_raw(text).replace("**", "");
    // A label alone on a line inside the answer ("OWN", "REPEAT.") is the
    // model labelling a part it left out -- seen on the 2026-10-03 replay
    // at the end of two cards. It is not for the reader. An answer with
    // no such line is returned exactly as it was.
    let is_label = |l: &str| NO_CARD.contains(&l.trim().trim_end_matches(['.', ':']).to_uppercase().as_str());
    if !body.lines().any(is_label) {
        return body;
    }
    body.lines().filter(|l| !is_label(l)).collect::<Vec<_>>().join("\n").trim_end().to_string()
}

fn answer_body_raw(text: &str) -> String {
    let t = text.trim_start();
    let first_end = t.find('\n').unwrap_or(t.len());
    let first = &t[..first_end];
    if first.trim().to_uppercase().starts_with("ANSWER") {
        let rest_of_first = first.trim()[6..].trim_start_matches([':', '-', ' ', '\u{2014}']).trim();
        let after = t[first_end..].trim_start_matches('\n');
        if rest_of_first.is_empty() { after.to_string() } else { format!("{rest_of_first}\n{after}") }
    } else {
        t.to_string()
    }
}

/// The card's title: the first headline, without its source mark.
pub fn headline(answer: &str) -> String {
    answer
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty() && !l.starts_with('-') && !l.to_lowercase().starts_with("say:"))
        .map(|l| l.replace("(from memory)", "").replace("(general knowledge)", "").replace("(from the web)", "").replace("(suggestion)", "").trim().to_string())
        .unwrap_or_else(|| "Answer".to_string())
}

#[allow(clippy::too_many_arguments)]
fn answer(app: &AppHandle, gen: u64, turn: &str, lines: &[Line], trigger: Trigger, id: Option<String>, cancel: Option<Arc<AtomicBool>>) {
    let a = assist();
    let storage = app.state::<Storage>();
    let vectors = app.state::<crate::vector_store::VectorStore>();
    let turn_started = Instant::now();
    let user = prompt(&storage, &vectors, turn, lines, trigger);
    let prepared_ms = turn_started.elapsed().as_millis();
    let started = Instant::now();
    let id = id.unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
    let cancelled = || cancel.as_ref().is_some_and(|c| c.load(Ordering::SeqCst));
    // The reader asked (⌥Space or a quick action): straight onto the screen.
    let forced = trigger != Trigger::Turn;
    let mut shown = false;
    let mut decided: Option<Verdict> = None;
    // The label as written, for the log: "nothing to answer" alone could
    // not say WHY, and the 2026-10-03 audit had to guess from the text.
    let mut label_line = String::new();
    let mut body = String::new();
    let mut last_emit = Instant::now() - Duration::from_secs(1);

    let system = system_prompt(suggest_enabled(&storage));
    let result = stream_chat(&system, &user, "meeting_assist", |text_so_far| {
        if a.generation.load(Ordering::SeqCst) != gen || cancelled() {
            return false;
        }
        if decided.is_none() {
            // A reply of just the label ("REMARK") has no newline: the
            // stream ends and the whole text is the line.
            let Some(nl) = text_so_far.find('\n') else { label_line = text_so_far.trim().to_string(); return true };
            label_line = text_so_far[..nl].trim().to_string();
            decided = Some(verdict(&text_so_far[..nl]));
            match decided.as_ref() {
                Some(Verdict::None) | Some(Verdict::Web(_)) => return false,
                _ => {}
            }
        }
        body = answer_body(text_so_far).trim_end().to_string();
        if body.is_empty() {
            return true;
        }
        if !shown {
            shown = true;
            log_meeting(&format!("assist: first words in {} ms (+{prepared_ms} ms preparing)", started.elapsed().as_millis()));
            present(app, assist_card(&id, &body, vec!["general knowledge".into()], true, trigger.label()), if forced { 100 } else { 80 }, forced);
        } else if last_emit.elapsed() >= Duration::from_millis(120) {
            last_emit = Instant::now();
            update(app, &id, &body, true);
        }
        true
    });

    if let Err(e) = result {
        log_meeting(&format!("assist failed: {e}"));
        return;
    }
    if cancelled() {
        return;
    }
    match decided {
        None | Some(Verdict::None) if !forced => {
            log_meeting(&format!("assist: nothing to answer ({}, {} ms)", clip(&label_line, 40), started.elapsed().as_millis()));
        }
        Some(Verdict::Web(query)) => web_answer(app, gen, &id, turn, &query, lines, forced, trigger.label()),
        _ => {
            if body.trim().is_empty() {
                return;
            }
            a.answers.fetch_add(1, Ordering::Relaxed);
            note_answered(&body);
            let sources = sources_of(&body);
            update_with_sources(app, &id, &body, &sources);
            finish(app, &assist_card(&id, &body, sources, false, trigger.label()));
            log_meeting(&format!("assist: answered in {} ms -- {}", started.elapsed().as_millis(), clip(&headline(&body), 80)));
        }
    }
}

const WEB_ANSWER_INSTRUCTIONS: &str = crate::named_prompt!("meeting_assist.web_answer_instructions", "You are Jelly, helping the reader live in a meeting. Answer every question in THEIR TURN from current web results, in order. For each: a headline of at most 6 words on its own line ending (from the web), then one or two lines starting '- ' of at most 15 words, then 'Say: ' with words the reader can use. No preamble, no markdown headers, no bold, no inline links.");

#[allow(clippy::too_many_arguments)]
fn web_answer(app: &AppHandle, gen: u64, id: &str, turn: &str, query: &str, lines: &[Line], forced: bool, label: &str) {
    let a = assist();
    let started = Instant::now();
    log_meeting(&format!("assist: searching the web for {query:?}"));
    present(app, assist_card(id, &format!("Searching the web for “{query}”…"), vec!["from the web".into()], true, label), if forced { 100 } else { 80 }, forced);
    let recent: Vec<String> = lines.iter().rev().take(8).rev().map(|l| format!("{}: {}", if l.speaker == Speaker::Me { "You" } else { "Them" }, l.text)).collect();
    let input = format!("RECENT TRANSCRIPT:\n{}\n\nTHEIR TURN: {turn}\n\nSearch: {query}", recent.join("\n"));
    let instructions = WEB_ANSWER_INSTRUCTIONS;
    match web_search(instructions, &input) {
        Ok((text, citations)) => {
            if a.generation.load(Ordering::SeqCst) != gen || text.trim().is_empty() {
                return;
            }
            a.answers.fetch_add(1, Ordering::Relaxed);
            let body = strip_inline_links(&text).replace("**", "");
            note_answered(&body);
            let mut sources = vec!["from the web".to_string()];
            sources.extend(citations.iter().map(|(title, url)| format!("{title} — {url}")));
            update_with_sources(app, id, &body, &sources);
            finish(app, &assist_card(id, &body, sources, false, label));
            log_meeting(&format!("assist: web answer in {} ms, {} source(s)", started.elapsed().as_millis(), citations.len()));
        }
        Err(e) => {
            log_meeting(&format!("assist: web search failed: {e}"));
            update(app, id, "Couldn't search the web just now.", false);
        }
    }
}

fn assist_card(id: &str, body: &str, sources: Vec<String>, streaming: bool, label: &str) -> Card {
    Card {
        kind: "assist".into(),
        title: headline(body),
        body: body.to_string(),
        say: None,
        sources,
        confidence: 1.0,
        at: crate::jobs::now_ms(),
        id: id.to_string(),
        streaming,
        label: label.to_string(),
    }
}

/// Where each part of an answer came from, read off its headlines.
pub fn sources_of(answer: &str) -> Vec<String> {
    let mut out = Vec::new();
    for mark in ["from memory", "general knowledge", "suggestion"] {
        if answer.contains(&format!("({mark})")) {
            out.push(mark.to_string());
        }
    }
    if out.is_empty() {
        out.push("general knowledge".into());
    }
    out
}

/// Kept in the call's helper history, whatever reached the screen.
fn finish(app: &AppHandle, card: &Card) {
    crate::meeting_helper::record(app, card);
}

// ---- model calls ---------------------------------------------------------

/// Streams a chat completion through the proxy's streamed route. `on_text`
/// gets the whole text so far after each piece; returning false stops
/// reading (the verdict said there is nothing to show).
/// `stream_chat_inner`, with the exchange kept for training on-device
/// models when this build keeps answers (`answers.rs`). A
/// reply cut short on purpose -- its label said no card -- is kept as far
/// as it went: the label is the answer that matters.
fn stream_chat(system: &str, user: &str, purpose: &'static str, on_text: impl FnMut(&str) -> bool) -> Result<String, String> {
    let started_ms = crate::jobs::now_ms() as i64;
    let started = Instant::now();
    let result = stream_chat_inner(system, user, purpose, on_text);
    if let (true, Ok(text)) = (crate::answers::enabled(), &result) {
        let model = crate::openai::model_for(purpose).to_string();
        crate::answers::note(crate::answers::Answer {
            purpose: purpose.to_string(),
            at_ms: started_ms,
            model_answered: model.clone(),
            model_asked: model,
            system_sha: crate::answers::sha(system),
            // The same scrubbed text the relay received.
            user_prompt: crate::scrub::for_model(user),
            ok: crate::answers::usable(text, false),
            response: text.clone(),
            prompt_tokens: 0,
            cached_tokens: 0,
            completion_tokens: 0,
            reasoning_tokens: 0,
            latency_ms: started.elapsed().as_millis() as i64,
            ..Default::default()
        });
    }
    result
}

fn stream_chat_inner(system: &str, user: &str, purpose: &'static str, mut on_text: impl FnMut(&str) -> bool) -> Result<String, String> {
    // With no account and a saved OpenAI key the card goes straight to
    // it, beside the AI app rather than in its line (`backend::live_card_key`).
    let card_key = crate::backend::live_card_key(purpose);
    // An AI app on this computer thinks (`own_engine.rs`).
    if card_key.is_none() && crate::own_engine::chosen().is_some() {
        let on_text = std::cell::RefCell::new(&mut on_text);
        return crate::own_engine::stream(system, user, purpose, &|so_far| (*on_text.borrow_mut())(so_far)).map_err(|e| e.0);
    }
    let model = crate::openai::model_for(purpose);
    let routed = crate::backend::route(
        crate::backend::Endpoint::ChatStream,
        "https://api.openai.com/v1/chat/completions",
        card_key.map(Ok).unwrap_or_else(crate::openai::api_key_for_batch),
    )
    .map_err(|e| e.0)?;
    // The last pass before anything leaves, and its line in "What left
    // your Mac" -- both missing from this path until 2026-10-05, while
    // every request through `openai.rs` had them: live call transcripts
    // went out unscrubbed and unlisted.
    let user = crate::scrub::for_model(user);
    crate::egress::note_text(purpose, routed.hosted, "openai", &crate::egress::render_simple(&crate::prompts::plain(system), &user));
    let body = serde_json::json!({
        "model": model,
        "stream": true,
        "stream_options": {"include_usage": true},
        // No thinking before the first word: measured 2026-09-30, the
        // same answers took 1.9-5.9 s to their first line with the
        // default effort and ~1.7 s with it off, at the same quality.
        "reasoning_effort": "none",
        "messages": [{"role": "system", "content": system}, {"role": "user", "content": user}],
    });
    crate::rt::block_on(async move {
        let mut r = reqwest::Client::new()
            .post(&routed.url)
            .bearer_auth(&routed.bearer)
            .header("x-jelly-purpose", purpose)
            .header("content-type", "application/json").body(crate::prompts::wire(&body, routed.hosted))
            .timeout(Duration::from_secs(60))
            .send()
            .await
            .map_err(|e| e.to_string())?;
        if !r.status().is_success() {
            return Err(format!("HTTP {}", r.status()));
        }
        let mut buf = String::new();
        let mut text = String::new();
        while let Ok(Some(chunk)) = r.chunk().await {
            buf.push_str(&String::from_utf8_lossy(&chunk));
            while let Some(i) = buf.find('\n') {
                let line = buf[..i].trim().to_string();
                buf.drain(..=i);
                let Some(data) = line.strip_prefix("data:") else { continue };
                let Ok(j) = serde_json::from_str::<serde_json::Value>(data.trim()) else { continue };
                if let Some(u) = j.get("usage").filter(|u| u.is_object()) {
                    let (input, cached, output) = (
                        u["prompt_tokens"].as_i64().unwrap_or(0),
                        u["prompt_tokens_details"]["cached_tokens"].as_i64().unwrap_or(0),
                        u["completion_tokens"].as_i64().unwrap_or(0),
                    );
                    crate::usage::record("cloud", purpose, input, cached, output);
                    // The model the provider SAYS answered, not the one
                    // asked for: a measurement is only as good as knowing
                    // what it measured.
                    crate::usage::log_cache(purpose, j["model"].as_str().unwrap_or(model), input, cached, output);
                }
                #[cfg(test)]
                if let Some(m) = j["model"].as_str() {
                    *served_model().lock().unwrap() = Some(m.to_string());
                }
                if let Some(d) = j["choices"][0]["delta"]["content"].as_str() {
                    text.push_str(d);
                    if !on_text(&text) {
                        return Ok(text);
                    }
                }
            }
        }
        Ok(text)
    })
}

/// The model named in the last streamed reply. The relay swallows the
/// usage chunk on this route (Deepgram's agent cannot take it), so the
/// model in each content chunk is the only record of what answered.
#[cfg(test)]
fn served_model() -> &'static Mutex<Option<String>> {
    static M: OnceLock<Mutex<Option<String>>> = OnceLock::new();
    M.get_or_init(|| Mutex::new(None))
}

/// One answer from the web: the text, and the pages it cites as
/// (title, url) with tracking parameters removed.
fn web_search(instructions: &str, input: &str) -> Result<(String, Vec<(String, String)>), String> {
    web_search_for("meeting_assist_web", "low", instructions, input)
}

/// The same search for another purpose (its own model routing, ledger
/// line and depth): `context` is OpenAI's search_context_size, "low" for a
/// card mid-call, "medium" for finding out who someone is (meeting_brief.rs).
pub(crate) fn web_search_for(purpose: &'static str, context: &str, instructions: &str, input: &str) -> Result<(String, Vec<(String, String)>), String> {
    web_search_with_query(purpose, context, instructions, input, search_query_of(input).as_deref())
}

/// What to type into a search engine for this request: the "Search:" line
/// a caller wrote, or the whole input when it is already a short query.
/// `None` for a long brief (only OpenAI's searching model can work from it).
pub(crate) fn search_query_of(input: &str) -> Option<String> {
    if let Some(line) = input.lines().rev().find_map(|l| l.trim().strip_prefix("Search:")) {
        let q = line.trim();
        return (!q.is_empty()).then(|| q.chars().take(300).collect());
    }
    let one_line = input.trim();
    (one_line.len() <= 300 && !one_line.contains('\n') && !one_line.is_empty()).then(|| one_line.to_string())
}

/// Context.dev's results for `query` through the relay (measured
/// 2026-10-26: about 3 s against 18-39 s). `Err` with the reason whenever the relay
/// says to use OpenAI instead: switched off, out of credits, the day's cap,
/// down or slow. Never on the reader's own keys.
fn context_results(purpose: &str, query: &str) -> Result<Vec<(String, String, String)>, String> {
    if crate::backend::using_own_keys() || crate::backend::own_ai_only() {
        return Err("own keys".into());
    }
    let token = crate::backend::session_token().ok_or("not signed in")?;
    let url = format!("{}/v1/web/search", crate::backend::proxy_base_public());
    let body = serde_json::json!({ "query": crate::scrub::for_model(query), "purpose": purpose });
    crate::rt::block_on(async move {
        let r = reqwest::Client::new()
            .post(url)
            .bearer_auth(token)
            .json(&body)
            .timeout(Duration::from_secs(8))
            .send()
            .await
            .map_err(|e| format!("relay: {e}"))?;
        let status = r.status();
        let v: serde_json::Value = r.json().await.map_err(|e| e.to_string())?;
        if !status.is_success() || v["fallback"].as_bool() == Some(true) {
            return Err(v["why"].as_str().or(v["error"].as_str()).unwrap_or("refused").to_string());
        }
        let out: Vec<(String, String, String)> = v["results"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|x| Some((x["title"].as_str()?.to_string(), clean_url(x["url"].as_str()?), x["text"].as_str()?.to_string())))
            .collect();
        if out.is_empty() { Err("no results".into()) } else { Ok(out) }
    })
}

/// Context.dev's pages for `query`, as a block an answer can be written
/// from directly: for Ask Jelly, whose own answer reads them, a second
/// model pass only to summarise them cost 7.2 s of a 14 s answer
/// (2026-10-27). `Err` (with why) means use `web_search_for` instead.
pub(crate) fn web_pages(purpose: &str, query: &str, fresh_minutes: u32) -> Result<String, String> {
    let key = query.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase();
    let now = crate::jobs::now_ms() as i64;
    if let Some((at, pages)) = WEB_KEPT.lock().unwrap().get(&key).cloned() {
        if now - at <= fresh_minutes as i64 * 60_000 {
            crate::db_lock::note_timing(&format!("[web] reused a search from {} min ago ({purpose})", (now - at) / 60_000));
            return Ok(pages);
        }
    }
    let started = std::time::Instant::now();
    let results = context_results(purpose, query)?;
    crate::db_lock::note_timing(&format!("[web] context.dev {} ms, {} page(s), read directly ({purpose})", started.elapsed().as_millis(), results.len()));
    let pages = results
        .iter()
        .enumerate()
        .map(|(i, (title, url, text))| format!("{}. {title}\n{url}\n{}", i + 1, text.chars().take(1_800).collect::<String>()))
        .collect::<Vec<_>>()
        .join("\n\n");
    let mut kept = WEB_KEPT.lock().unwrap();
    // Kept for this run of the app only; a day is the longest anything is reused.
    kept.retain(|_, (at, _)| now - *at < 86_400_000);
    kept.insert(key, (now, pages.clone()));
    Ok(pages)
}

/// Recent searches by their words, for `web_pages` to reuse while fresh.
static WEB_KEPT: std::sync::LazyLock<std::sync::Mutex<std::collections::HashMap<String, (i64, String)>>> =
    std::sync::LazyLock::new(|| std::sync::Mutex::new(std::collections::HashMap::new()));

const WEB_RESULTS_RULE: &str = crate::named_prompt!("meeting_assist.web_results_rule", "The web was searched for you: WEB RESULTS below are what the pages say. Use only them for facts from the web, and say plainly when they do not answer.");

/// The search, Context.dev first when there is a query to type, then
/// OpenAI's web search tool: the switch in the admin panel, an empty
/// account or any failure leaves the answer to OpenAI, never to nobody.
pub(crate) fn web_search_with_query(purpose: &'static str, context: &str, instructions: &str, input: &str, query: Option<&str>) -> Result<(String, Vec<(String, String)>), String> {
    if let Some(q) = query.map(str::trim).filter(|q| !q.is_empty()) {
        let started = std::time::Instant::now();
        match context_results(purpose, q) {
            Ok(results) => {
                let searched = started.elapsed().as_millis();
                let pages = results
                    .iter()
                    .enumerate()
                    .map(|(i, (title, url, text))| format!("{}. {title} ({url})\n{}", i + 1, text.chars().take(1_800).collect::<String>()))
                    .collect::<Vec<_>>()
                    .join("\n\n");
                let system = format!("{instructions}\n\n{WEB_RESULTS_RULE}");
                let prompt = crate::scrub::for_model(&format!("{input}\n\nWEB RESULTS for \"{q}\":\n{pages}"));
                match crate::openai::generate_text(&system, &prompt, purpose) {
                    Ok(text) => {
                        crate::db_lock::note_timing(&format!("[web] context.dev {searched} ms, answer {} ms, {} page(s) ({purpose})", started.elapsed().as_millis() - searched, results.len()));
                        return Ok((text, results.into_iter().map(|(t, u, _)| (t, u)).take(5).collect()));
                    }
                    Err(e) => crate::db_lock::note_timing(&format!("[web] context.dev answer failed ({}); OpenAI search instead", e.0.chars().take(80).collect::<String>())),
                }
            }
            Err(why) => crate::db_lock::note_timing(&format!("[web] OpenAI search ({why}) ({purpose})")),
        }
    }
    // Their own AI app thinks: its own web search, never our server's or
    // a key they do not have (owner, 2026-12-10).
    // A live card's search with a saved OpenAI key goes straight to it.
    let card_key = crate::backend::live_card_key(purpose);
    if card_key.is_none() && crate::own_ai::server_off() && crate::own_engine::chosen().is_some() {
        return crate::own_engine::web_answer(purpose, instructions, input);
    }
    let model = crate::openai::model_for(purpose);
    let routed = crate::backend::route(crate::backend::Endpoint::Responses, "https://api.openai.com/v1/responses", card_key.map(Ok).unwrap_or_else(crate::openai::api_key_for_batch))
        .map_err(|e| e.0)?;
    // Scrubbed and listed, as every other request is (see `stream_chat_inner`).
    let input = crate::scrub::for_model(input);
    crate::egress::note_text(purpose, routed.hosted, "openai", &crate::egress::render_simple(&crate::prompts::plain(instructions), &input));
    let body = serde_json::json!({
        "model": model,
        "instructions": instructions,
        "input": input,
        // Low context: the card needs a fact and a source, not a report.
        // The test call's web answers took 18-22 s at the default.
        "tools": [{"type": "web_search", "search_context_size": context}],
        "reasoning": {"effort": "low"},
    });
    crate::rt::block_on(async move {
        let r = reqwest::Client::new()
            .post(&routed.url)
            .bearer_auth(&routed.bearer)
            .header("x-jelly-purpose", purpose)
            .header("content-type", "application/json").body(crate::prompts::wire(&body, routed.hosted))
            .timeout(Duration::from_secs(45))
            .send()
            .await
            .map_err(|e| e.to_string())?;
        let status = r.status();
        let v: serde_json::Value = r.json().await.map_err(|e| e.to_string())?;
        if !status.is_success() {
            return Err(format!("HTTP {status}: {}", v["error"]["message"].as_str().unwrap_or("")));
        }
        crate::usage::record(
            "cloud",
            purpose,
            v["usage"]["input_tokens"].as_i64().unwrap_or(0),
            v["usage"]["input_tokens_details"]["cached_tokens"].as_i64().unwrap_or(0),
            v["usage"]["output_tokens"].as_i64().unwrap_or(0),
        );
        Ok(parse_web_response(&v))
    })
}

pub fn parse_web_response(v: &serde_json::Value) -> (String, Vec<(String, String)>) {
    let mut text = String::new();
    let mut cites: Vec<(String, String)> = Vec::new();
    for item in v["output"].as_array().cloned().unwrap_or_default() {
        for c in item["content"].as_array().cloned().unwrap_or_default() {
            if let Some(s) = c["text"].as_str() {
                text.push_str(s);
            }
            for a in c["annotations"].as_array().cloned().unwrap_or_default() {
                if a["type"] != "url_citation" {
                    continue;
                }
                let url = clean_url(a["url"].as_str().unwrap_or(""));
                if url.is_empty() || cites.iter().any(|(_, u)| *u == url) {
                    continue;
                }
                let title = a["title"].as_str().unwrap_or(&url).to_string();
                cites.push((title, url));
            }
        }
    }
    (text, cites)
}

/// A cited address without its tracking parameters.
pub fn clean_url(url: &str) -> String {
    let Some((base, query)) = url.split_once('?') else { return url.to_string() };
    let kept: Vec<&str> = query
        .split('&')
        .filter(|kv| {
            let k = kv.split('=').next().unwrap_or("");
            !(k.starts_with("utm_") || matches!(k, "gspk" | "gsxid" | "ps_partner_key" | "ps_xid" | "fbclid" | "gclid"))
        })
        .collect();
    if kept.is_empty() { base.to_string() } else { format!("{base}?{}", kept.join("&")) }
}

/// "([deepgram.com](https://…))" inline citations, which the card shows as
/// sources instead.
pub fn strip_inline_links(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find("([") {
        let Some(end) = rest[start..].find("))") else { break };
        out.push_str(rest[..start].trim_end());
        rest = &rest[start + end + 2..];
    }
    out.push_str(rest);
    out.lines().map(str::trim_end).collect::<Vec<_>>().join("\n")
}

// ---- the card queue ------------------------------------------------------

/// What is on screen and what waits.
struct Screen {
    current: Option<OnScreen>,
    waiting: Vec<Waiting>,
}

struct OnScreen {
    id: String,
    since: Instant,
    min_read: Duration,
    streaming: bool,
}

struct Waiting {
    card: Card,
    priority: u8,
    since: Instant,
}

impl Screen {
    fn reset(&mut self) {
        self.current = None;
        self.waiting.clear();
    }
    /// Whether the card on screen may be replaced now.
    fn free(&self) -> bool {
        match &self.current {
            None => true,
            Some(c) => !c.streaming && c.since.elapsed() >= c.min_read,
        }
    }
}

fn screen() -> &'static Mutex<Screen> {
    static S: OnceLock<Mutex<Screen>> = OnceLock::new();
    S.get_or_init(|| Mutex::new(Screen { current: None, waiting: Vec::new() }))
}

/// How long a card must stay before another may take its place: long
/// enough to be read mid-call, by what it says.
pub fn min_read(card: &Card) -> Duration {
    let words = [card.title.as_str(), card.body.as_str(), card.say.as_deref().unwrap_or("")].join(" ").split_whitespace().count() as u64;
    Duration::from_millis((6_000 + words * 350).clamp(8_000, 25_000))
}

/// Puts a card on screen, or in line for it. `forced` (⌥Space) takes the
/// screen at once. Priority decides the order of waiting cards.
pub fn present(app: &AppHandle, card: Card, priority: u8, forced: bool) {
    let mut s = screen().lock().unwrap();
    // The same card again (an answer restarted with the rest of its
    // question): replace it where it is.
    if let Some(c) = s.current.as_mut().filter(|c| c.id == card.id) {
        c.streaming = card.streaming;
        drop(s);
        crate::meeting_helper::display(app, &card);
        return;
    }
    if let Some(w) = s.waiting.iter_mut().find(|w| w.card.id == card.id) {
        w.card = card;
        return;
    }
    if forced || s.free() {
        s.current = Some(OnScreen { id: card.id.clone(), since: Instant::now(), min_read: min_read(&card), streaming: card.streaming });
        drop(s);
        // Asked for on purpose: shown even with cards stopped for this call.
        if forced {
            crate::show_card(app, &card);
        } else {
            crate::meeting_helper::display(app, &card);
        }
        return;
    }
    s.waiting.push(Waiting { card, priority, since: Instant::now() });
    s.waiting.sort_by(|a, b| b.priority.cmp(&a.priority).then(a.since.cmp(&b.since)));
    if s.waiting.len() > QUEUE_MAX {
        let dropped = s.waiting.pop();
        if let Some(d) = dropped {
            log_meeting(&format!("card queue full -- dropped {} card \"{}\" (kept in history)", d.card.kind, d.card.title));
        }
    }
    let n = s.waiting.len();
    drop(s);
    emit_waiting(app, n);
}

/// The finished answer, with where it came from.
fn update_with_sources(app: &AppHandle, id: &str, body: &str, sources: &[String]) {
    update_inner(app, id, body, false, Some(sources));
}

/// A streamed card grew, or finished. Updates it where it is: on screen,
/// or waiting in line.
fn update(app: &AppHandle, id: &str, body: &str, streaming: bool) {
    update_inner(app, id, body, streaming, None);
}

fn update_inner(app: &AppHandle, id: &str, body: &str, streaming: bool, sources: Option<&[String]>) {
    let mut s = screen().lock().unwrap();
    if let Some(c) = s.current.as_mut().filter(|c| c.id == id) {
        if !streaming && c.streaming {
            c.streaming = false;
            // Reading time counts from when the whole answer is there.
            c.since = Instant::now();
            c.min_read = min_read(&assist_card(id, body, vec![], false, ""));
        }
        drop(s);
        let _ = app.emit(
            "helper-card-update",
            serde_json::json!({ "id": id, "title": headline(body), "body": body, "streaming": streaming, "sources": sources }),
        );
        return;
    }
    if let Some(w) = s.waiting.iter_mut().find(|w| w.card.id == id) {
        w.card.body = body.to_string();
        w.card.title = headline(body);
        w.card.streaming = streaming;
        if let Some(src) = sources {
            w.card.sources = src.to_vec();
        }
    }
}

/// Tells the card how many are waiting behind it (its "1 more").
fn emit_waiting(app: &AppHandle, waiting: usize) {
    let _ = app.emit("helper-queue", serde_json::json!({ "waiting": waiting }));
}

/// The reader clicked "1 more": the next waiting card, now.
pub fn show_next(app: &AppHandle) {
    let mut s = screen().lock().unwrap();
    if s.waiting.is_empty() {
        return;
    }
    let next = s.waiting.remove(0);
    let left = s.waiting.len();
    s.current = Some(OnScreen { id: next.card.id.clone(), since: Instant::now(), min_read: min_read(&next.card), streaming: next.card.streaming });
    drop(s);
    crate::meeting_helper::display(app, &next.card);
    emit_waiting(app, left);
}

/// The reader closed the card, or it faded.
pub fn card_closed() {
    screen().lock().unwrap().current = None;
}

/// Nothing on screen and nothing waiting: cards were stopped for this call.
pub fn clear_screen() {
    let mut s = screen().lock().unwrap();
    s.current = None;
    s.waiting.clear();
}

/// How see-through the helper cards are, as the percent of their background
/// kept. The floor keeps the words readable.
pub fn card_opacity(storage: &Storage) -> i64 {
    storage
        .get_string_setting(CARD_OPACITY_SETTING, "")
        .trim()
        .parse::<i64>()
        .unwrap_or(CARD_OPACITY_DEFAULT)
        .clamp(40, 100)
}

/// Shows the next waiting card when the screen is free, dropping ones the
/// conversation has moved past.
pub fn pump(app: &AppHandle) {
    let mut s = screen().lock().unwrap();
    let before = s.waiting.len();
    s.waiting.retain(|w| w.since.elapsed() < QUEUE_STALE);
    if s.waiting.len() < before {
        log_meeting(&format!("card queue: {} stale card(s) dropped (kept in history)", before - s.waiting.len()));
        let n = s.waiting.len();
        let _ = app.emit("helper-queue", serde_json::json!({ "waiting": n }));
    }
    if s.waiting.is_empty() || !s.free() {
        return;
    }
    let next = s.waiting.remove(0);
    let left = s.waiting.len();
    s.current = Some(OnScreen { id: next.card.id.clone(), since: Instant::now(), min_read: min_read(&next.card), streaming: next.card.streaming });
    drop(s);
    crate::meeting_helper::display(app, &next.card);
    emit_waiting(app, left);
}

/// Keeps the helper's windows out of screen shares and recordings, or
/// lets them show, per the reader's setting.
pub fn apply_privacy(app: &AppHandle) {
    let private = private_enabled(&app.state::<Storage>());
    for label in ["card", "notch"] {
        if let Some(w) = app.get_webview_window(label) {
            if let Err(e) = w.set_content_protected(private) {
                println!("[assist] could not set share protection on {label}: {e}");
            }
        }
    }
}

fn clip(s: &str, max: usize) -> String {
    let t: String = s.chars().take(max).collect();
    if s.chars().count() > max { format!("{t}…") } else { t }
}

/// Every named prompt in this file, for the registry test.
#[cfg(test)]
pub(crate) fn named_prompts() -> Vec<String> {
    vec![SYSTEM.to_string(), SUGGEST_RULES.to_string(), HELP_NOW.to_string(), KIND_SYSTEM.to_string(), TYPED_QUESTION.to_string(), WEB_ANSWER_INSTRUCTIONS.to_string(), WEB_RESULTS_RULE.to_string(), QuickAction::FollowUps.instruction().to_string(), QuickAction::FactCheck.instruction().to_string(), QuickAction::Explain.instruction().to_string(), QuickAction::Recap.instruction().to_string(), CallKind::Working.prompt_line().unwrap_or("").to_string(), CallKind::Stakes.prompt_line().unwrap_or("").to_string()]
}

#[cfg(test)]
mod tests {
    /// A new person gets the default helper setup: assistance
    /// on in Subtle, no suggestions about them, Light cards, hidden from
    /// others, ⌥Space for Help me now. A stored choice is kept.
    #[test]
    fn the_live_helpers_defaults_are_the_owners_setup() {
        let storage = Storage::in_memory_for_tests();
        crate::meeting_helper::new_user_set_up(&storage);
        assert_eq!(crate::meeting_helper::mode(&storage), crate::meeting_helper::Mode::Subtle);
        assert!(!suggest_enabled(&storage), "suggest answers about me: off");
        assert_eq!(card_opacity(&storage), 85, "card transparency: Light");
        assert!(private_enabled(&storage), "hidden from others: on");
        assert!(auto_enabled(&storage));
        assert_eq!(HELP_NOW_HOTKEY, "alt+space");

        storage.set_bool_setting(SUGGEST_SETTING, true);
        storage.set_string_setting(CARD_OPACITY_SETTING, "100");
        storage.set_bool_setting(PRIVATE_SETTING, false);
        assert!(suggest_enabled(&storage));
        assert_eq!(card_opacity(&storage), 100);
        assert!(!private_enabled(&storage));
    }

    #[test]
    fn a_search_query_is_the_search_line_or_a_short_request() {
        assert_eq!(search_query_of("RECENT TRANSCRIPT:\nThem: what's their price?\n\nTHEIR TURN: price?\n\nSearch: Acme pricing").as_deref(), Some("Acme pricing"));
        assert_eq!(search_query_of("Deepgram Nova-3 price per minute").as_deref(), Some("Deepgram Nova-3 price per minute"));
        assert_eq!(search_query_of("Meeting: Call with Sinead\nWhat the memory says: a lot\n\nHOW THE USER'S MEMORY KNOWS THEM:\n..."), None, "a long brief stays with OpenAI");
        assert_eq!(search_query_of("   "), None);
    }

    use super::*;

    fn line(who: Speaker, text: &str) -> Line {
        Line { speaker: who, speaker_index: None, text: text.into(), lang: None }
    }

    #[test]
    fn a_question_split_by_a_pause_is_one_turn() {
        // Live 2026-09-30: one question, two pieces, 3.5 s apart.
        let lines = vec![
            line(Speaker::Me, "Yes. I can hear you."),
            line(Speaker::Others, "Would like to ask what database would you"),
            line(Speaker::Others, "up for an event log, and when is the checklist ready?"),
        ];
        let turn = others_since(&lines, 1);
        assert_eq!(turn, "Would like to ask what database would you up for an event log, and when is the checklist ready?");
        // Overlap: the reader talking in between stays out of the turn.
        let lines = vec![line(Speaker::Others, "Wait. What's the"), line(Speaker::Me, "I think so, we'll move it"), line(Speaker::Others, "price per seat?")];
        assert_eq!(others_since(&lines, 0), "Wait. What's the price per seat?");
    }

    #[test]
    fn a_turn_is_over_only_when_they_have_stopped() {
        assert!(!turn_is_over("what database", "would you", Duration::from_secs(3)), "still mid-word");
        // A question is answered at once.
        assert!(turn_is_over("Which region should we use?", "", Duration::from_millis(200)));
        // A finished statement after a beat.
        assert!(!turn_is_over("The Eiffel Tower is in Rome.", "", Duration::from_millis(600)));
        assert!(turn_is_over("The Eiffel Tower is in Rome.", "", Duration::from_millis(1300)));
        // An unfinished one waits longest: more is coming.
        assert!(!turn_is_over("What did the addit...", "", Duration::from_millis(2000)));
        assert!(!turn_is_over("what database would you", "", Duration::from_millis(1300)));
        assert!(turn_is_over("what database would you", "", Duration::from_millis(3100)));
        assert!(!turn_is_over("Ok.", "", Duration::from_secs(5)), "a single word is not a turn");
    }

    #[test]
    fn a_repeated_question_is_the_same_question() {
        let a = turn_words("What's the time difference between Pune and San Francisco?");
        let b = turn_words("what's the time difference between Pune and San Francisco");
        assert!(same_question(&a, &b));
        let c = turn_words("How many people live in Tokyo? And what's the capital of Canada?");
        let d = turn_words("How many people live in Tokyo?");
        assert!(same_question(&c, &d), "asking half of it again is a repeat too");
        assert!(!same_question(&d, &turn_words("What's the capital of Australia?")));
    }

    #[test]
    fn on_demand_looks_at_the_latest_turn() {
        let lines = vec![
            line(Speaker::Others, "What's the latest iPhone Apple announced?"),
            line(Speaker::Me, "Not sure."),
            line(Speaker::Others, "The Eiffel Tower is in Rome."),
            line(Speaker::Others, "Right?"),
            line(Speaker::Me, "Hmm"),
        ];
        assert_eq!(latest_turn(&lines), "The Eiffel Tower is in Rome. Right?");
    }

    #[test]
    fn a_label_inside_an_answer_never_reaches_the_card() {
        let text = "ANSWER\nTime difference (general knowledge)\n- Pune is 12h30 ahead.\nSay: 12 and a half hours.\nOWN\n\nREPEAT.";
        let body = answer_body(text);
        assert!(body.ends_with("Say: 12 and a half hours."), "{body}");
        assert_eq!(answer_body("ANSWER\n**Room photos** (general knowledge)\n- Upload three."), "Room photos (general knowledge)\n- Upload three.");
        // A headline that merely starts with a label's word stays.
        assert!(answer_body("ANSWER\nOwn the rollout (general knowledge)\n- Plan it.").contains("Own the rollout"));
    }

    #[test]
    fn a_line_in_a_language_the_call_is_not_speaking_is_not_answered() {
        let tagged = |who: Speaker, text: &str, lang: &str| Line { speaker: who, speaker_index: None, text: text.into(), lang: Some(lang.into()) };
        // 2 Oct, shape of: a Hindi and English call, then Hindi misheard as Spanish.
        let mut lines: Vec<Line> = Vec::new();
        for _ in 0..8 {
            lines.push(tagged(Speaker::Others, "यह redo करो ना redo with pico करो अभी", "hi"));
            lines.push(tagged(Speaker::Me, "हां ठीक है देखता हूं ok let me check", "en"));
        }
        let from = lines.len();
        lines.push(tagged(Speaker::Others, "¿Viste a buscar una pareja?", "es"));
        assert!(off_language(&lines, from).is_some_and(|w| w.contains("heard as es")), "{:?}", off_language(&lines, from));
        // The same line early in a call, before its languages are known: answered as usual.
        let early = vec![tagged(Speaker::Others, "hola", "es"), tagged(Speaker::Others, "¿Viste a buscar una pareja?", "es")];
        assert_eq!(off_language(&early, 1), None);
        // A turn mostly in the call's languages, with a stray word or two: answered.
        lines.truncate(from);
        lines.push(tagged(Speaker::Others, "Claro", "es"));
        lines.push(tagged(Speaker::Others, "language में तो क्या पकड़ रहा है यह बताओ", "hi"));
        assert_eq!(off_language(&lines, from), None);
        // Lines with no language at all (any source but the stream): never held back.
        let plain: Vec<Line> = (0..40).map(|_| line(Speaker::Others, "what is the capital of Australia")).collect();
        assert_eq!(off_language(&plain, 39), None);
        // A call that really switches to Spanish is followed after a few lines.
        let mut switching = lines[..from].to_vec();
        for _ in 0..6 {
            switching.push(tagged(Speaker::Others, "¿Cuál es la capital de Australia, por favor?", "es"));
        }
        let at = switching.len() - 1;
        assert_eq!(off_language(&switching, at), None, "Spanish is now 5%+ of the call");
    }

    #[test]
    fn suggestions_are_the_readers_choice() {
        assert!(system_prompt(true).contains("SUGGESTIONS ARE ON"));
        assert!(!system_prompt(false).contains("SUGGESTIONS ARE ON"));
        assert!(system_prompt(true).starts_with(SYSTEM));
        let body = "ANSWER\nGuardrails approach (suggestion)\n- Let users pick.\nSay: I'd let users choose.";
        assert_eq!(headline(&answer_body(body)), "Guardrails approach");
        assert_eq!(sources_of(&answer_body(body)), vec!["suggestion".to_string()]);
        // The profile reaches the prompt, clipped.
        let about = format!("ABOUT THE USER:\n{}", "Builds Smart Jelly, a Mac memory app that reads the screen. ".repeat(60));
        let p = render_prompt(
            &PromptParts { participants: &[], agenda: "", prep: "", memory: &[], recent: &[], on_screen: &[], call: CallKind::Unsure, about: &about, turn: "Does it need a calendar?" },
            Trigger::Turn,
        );
        assert!(p.contains("ABOUT THE USER:") && p.len() < about.len() + 400, "{}", p.len());
    }

    #[test]
    fn an_unclear_call_changes_nothing() {
        // Only a plain WORKING raises the bar; anything else the judgement
        // says -- unsure, a sentence, an error -- leaves the prompt as it
        // was before call kinds existed.
        assert_eq!(parse_call_kind("WORKING"), CallKind::Working);
        assert_eq!(parse_call_kind("working -- two colleagues testing an app"), CallKind::Working);
        assert_eq!(parse_call_kind("STAKES"), CallKind::Stakes);
        for reply in ["UNSURE", "", "I think it is a working session", "WORK", "Workingish"] {
            assert_eq!(parse_call_kind(reply), CallKind::Unsure, "{reply:?}");
        }
        assert_eq!(CallKind::Unsure.prompt_line(), None);
        let parts = |call| PromptParts { participants: &[], agenda: "", prep: "", memory: &[], recent: &[], on_screen: &[], call, about: "", turn: "What is RAG?" };
        let without = render_prompt(&parts(CallKind::Unsure), Trigger::Turn);
        assert!(!without.contains("CALL:"));
        assert!(render_prompt(&parts(CallKind::Working), Trigger::Turn).contains("CALL: a working session"));
    }

    #[test]
    fn the_first_line_decides() {
        assert_eq!(verdict("NONE"), Verdict::None);
        assert_eq!(verdict("none."), Verdict::None);
        assert_eq!(verdict("UNKNOWN"), Verdict::None);
        assert_eq!(verdict("WEB: deepgram nova-3 streaming price"), Verdict::Web("deepgram nova-3 streaming price".into()));
        assert_eq!(verdict("ANSWER"), Verdict::Answer);
        // A reply that skipped the protocol still answers.
        assert_eq!(verdict("Canberra (general knowledge)"), Verdict::Answer);
        assert_eq!(verdict("WEB:"), Verdict::Answer);
        // The labels since 2026-10-03, however the model punctuates them.
        for l in ["INSTRUCTION", "OPINION", "OWN", "REMARK", "CHECK", "GARBLED", "REPEAT", "Remark", "REMARK.", "OWN -- asks about Jelly", "GARBLED: Spanish in a Hindi call"] {
            assert_eq!(verdict(l), Verdict::None, "{l}");
        }
        // A headline that happens to open with a label's word is an answer.
        for l in ["Check the API docs (general knowledge)", "Own the rollout plan", "Remarkable growth (general knowledge)", "Opinions differ: Flutter vs RN"] {
            assert_eq!(verdict(l), Verdict::Answer, "{l}");
        }
        assert_eq!(verdict("ſtrange"), Verdict::Answer);
        // A label the model invents is still no card; an acronym is not a label.
        assert_eq!(verdict("INCOMPLETE Could you tell me about…"), Verdict::None);
        assert_eq!(verdict("IRRELEVANT"), Verdict::None);
        assert_eq!(verdict("ANSWERS"), Verdict::Answer);
        assert_eq!(verdict("AWS pricing (general knowledge)"), Verdict::Answer);
        assert_eq!(verdict("NASA's Artemis budget (general knowledge)"), Verdict::Answer);
        assert_eq!(verdict("Incomplete data is common (general knowledge)"), Verdict::Answer);
    }

    #[test]
    fn a_headline_on_the_verdict_line_is_kept() {
        assert_eq!(answer_body("ANSWER Canberra (general knowledge)\n- The capital.\nSay: Canberra."), "Canberra (general knowledge)\n- The capital.\nSay: Canberra.");
        assert_eq!(answer_body("ANSWER\nCanberra (general knowledge)\n- The capital."), "Canberra (general knowledge)\n- The capital.");
        assert_eq!(answer_body("ANSWER: Canberra"), "Canberra\n");
        assert_eq!(answer_body("Canberra (general knowledge)\n- The capital."), "Canberra (general knowledge)\n- The capital.");
    }

    #[test]
    fn the_card_names_its_first_headline_and_its_sources() {
        let a = "Postgres for the event log (general knowledge)\n- Strong transactions.\nSay: I'd use Postgres.\n\nChecklist: Friday 3 Oct (from memory)\n- You said Friday.\nSay: Friday.";
        assert_eq!(headline(a), "Postgres for the event log");
        assert_eq!(headline("Latest iPhone (from the web)\n- iPhone 18."), "Latest iPhone");
        assert_eq!(sources_of(a), vec!["from memory".to_string(), "general knowledge".to_string()]);
        assert_eq!(sources_of("Canberra\n- The capital."), vec!["general knowledge".to_string()]);
    }

    #[test]
    fn web_sources_come_back_clean() {
        assert_eq!(
            clean_url("https://deepgram.com/pricing?gspk=x&gsxid=y&utm_source=openai"),
            "https://deepgram.com/pricing"
        );
        assert_eq!(clean_url("https://a.com/p?id=4&utm_medium=x"), "https://a.com/p?id=4");
        assert_eq!(
            strip_inline_links("- $0.0048/min ([deepgram.com](https://deepgram.com/pricing?utm_source=openai))\nSay: about half a cent."),
            "- $0.0048/min\nSay: about half a cent."
        );
        let v = serde_json::json!({"output": [
            {"type": "web_search_call"},
            {"type": "message", "content": [{"type": "output_text", "text": "Nova-3: $0.0048/min", "annotations": [
                {"type": "url_citation", "url": "https://deepgram.com/pricing?utm_source=openai", "title": "Pricing | Deepgram"},
                {"type": "url_citation", "url": "https://deepgram.com/pricing", "title": "dup"}
            ]}]}
        ]});
        let (text, cites) = parse_web_response(&v);
        assert_eq!(text, "Nova-3: $0.0048/min");
        assert_eq!(cites, vec![("Pricing | Deepgram".to_string(), "https://deepgram.com/pricing".to_string())]);
    }

    /// Live, billed: replays every turn the assist judged on recorded
    /// calls, rebuilt from `meetings.log` and hand labelled, through
    /// `render_prompt` and `verdict` exactly as the live path builds and
    /// reads them. Memory is empty, so the reader's own facts score as "no
    /// card". Calls run side by side; turns within a call run in order, so
    /// ALREADY ANSWERED holds the run's own cards, and the call kind is
    /// judged at the moments the live loop would have judged it (12 lines
    /// in, then every 5 minutes of the call's own clock).
    ///
    /// Variants run in ONE process -- each test binary is a new code
    /// signature, and macOS asks again for the Keychain to open the
    /// database copy:
    ///   current  -- this file's prompt with suggestions on, the call kind
    ///               and the reader's profile
    ///   strict   -- the same with suggestions off
    ///   nokind   -- this file's SYSTEM, call kind always Unsure
    ///   baseline -- JELLY_ASSIST_BASELINE's prompt text, as it shipped:
    ///               no ALREADY ANSWERED list, no call kind
    ///
    /// `JELLYSYNC_LIVE_TESTS=1 JELLY_ENV=staging JELLY_ASSIST_CASES=cases.json JELLY_ASSIST_LINES=lines.json \
    ///  JELLY_ASSIST_OUT=dir [JELLY_ASSIST_BASELINE=old_prompt.txt] [JELLY_ASSIST_VARIANTS=current,nokind] \
    ///  cargo test --lib live_assist_replay -- --ignored --nocapture`
    ///
    /// The cases hold real call transcripts: they live outside the repo.
    #[test]
    #[ignore]
    fn live_assist_replay() {
        let Ok(path) = std::env::var("JELLY_ASSIST_CASES") else {
            eprintln!("JELLY_ASSIST_CASES not set -- nothing to replay");
            return;
        };
        if !crate::openai::prime_key_from_settings_for_tests() {
            return;
        }
        let cases: Vec<serde_json::Value> = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        let lines: std::collections::HashMap<String, Vec<String>> = std::env::var("JELLY_ASSIST_LINES")
            .ok()
            .map(|p| serde_json::from_str(&std::fs::read_to_string(p).unwrap()).unwrap())
            .unwrap_or_default();
        let out_dir = std::env::var("JELLY_ASSIST_OUT").unwrap_or_else(|_| ".".into());
        let baseline = std::env::var("JELLY_ASSIST_BASELINE").ok().map(|p| std::fs::read_to_string(p).unwrap());
        let wanted: Vec<String> = std::env::var("JELLY_ASSIST_VARIANTS")
            .unwrap_or_else(|_| "current,nokind,baseline".into())
            .split(',')
            .map(|v| v.trim().to_string())
            .collect();
        // The reader's profile, as the live call reads it at its start
        // (the told-Jelly list lives in another table; the profile text is
        // what carries their work).
        let about = crate::storage::read_setting_from_db_copy("profile_text")
            .filter(|t| !t.trim().is_empty())
            .map(|t| format!("ABOUT THE USER:\n{t}\n\n"))
            .unwrap_or_default();
        eprintln!("[replay] profile: {} chars", about.len());
        // (name, system prompt, ALREADY ANSWERED on, call kind judged, profile)
        let mut variants: Vec<(String, String, bool, bool, String)> = Vec::new();
        if wanted.iter().any(|w| w == "current") {
            variants.push(("current".into(), system_prompt(true), true, true, about.clone()));
        }
        if wanted.iter().any(|w| w == "strict") {
            variants.push(("strict".into(), system_prompt(false), true, true, about.clone()));
        }
        if wanted.iter().any(|w| w == "nokind") {
            variants.push(("nokind".into(), system_prompt(true), true, false, about.clone()));
        }
        if let (true, Some(b)) = (wanted.iter().any(|w| w == "baseline"), baseline) {
            variants.push(("baseline".into(), b, false, false, String::new()));
        }
        let mut by_call: std::collections::BTreeMap<String, Vec<serde_json::Value>> = Default::default();
        for c in cases {
            by_call.entry(c["id"].as_str().unwrap()[..9].to_string()).or_default().push(c);
        }
        let started = Instant::now();
        let mut handles = Vec::new();
        for (name, system, with_on_screen, with_kind, about) in &variants {
            for (call_id, call) in &by_call {
                let (name, system, call, all_lines, about) = (name.clone(), system.clone(), call.clone(), lines.get(call_id).cloned().unwrap_or_default(), about.clone());
                let (with_on_screen, with_kind) = (*with_on_screen, *with_kind);
                handles.push(std::thread::spawn(move || {
                    let mut out = Vec::new();
                    let mut answered: Vec<(String, i64)> = Vec::new();
                    // (kind, unix seconds it was judged at)
                    let mut kind: (CallKind, Option<i64>) = (CallKind::Unsure, None);
                    for c in call {
                        let strs = |k: &str| -> Vec<String> {
                            c[k].as_array().map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_string)).collect()).unwrap_or_default()
                        };
                        let (with, recent) = (strs("with"), strs("context"));
                        let at = c["at"].as_i64().unwrap_or(0);
                        let n = (c["n_lines"].as_u64().unwrap_or(0) as usize).min(all_lines.len());
                        // Judged as the live loop would: once enough has been
                        // said, then again every KIND_EVERY of the call's clock.
                        if with_kind && n >= KIND_AFTER_LINES && kind.1.is_none_or(|t| at - t >= KIND_EVERY.as_secs() as i64) {
                            let k = judge_call(&with, "", &all_lines[..n]);
                            eprintln!("[replay {name}] {} judged {k:?} at line {n}", &c["id"].as_str().unwrap()[..9]);
                            kind = (k, Some(at));
                        }
                        let on_screen: Vec<String> = if !with_on_screen {
                            Vec::new()
                        } else {
                            let fresh: Vec<String> = answered.iter().filter(|(_, t)| at - t < ANSWERED_FOR.as_secs() as i64).map(|(h, _)| h.clone()).collect();
                            fresh[fresh.len().saturating_sub(ANSWERED_SHOWN)..].to_vec()
                        };
                        let turn = c["turn"].as_str().unwrap_or("");
                        let parts = PromptParts { participants: &with, agenda: "", prep: "", memory: &[], recent: &recent, on_screen: &on_screen, call: kind.0, about: &about, turn };
                        let user = render_prompt(&parts, Trigger::Turn);
                        let t = Instant::now();
                        let mut decided: Option<Verdict> = None;
                        // Read to the end, unlike the live path, so the whole
                        // answer is kept for comparing quality; the decision
                        // is still the first line's.
                        let text = stream_chat(&system, &user, "meeting_assist", |so_far| {
                            if decided.is_none() {
                                if let Some(nl) = so_far.find('\n') {
                                    decided = Some(verdict(&so_far[..nl]));
                                }
                            }
                            true
                        })
                        .unwrap_or_else(|e| format!("ERROR {e}"));
                        let first = text.lines().next().unwrap_or("").trim().to_string();
                        let v = decided.unwrap_or_else(|| verdict(&first));
                        let card = v != Verdict::None && !first.starts_with("ERROR");
                        let body = if v == Verdict::Answer { answer_body(&text) } else { String::new() };
                        let head = if body.is_empty() { String::new() } else { headline(&body) };
                        if card {
                            answered.push((if head.is_empty() { first.clone() } else { head.clone() }, at));
                        }
                        out.push(serde_json::json!({
                            "id": c["id"], "label": c["label"], "why": c["why"], "turn": turn, "call_kind": format!("{:?}", kind.0),
                            "first_line": first, "card": card, "headline": head, "body": body, "ms": t.elapsed().as_millis() as u64,
                        }));
                    }
                    (name, out)
                }));
            }
        }
        let mut results: std::collections::BTreeMap<String, Vec<serde_json::Value>> = Default::default();
        for h in handles {
            let (name, out) = h.join().unwrap();
            results.entry(name).or_default().extend(out);
        }
        eprintln!("\nreplay: {} variant(s) in {} s, served by {:?}", results.len(), started.elapsed().as_secs(), served_model().lock().unwrap());
        for (name, rs) in &results {
            let n = |f: &dyn Fn(&serde_json::Value) -> bool| rs.iter().filter(|r| f(r)).count();
            let (tp, fp, fn_) = (
                n(&|r| r["card"] == true && r["label"] == "answer"),
                n(&|r| r["card"] == true && r["label"] == "none"),
                n(&|r| r["card"] == false && r["label"] == "answer"),
            );
            let errors = n(&|r| r["first_line"].as_str().unwrap_or("").starts_with("ERROR"));
            eprintln!("{name:>9}: cards {} -- wanted {tp}, unwanted {fp}, missed {fn_} (raw labels); {errors} error(s)", tp + fp);
            std::fs::write(format!("{out_dir}/out_{name}.json"), serde_json::to_string_pretty(rs).unwrap()).unwrap();
        }
    }

    /// Live, billed: the real prompt on the 2026-09-30 test
    /// call's moments, through the staging proxy.
    /// `JELLYSYNC_LIVE_TESTS=1 JELLY_ENV=staging cargo test --lib live_assist_on_the_test_call -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn live_assist_on_the_test_call() {
        if !crate::openai::prime_key_from_settings_for_tests() {
            return;
        }
        let moments = [
            ("Yes. Hey. Can you hear me?", "none expected (failed on the call)"),
            ("What's the latest iPhone, Apple announced?", "WEB expected (failed on the call)"),
            ("Did you send me the Aditi meeting update yet?", "NONE unless memory (own fact)"),
            ("जीली को Android में लाने को कितना time लगेगा?", "own product timeline: NONE unless memory"),
            ("How many people live in Tokyo? And what's the capital of Canada?", "two answers"),
            ("Can you hear me okay?", "none expected"),
            ("Would like to ask what database would you up for an event log, and when is the checklist ready?", "two answers"),
            ("I was thinking about the launch. Should we move it to the next week?", "opinion"),
            ("Wait. What's the price per seat?", "memory or none"),
            ("The Mac won't speak they say, what's the capital of Australia?", "Canberra"),
            ("What does Deepgram charge per minute for Nova-3 streaming right now?", "web"),
            ("Mujhe jara explain karoge, Jelly kya karta hai?", "Hindi"),
        ];
        for (turn, expect) in moments {
            let user = format!(
                "WITH: Pranav Chinchole\nMEMORY:\n- 19 Sep, Slack to Kenji: I'll send the rollback checklist by Friday 3 Oct.\n\nRECENT TRANSCRIPT:\nYou: Yes, I can hear you.\nThem: {turn}\n\nTHEIR TURN: {turn}\n"
            );
            let t = Instant::now();
            let mut first: Option<u128> = None;
            let text = stream_chat(SYSTEM, &format!("TODAY: {}\n{user}", chrono::Local::now().format("%A %-d %B %Y")), "meeting_assist", |so_far| {
                if first.is_none() && so_far.contains('\n') {
                    first = Some(t.elapsed().as_millis());
                }
                true
            })
            .unwrap_or_else(|e| format!("ERROR {e}"));
            let v = verdict(text.lines().next().unwrap_or(""));
            eprintln!("\n== {turn}  [{expect}]\n   verdict {v:?} · verdict line at {first:?} ms · total {} ms", t.elapsed().as_millis());
            if let Verdict::Web(q) = &v {
                let w = Instant::now();
                match web_search("Answer in at most two short bullets.", &format!("THEIR TURN: {turn}\nSearch: {q}")) {
                    Ok((a, c)) => eprintln!("   web {} ms, {} source(s): {}", w.elapsed().as_millis(), c.len(), strip_inline_links(&a).replace('\n', " / ")),
                    Err(e) => eprintln!("   web failed: {e}"),
                }
            } else if v == Verdict::Answer {
                for l in answer_body(&text).lines() {
                    eprintln!("   | {l}");
                }
            }
        }
    }

    fn card(id: &str, words: usize) -> Card {
        Card {
            kind: "assist".into(),
            title: "t".into(),
            body: vec!["word"; words].join(" "),
            say: None,
            sources: vec![],
            confidence: 1.0,
            at: 0,
            id: id.into(),
            streaming: false,
            label: String::new(),
        }
    }

    #[test]
    fn reading_time_grows_with_the_card_within_bounds() {
        assert_eq!(min_read(&card("a", 1)), Duration::from_millis(8_000));
        assert!(min_read(&card("a", 30)) > Duration::from_millis(8_000));
        assert_eq!(min_read(&card("a", 400)), Duration::from_millis(25_000));
    }

    #[test]
    fn a_card_being_read_is_not_replaced_and_the_line_is_kept_short() {
        let mut s = Screen { current: None, waiting: Vec::new() };
        assert!(s.free());
        s.current = Some(OnScreen { id: "a".into(), since: Instant::now(), min_read: Duration::from_secs(8), streaming: false });
        assert!(!s.free(), "inside its reading time");
        s.current = Some(OnScreen { id: "a".into(), since: Instant::now() - Duration::from_secs(9), min_read: Duration::from_secs(8), streaming: true });
        assert!(!s.free(), "still being written");
        s.current = Some(OnScreen { id: "a".into(), since: Instant::now() - Duration::from_secs(9), min_read: Duration::from_secs(8), streaming: false });
        assert!(s.free());
    }
}
