//! The meeting helper: Jelly sitting silently in a call, showing one card
//! when it has something worth saying.
//!
//! A consumer of the live transcript, never a step in producing it. It
//! reads the same `Transcript` the notetaker writes, on its own thread,
//! and if it crashes or lags the note is untouched. It ships behind the
//! reader's choice at the offer ("+ Helper") and a mode setting (quiet /
//! helper / push back); off, none of this runs.
//!
//! What a card is. Four kinds, each with a rule that keeps it honest.
//!   recall    something from memory the other person just touched on
//!             (a promise, a past answer, a date) -- must cite memory.
//!   verify    the other person proposed or asked whether something is
//!             possible; a verdict first, then numbered reasons, each
//!             from memory or the architecture notes.
//!   answer    words the reader could say next, when they are being
//!             asked something memory can help with.
//!   pushback  ONLY in push-back mode: the READER just made a claim or a
//!             commitment that conflicts with memory. Cites the conflict
//!             and offers a softer line. Never aimed at the other person.
//!   none      the default. Small talk, off-agenda talk, or nothing to
//!             add from memory all end here.
//!
//! Where the preparation comes from. The meeting link is the key: the
//! chat the link was shared in
//! names the person and what the two of you were just talking about,
//! whether they sent it (their call) or you did (yours, sent to them).
//! The meeting window's roster is the fallback, and a join-task with the
//! link in it is how a scheduled call is known ahead of time. When none
//! of that exists at the moment notes start -- an instant meeting whose
//! link has not been sent yet -- the helper says so and keeps looking:
//! the moment the link turns up in a chat, or someone joins, it prepares.
//!
//! What keeps it bearable: one think per 20 s of new speech at most, one
//! card per 90 s at most (30 s for push back, which is time-critical),
//! a confidence floor, a source requirement for recall and push back,
//! text only, and ⌥J which hides everything until pressed again.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use tauri::{AppHandle, Emitter, Manager};

use crate::meeting_transcribe::{log_meeting, Line};
use crate::storage::{MeetingPrep, MeetingThread, PrepQuestion, Prediction, Storage, Task};

/// The "Not raised" card waits this long into a call before it may
/// fire, and fires at most once: a short call has no room for it, and a
/// nudge repeated is a nag.
const NOT_RAISED_AFTER: Duration = Duration::from_secs(8 * 60);

/// The setting the dial writes: quiet | helper | pushback.
pub const MODE_SETTING: &str = "meeting_helper_mode";

/// Gaps that keep the helper from becoming a heckler.
pub const THINK_EVERY: Duration = Duration::from_secs(20);
pub const CARD_GAP: Duration = Duration::from_secs(90);
pub const PUSHBACK_GAP: Duration = Duration::from_secs(30);
pub const SUMMARY_EVERY: Duration = Duration::from_secs(180);
/// How often the helper looks again for who the call is with, when it
/// did not know at the start, and for how long.
const CONTEXT_RETRY: Duration = Duration::from_secs(15);
const CONTEXT_GIVE_UP: Duration = Duration::from_secs(15 * 60);
/// Enough new words to be worth a look before the interval is up.
const THINK_WORDS: usize = 25;
const MIN_WORDS: usize = 8;
/// Below this the model is guessing, and a guess on screen costs trust.
const MIN_CONFIDENCE: f64 = 0.6;
/// The prompt carries this many recent lines verbatim; the running
/// summary carries what came before.
const PROMPT_LINES: usize = 40;
const RETRIEVED: usize = 6;
/// A hard ceiling per call, so a runaway loop cannot become a bill.
const MAX_THINKS: u64 = 240;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mode {
    /// Notes only: nothing comes up by itself.
    Quiet,
    /// Reminders from their memory, nothing else.
    Subtle,
    /// Everything: answers, checks and pushing back.
    Active,
}

impl Mode {
    pub fn parse(s: &str) -> Mode {
        match s.trim().to_ascii_lowercase().as_str() {
            "quiet" | "off" => Mode::Quiet,
            "subtle" | "memory" => Mode::Subtle,
            // "helper" and "pushback" are the older names, still stored.
            _ => Mode::Active,
        }
    }
    pub fn as_str(self) -> &'static str {
        match self {
            Mode::Quiet => "quiet",
            Mode::Subtle => "subtle",
            Mode::Active => "active",
        }
    }
    /// Which card kinds this mode lets through.
    pub fn allows(self, kind: &str) -> bool {
        match self {
            Mode::Quiet => false,
            Mode::Subtle => kind == "recall",
            Mode::Active => matches!(kind, "recall" | "verify" | "answer" | "prep" | "pushback" | "notraised"),
        }
    }
}

/// One card, as the window shows it.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Card {
    /// recall | verify | answer | pushback | prep
    pub kind: String,
    pub title: String,
    pub body: String,
    /// Words the reader can use as they are, when there are any.
    pub say: Option<String>,
    /// Fragments of memory the card rests on. Empty only for `answer`
    /// and `prep`.
    pub sources: Vec<String>,
    pub confidence: f64,
    /// ms since the epoch, for the debrief.
    pub at: i64,
    /// Which card this is, so a streamed answer can be updated in place.
    #[serde(default)]
    pub id: String,
    /// Still being written (a streamed live answer).
    #[serde(default)]
    pub streaming: bool,
    /// What the card says it is, when the kind alone does not: "What to
    /// say", "Recap", "You asked". Empty for the memory cards.
    #[serde(default)]
    pub label: String,
}

#[derive(Clone, Default, serde::Serialize)]
pub struct HelperState {
    pub on: bool,
    pub quiet: bool,
    pub mode: String,
    pub agenda: String,
    pub participants: Vec<String>,
    pub cards_shown: u64,
    pub thinks: u64,
}

/// Everything the helper knows about the call in progress.
#[derive(Default)]
pub struct Helper {
    on: AtomicBool,
    quiet: AtomicBool,
    generation: AtomicU64,
    code: Mutex<Option<String>>,
    agenda: Mutex<String>,
    prep: Mutex<String>,
    prepared: AtomicBool,
    /// From the preparation made before the call, when there was one.
    predictions: Mutex<Vec<Prediction>>,
    not_raised_shown: AtomicBool,
    began: Mutex<Option<Instant>>,
    summary: Mutex<String>,
    participants: Mutex<Vec<String>>,
    /// Transcript lines already looked at.
    seen: AtomicU64,
    last_think: Mutex<Option<Instant>>,
    last_card: Mutex<Option<Instant>>,
    last_summary: Mutex<Option<Instant>>,
    thinks: AtomicU64,
    cards: AtomicU64,
    /// Every card shown this call, for the debrief.
    pub history: Mutex<Vec<Card>>,
}

static HELPER: OnceLock<Helper> = OnceLock::new();

pub fn helper() -> &'static Helper {
    HELPER.get_or_init(Helper::default)
}

/// What to store for someone who never chose: new users start on Subtle,
/// and someone already set up keeps the help they
/// have had. None once a choice is stored.
pub fn starting_mode(stored: &str, set_up: bool) -> Option<&'static str> {
    (stored.trim().is_empty() && set_up).then_some("active")
}

/// Run at launch, before any call: see `starting_mode`.
pub fn keep_mode_for_existing_users(storage: &Storage) {
    let stored = storage.get_string_setting(MODE_SETTING, "");
    if let Some(m) = starting_mode(&stored, storage.get_bool_setting("first_run_complete", false)) {
        storage.set_string_setting(MODE_SETTING, m);
    }
}

/// Setup finished: Subtle is stored, so the next launch does not read this
/// person as someone who was already here.
pub fn new_user_set_up(storage: &Storage) {
    if storage.get_string_setting(MODE_SETTING, "").trim().is_empty() {
        storage.set_string_setting(MODE_SETTING, "subtle");
    }
}

/// Cards are stopped for this call (⌥J or "Stop for this call").
pub fn dismissed() -> bool {
    helper().quiet.load(Ordering::SeqCst)
}

/// No more cards for the rest of this call: what is on
/// screen goes, what waits is dropped, and nothing more is worked out. The
/// next call starts fresh; ⌥J brings them back in this one.
pub fn dismiss_for_call(app: &AppHandle) {
    helper().quiet.store(true, Ordering::SeqCst);
    crate::hide_card(app);
    crate::meeting_assist::clear_screen();
    log_meeting("helper: stopped for this call");
    let _ = app.emit("helper-state", state(&app.state::<Storage>()));
}

pub fn mode(storage: &Storage) -> Mode {
    Mode::parse(&storage.get_string_setting(MODE_SETTING, "subtle"))
}

pub fn state(storage: &Storage) -> HelperState {
    let h = helper();
    HelperState {
        on: h.on.load(Ordering::SeqCst),
        quiet: h.quiet.load(Ordering::SeqCst),
        mode: mode(storage).as_str().to_string(),
        agenda: h.agenda.lock().unwrap().clone(),
        participants: h.participants.lock().unwrap().clone(),
        cards_shown: h.cards.load(Ordering::Relaxed),
        thinks: h.thinks.load(Ordering::Relaxed),
    }
}

pub fn set_agenda(text: &str) {
    *helper().agenda.lock().unwrap() = text.trim().to_string();
    log_meeting(&format!("helper agenda set: {}", text.trim()));
}

/// ⌥J: every card gone, the helper keeps listening; ⌥J again brings it
/// back. Returns the new quiet state.
pub fn toggle_quiet(app: &AppHandle) -> bool {
    let h = helper();
    let quiet = !h.quiet.load(Ordering::SeqCst);
    h.quiet.store(quiet, Ordering::SeqCst);
    if quiet {
        crate::hide_card(app);
    }
    log_meeting(if quiet { "helper: quiet (⌥J)" } else { "helper: back (⌥J)" });
    let _ = app.emit("helper-state", state(&app.state::<Storage>()));
    quiet
}

/// Starts the helper for the call that notes just started on. Builds the
/// preparation from memory on its own thread, shows it as the first
/// card, then runs the loop until `stop` or the notes end.
pub fn start(app: &AppHandle, service: &str, code: Option<String>, participants: Vec<String>) {
    // The live meeting assistant comes with Plus and Pro;
    // the notes this sits beside carry on without it.
    if !crate::signin::live_assist_included() {
        crate::signin::tell_not_included(app, "live_assist", false);
        return;
    }
    let h = helper();
    let gen = h.generation.fetch_add(1, Ordering::SeqCst) + 1;
    h.on.store(true, Ordering::SeqCst);
    h.quiet.store(false, Ordering::SeqCst);
    h.prepared.store(false, Ordering::SeqCst);
    *h.code.lock().unwrap() = code.clone();
    *h.agenda.lock().unwrap() = String::new();
    *h.prep.lock().unwrap() = String::new();
    *h.summary.lock().unwrap() = String::new();
    h.predictions.lock().unwrap().clear();
    h.not_raised_shown.store(false, Ordering::SeqCst);
    *h.began.lock().unwrap() = Some(Instant::now());
    *h.participants.lock().unwrap() = participants.clone();
    h.seen.store(0, Ordering::SeqCst);
    *h.last_think.lock().unwrap() = None;
    *h.last_card.lock().unwrap() = None;
    *h.last_summary.lock().unwrap() = None;
    h.thinks.store(0, Ordering::Relaxed);
    h.cards.store(0, Ordering::Relaxed);
    h.history.lock().unwrap().clear();
    log_meeting(&format!("helper on for {service} (code {:?}) with {:?}", code, participants));
    let _ = app.emit("helper-state", state(&app.state::<Storage>()));

    crate::meeting_assist::start(app);
    let app = app.clone();
    std::thread::spawn(move || {
        let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run(&app, gen)));
        if res.is_err() {
            log_meeting("helper thread panicked -- notes are unaffected");
        }
    });
}

pub fn stop(app: &AppHandle) {
    let h = helper();
    if !h.on.swap(false, Ordering::SeqCst) {
        return;
    }
    h.generation.fetch_add(1, Ordering::SeqCst);
    crate::meeting_assist::stop(app);
    crate::hide_card(app);
    log_meeting(&format!(
        "helper off: {} think(s), {} card(s)",
        h.thinks.load(Ordering::Relaxed),
        h.cards.load(Ordering::Relaxed)
    ));
    let _ = app.emit("helper-state", state(&app.state::<Storage>()));
}

/// Who the call is with, from everything known right now: the chat the
/// link was shared in, and the roster of the meeting window, minus the
/// reader. Empty means Jelly does not know yet.
fn who(storage: &Storage, audio: &crate::meeting_audio::MeetingAudio, code: Option<&str>) -> (Vec<String>, Option<MeetingThread>) {
    let me = crate::notch::user_first_name(storage).to_lowercase();
    let thread = code.and_then(|c| storage.meeting_thread_for_code(c)).filter(|t| !t.is_group);
    let mut people: Vec<String> = Vec::new();
    if let Some(t) = &thread {
        people.push(t.contact.clone());
    }
    for p in audio.participants() {
        let lower = p.to_lowercase();
        let is_me = !me.is_empty() && (lower == me || lower.starts_with(&format!("{me} ")) || lower.ends_with("(you)"));
        if !is_me && !people.iter().any(|q| q.eq_ignore_ascii_case(&p)) {
            people.push(p);
        }
    }
    (people, thread)
}

/// Builds the preparation and shows it as the first card. `true` when
/// there was someone to prepare for.
fn prepare_and_show(app: &AppHandle, gen: u64) -> bool {
    let h = helper();
    let storage = app.state::<Storage>();
    let vectors = app.state::<crate::vector_store::VectorStore>();
    let audio = app.state::<crate::meeting_audio::MeetingAudio>();
    let code = h.code.lock().unwrap().clone();
    let (mut people, thread) = who(&storage, &audio, code.as_deref());

    // A preparation made before the call, keyed to this exact link or,
    // for a scheduled call without one, to the people the reader
    // confirmed and a meeting time near now. Never anything looser.
    let made = code
        .as_deref()
        .and_then(|c| storage.meeting_prep_for_code(c))
        .or_else(|| storage.meeting_prep_for_people(&people));
    if let Some(p) = made {
        log_meeting(&format!("helper: using the preparation for task {} ({} prediction(s))", p.task_id, p.predictions.len()));
        if !p.participants.is_empty() {
            people = p.participants.clone();
        }
        *h.participants.lock().unwrap() = people.clone();
        let mut text = thread.as_ref().map(thread_block).unwrap_or_default();
        text.push_str(&prep_text(&p));
        text.push_str(&prepare(&storage, &vectors, &people, None));
        let agenda = agenda_with_answers(&p);
        if h.generation.load(Ordering::SeqCst) != gen {
            return true;
        }
        *h.prep.lock().unwrap() = text;
        *h.agenda.lock().unwrap() = agenda.clone();
        *h.predictions.lock().unwrap() = p.predictions.clone();
        h.prepared.store(true, Ordering::SeqCst);
        let card = Card {
            kind: "prep".into(),
            title: format!("With {}", people.iter().take(3).cloned().collect::<Vec<_>>().join(", ")),
            body: if agenda.is_empty() { "Prepared. Jelly will listen.".into() } else { agenda },
            say: None,
            sources: p.predictions.iter().take(3).map(|x| x.point.clone()).collect(),
            confidence: 1.0,
            at: now_ms(),
            id: uuid::Uuid::new_v4().to_string(),
            streaming: false,
            label: String::new(),
        };
        // The prep card follows the setting too: with Off or Subtle it came
        // up at every call start.
        if mode(&storage).allows("prep") {
            show(app, &card, true);
        }
        let _ = app.emit("helper-state", state(&storage));
        return true;
    }

    if people.is_empty() && thread.is_none() {
        return false;
    }
    *h.participants.lock().unwrap() = people.clone();
    let prep = prepare(&storage, &vectors, &people, thread.as_ref());
    let agenda = guess_agenda(&prep, &people, thread.as_ref());
    if h.generation.load(Ordering::SeqCst) != gen {
        return true;
    }
    *h.prep.lock().unwrap() = prep.clone();
    *h.agenda.lock().unwrap() = agenda.clone();
    h.prepared.store(true, Ordering::SeqCst);
    let title = match (&thread, people.first()) {
        (Some(t), _) => format!("With {} · {}", t.contact, t.app_name),
        (None, Some(p)) => format!("With {}", people.iter().take(3).cloned().collect::<Vec<_>>().join(", ")).replace("With ", if people.len() > 1 { "With " } else { "With " }).replace(p, p),
        (None, None) => "Before this call".into(),
    };
    let sources = thread
        .as_ref()
        .map(|t| thread_highlights(t))
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| prep_highlights(&prep));
    let prep_card = Card {
        kind: "prep".into(),
        title,
        body: if agenda.is_empty() { "Nothing in memory about this call yet. Jelly will listen.".into() } else { agenda },
        say: None,
        sources,
        confidence: 1.0,
        at: now_ms(),
        id: uuid::Uuid::new_v4().to_string(),
        streaming: false,
        label: String::new(),
    };
    if mode(&storage).allows("prep") {
        show(app, &prep_card, true);
    }
    let _ = app.emit("helper-state", state(&storage));
    true
}

fn run(app: &AppHandle, gen: u64) {
    let h = helper();
    let storage = app.state::<Storage>();
    let vectors = app.state::<crate::vector_store::VectorStore>();
    let audio = app.state::<crate::meeting_audio::MeetingAudio>();

    // ---- preparation: who the call is with, and what memory holds
    let started = Instant::now();
    let mut last_context_look = Instant::now();
    if !prepare_and_show(app, gen) {
        log_meeting("helper: no one to prepare for yet (no chat carries this link, roster empty) -- watching");
    }

    // ---- the loop
    loop {
        std::thread::sleep(Duration::from_secs(2));
        if h.generation.load(Ordering::SeqCst) != gen || !h.on.load(Ordering::SeqCst) {
            return;
        }
        if !audio.is_running() {
            log_meeting("helper: notes ended -- stopping");
            stop(app);
            return;
        }
        // Case 2 (the reader's own instant meeting): the link gets sent
        // after joining, or someone joins later. Keep looking for a
        // while; prepare the moment there is someone to prepare for.
        if !h.prepared.load(Ordering::SeqCst)
            && last_context_look.elapsed() >= CONTEXT_RETRY
            && started.elapsed() < CONTEXT_GIVE_UP
        {
            last_context_look = Instant::now();
            if prepare_and_show(app, gen) {
                log_meeting("helper: found who the call is with -- prepared");
            }
        }
        let snapshot = audio.transcript.snapshot();
        let lines = snapshot.lines;
        let seen = h.seen.load(Ordering::SeqCst) as usize;
        if lines.len() <= seen {
            continue;
        }
        let fresh: Vec<Line> = lines[seen..].to_vec();
        let new_words: usize = fresh.iter().map(|l| l.text.split_whitespace().count()).sum();
        let since_think = h.last_think.lock().unwrap().map(|t| t.elapsed());
        if !should_think(new_words, since_think) {
            continue;
        }
        // Stopped or Off: nothing is worked out for cards nobody will see.
        if dismissed() || mode(&storage) == Mode::Quiet {
            continue;
        }
        if h.thinks.load(Ordering::Relaxed) >= MAX_THINKS {
            continue;
        }
        h.seen.store(lines.len() as u64, Ordering::SeqCst);
        *h.last_think.lock().unwrap() = Some(Instant::now());
        h.thinks.fetch_add(1, Ordering::Relaxed);

        // A running summary every few minutes, so the prompt keeps the
        // whole meeting without carrying all of it.
        let summary_due = h.last_summary.lock().unwrap().map(|t| t.elapsed() >= SUMMARY_EVERY).unwrap_or(lines.len() > PROMPT_LINES);
        if summary_due && lines.len() > PROMPT_LINES {
            let older = &lines[..lines.len() - PROMPT_LINES];
            let prev = h.summary.lock().unwrap().clone();
            if let Some(s) = summarise(&prev, older) {
                *h.summary.lock().unwrap() = s;
            }
            *h.last_summary.lock().unwrap() = Some(Instant::now());
        }

        let mode = mode(&storage);
        if mode == Mode::Quiet {
            continue;
        }
        let recent: Vec<Line> = lines.iter().rev().take(PROMPT_LINES).rev().cloned().collect();
        let query = fresh.iter().rev().take(3).map(|l| l.text.as_str()).collect::<Vec<_>>().join(" ");
        // Everything Jelly keeps, not captures alone: a note the reader
        // wrote, a card from an earlier call, a past meeting's notes.
        let retrieved: Vec<String> = crate::memory_search::recall_lines(&storage, &vectors, &query, crate::jobs::now_ms(), RETRIEVED, 320, true);
        // The "Not raised" nudge is offered to the model only once the
        // call is old enough for it, and only once per call.
        let long_enough = h.began.lock().unwrap().map(|t| t.elapsed() >= NOT_RAISED_AFTER).unwrap_or(false);
        let may_nudge = long_enough && !h.not_raised_shown.load(Ordering::SeqCst);
        let predictions = h.predictions.lock().unwrap().clone();
        let prompt = build_prompt_full(
            &h.agenda.lock().unwrap(),
            &h.participants.lock().unwrap(),
            &h.prep.lock().unwrap(),
            &h.summary.lock().unwrap(),
            &retrieved,
            &recent,
            &fresh,
            mode,
            &predictions,
            may_nudge,
        );
        let raw = match crate::openai::generate_json(SYSTEM, &prompt, "meeting_helper") {
            Ok(r) => r,
            Err(e) => {
                log_meeting(&format!("helper think failed: {}", e.0));
                continue;
            }
        };
        let Some(mut card) = parse_card(&raw) else {
            log_meeting(&format!("helper: nothing to show ({})", clip(&raw, 80)));
            continue;
        };
        if !mode.allows(&card.kind) {
            log_meeting(&format!("helper: {} card held back in {} mode", card.kind, mode.as_str()));
            continue;
        }
        // Questions are live assist's now (`meeting_assist`), which answers
        // from general knowledge too; a second "answer" card for the same
        // moment would be the same question twice.
        if card.kind == "answer" && crate::meeting_assist::auto_enabled(&storage) {
            log_meeting("helper: answer card left to live assist");
            continue;
        }
        if card.kind == "notraised" {
            if !may_nudge {
                log_meeting("helper: not-raised card held back (too early, or already shown)");
                continue;
            }
            h.not_raised_shown.store(true, Ordering::SeqCst);
        }
        // Verify is the card that must be right: a second pass on the
        // reasoning model, with what memory holds about the claim.
        if card.kind == "verify" {
            if let Some(better) = verify(&storage, &vectors, &card, &recent) {
                card = better;
            }
        }
        let gap = if card.kind == "pushback" { PUSHBACK_GAP } else { CARD_GAP };
        let too_soon = h.last_card.lock().unwrap().map(|t| t.elapsed() < gap).unwrap_or(false);
        if too_soon {
            log_meeting(&format!("helper: {} card skipped, too soon after the last", card.kind));
            continue;
        }
        if h.generation.load(Ordering::SeqCst) != gen {
            return;
        }
        show(app, &card, false);
    }
}

fn show(app: &AppHandle, card: &Card, first: bool) {
    if !first {
        *helper().last_card.lock().unwrap() = Some(Instant::now());
    }
    record(app, card);
    // Through the shared queue, so a memory card never pushes a live
    // answer off the screen mid-read (see `meeting_assist::present`).
    crate::meeting_assist::present(app, card.clone(), priority(&card.kind), false);
}

/// Which card goes first when several are waiting.
fn priority(kind: &str) -> u8 {
    match kind {
        "prep" => 90,
        "pushback" => 60,
        "verify" => 50,
        "answer" => 45,
        "recall" => 40,
        _ => 30,
    }
}

/// Kept, not just shown: every card goes into the call's history the
/// moment it exists -- before the quiet check and before the queue -- so
/// a card the reader silenced, or one that waited and was dropped, is
/// still something Jelly said. The history is what it said, not what it
/// managed to get on screen.
pub(crate) fn record(app: &AppHandle, card: &Card) {
    let h = helper();
    h.history.lock().unwrap().push(card.clone());
    h.cards.fetch_add(1, Ordering::Relaxed);
    log_meeting(&format!("helper card [{}] {} -- {}", card.kind, card.title, clip(&card.body, 120)));
    use tauri::Manager;
    let storage = app.state::<crate::storage::Storage>();
    if let Some(note_id) = app.state::<crate::meeting_audio::MeetingAudio>().note_id() {
        storage.save_helper_card(&note_id, card);
    }
}

/// Onto the screen, unless ⌥J has silenced the helper.
pub(crate) fn display(app: &AppHandle, card: &Card) {
    if helper().quiet.load(Ordering::SeqCst) {
        return;
    }
    crate::show_card(app, card);
}

/// What the live answers need to know about the call: what it is about,
/// who is on it, and the preparation.
pub(crate) fn assist_context() -> (String, Vec<String>, String) {
    let h = helper();
    (h.agenda.lock().unwrap().clone(), h.participants.lock().unwrap().clone(), h.prep.lock().unwrap().clone())
}

/// Whether enough has been said since the last look.
pub fn should_think(new_words: usize, since_last: Option<Duration>) -> bool {
    if new_words < MIN_WORDS {
        return false;
    }
    match since_last {
        None => true,
        Some(d) => d >= THINK_EVERY || new_words >= THINK_WORDS * 2,
    }
}

// ---- preparation ------------------------------------------------------

/// What memory holds about the people on the call, and the chat the link
/// came from: their context block, the open tasks with them, what the
/// index returns for their names, the last messages exchanged. Plain
/// text, for the prompts and for the first card.
pub fn prepare(
    storage: &Storage,
    vectors: &crate::vector_store::VectorStore,
    participants: &[String],
    thread: Option<&MeetingThread>,
) -> String {
    let mut out = String::new();
    if let Some(t) = thread {
        out.push_str(&thread_block(t));
    }
    for name in participants {
        let Some(pid) = storage.find_person_by_name(name) else { continue };
        if let Some(ctx) = storage.people_context_for(&pid) {
            out.push_str(&format!("## {name}\n{}\n", clip(&ctx, 1200)));
        }
        let open = storage.open_tasks_for_person(&pid);
        if !open.is_empty() {
            out.push_str("Open with them:\n");
            for t in open.iter().take(6) {
                out.push_str(&format!("- {} (recorded {})\n", t.description, date(t.created_at)));
            }
        }
        // Their blurb is already above; the rest of memory about them --
        // captures, notes, past calls -- follows.
        for line in crate::memory_search::recall_lines(storage, vectors, name, crate::jobs::now_ms(), 4, 240, false) {
            out.push_str(&format!("- {line}\n"));
        }
    }
    let told = crate::profile::told_block(storage);
    if !told.trim().is_empty() {
        out.push_str("\n## About the reader\n");
        out.push_str(&clip(&told, 800));
    }
    out
}

/// The chat the link came from, as a block of the preparation: who
/// shared it, then the last messages, oldest first.
fn thread_block(t: &MeetingThread) -> String {
    let mut out = format!(
        "## Recent chat with {} ({}), {} shared the link\n",
        t.contact,
        t.app_name,
        if t.shared_direction == "outgoing" { "you" } else { "they" }
    );
    for l in t.lines.iter().rev().take(16).rev() {
        let who = if l.direction == "outgoing" { "You".to_string() } else { l.sender.clone().unwrap_or_else(|| t.contact.clone()) };
        out.push_str(&format!("- ({}) {who}: {}\n", date(l.ts_utc), clip(&l.text, 220)));
    }
    out.push('\n');
    out
}

/// The first few concrete lines of the preparation, for the prep card.
fn prep_highlights(prep: &str) -> Vec<String> {
    prep.lines()
        .filter(|l| l.starts_with("- "))
        .map(|l| l.trim_start_matches("- ").to_string())
        .take(4)
        .collect()
}

/// The lines of the chat that carry the substance, newest last, for the
/// prep card: an ask, a question, a commitment. Not the last three by
/// clock -- those are often "join the meeting", "wait I will share
/// another link" and "Sharing new meet link", while the point of the
/// call sits four messages up.
fn thread_highlights(t: &MeetingThread) -> Vec<String> {
    let substantive = |text: &str| {
        let lower = text.to_lowercase();
        let words = lower.split_whitespace().count();
        let about_the_link = lower.contains("link") || lower.contains("meet.google.com") || lower.contains("zoom.us") || lower.contains("meeting pe") || lower.contains("join");
        let filler = matches!(lower.trim_end_matches(['.', '!']), "ok" | "okay" | "yes" | "no" | "hi" | "hello" | "thik hain" | "theek hai" | "sure" | "done");
        !about_the_link && !filler && (words >= 5 || lower.contains('?'))
    };
    let mut picked: Vec<String> = t
        .lines
        .iter()
        .rev()
        .filter(|l| substantive(&l.text))
        .take(3)
        .map(|l| {
            let who = if l.direction == "outgoing" { "You" } else { l.sender.as_deref().unwrap_or(&t.contact) };
            format!("{who}: {}", clip(&l.text, 110))
        })
        .collect();
    if picked.is_empty() {
        picked = t
            .lines
            .iter()
            .rev()
            .filter(|l| !l.text.contains("meet.google.com") && l.text.split_whitespace().count() >= 3)
            .take(3)
            .map(|l| {
                let who = if l.direction == "outgoing" { "You" } else { l.sender.as_deref().unwrap_or(&t.contact) };
                format!("{who}: {}", clip(&l.text, 110))
            })
            .collect();
    }
    picked.reverse();
    picked
}

const AGENDA_SYSTEM: &str = crate::named_prompt!("meeting_helper.agenda_system", "You are Jelly, preparing someone for a call that is starting now. From the chat the meeting link came from and what memory holds about the people on it, say in ONE or TWO sentences what this call is about, picking up where the chat left off, and what the reader owes or is waiting on. Plain words, no preamble, no 'this call is most likely about'. If there is nothing useful, answer with an empty string. Output JSON: {\"agenda\": \"...\"}");

fn guess_agenda(prep: &str, participants: &[String], thread: Option<&MeetingThread>) -> String {
    if prep.trim().is_empty() {
        return String::new();
    }
    let prompt = format!(
        "PARTICIPANTS: {}\nLINK SHARED BY: {}\n\nMEMORY AND CHAT:\n{}",
        participants.join(", "),
        thread.map(|t| if t.shared_direction == "outgoing" { "the reader" } else { "them" }).unwrap_or("unknown"),
        clip(prep, 7000)
    );
    match crate::openai::generate_json(AGENDA_SYSTEM, &prompt, "meeting_helper") {
        Ok(raw) => serde_json::from_str::<serde_json::Value>(&raw)
            .ok()
            .and_then(|v| v["agenda"].as_str().map(|s| s.trim().to_string()))
            .unwrap_or_default(),
        Err(e) => {
            log_meeting(&format!("helper agenda guess failed: {}", e.0));
            String::new()
        }
    }
}

/// Pre-meeting notes for a call to come, on the sticky pad: the same
/// preparation as the first card, asked for early from the Meetings view.
pub fn pre_meeting_help(
    storage: &Storage,
    vectors: &crate::vector_store::VectorStore,
    task_id: &str,
    people: &[String],
    thread: Option<&MeetingThread>,
) -> crate::task_help::TaskHelp {
    let prep = prepare(storage, vectors, people, thread);
    let agenda = guess_agenda(&prep, people, thread);
    // The highlights ARE the notes here, so they go in the list the card
    // shows (as points), not in `knows`, which the sticky card no longer
    // prints. The source stays in `why` for the saved note.
    let mut points: Vec<crate::task_help::Suggestion> = Vec::new();
    if let Some(t) = thread {
        for line in thread_highlights(t) {
            points.push(crate::task_help::Suggestion { text: line, body: String::new(), why: format!("{}, {}", t.app_name, date(t.shared_at)) });
        }
    }
    for line in prep_highlights(&prep) {
        if points.len() >= 8 {
            break;
        }
        if !points.iter().any(|k| k.text == line) {
            points.push(crate::task_help::Suggestion { text: line, body: String::new(), why: "from memory".into() });
        }
    }
    crate::task_help::TaskHelp {
        voice: None,
        task_id: task_id.to_string(),
        action: "Pre-meeting notes".into(),
        drafts_label: String::new(),
        headline: if agenda.is_empty() {
            format!("Nothing in memory yet about this call{}.", people.first().map(|p| format!(" with {p}")).unwrap_or_default())
        } else {
            agenda
        },
        intro: String::new(),
        list_kind: crate::task_help::LIST_POINTS.to_string(),
        knows: Vec::new(),
        drafts: points,
    }
}

// ---- preparation ahead of a meeting -----------------------------------

const PREP_SYSTEM: &str = crate::named_prompt!("meeting_helper.prep_system", "You are Jelly, preparing the reader for a meeting to come, the way a chief of staff who knows their work would. The material starts with ABOUT THE READER (who they are, what they are building, what they told Jelly, their open loops, their last three days), then WHO THEY ARE AND WHERE YOU CONNECTED (how memory knows each person: handles, the chat the meeting was arranged in with its lines, other chats, screens that mention them, past meetings), then what the web says about them and the brief already sent. RESEARCH leads when present. Produce:\n- agenda: two to four plain sentences, in this order: who they are (say it plainly when the research matches their handle, email domain or company); where you connected and what they said they want (from WHERE YOU CONNECTED, in their words when short); what their company does and what the call is about, from the research and their messages; why it matters FROM THE READER'S SIDE, joined to the reader's work ONLY through a concrete link the material shows (the reader uses, evaluates or asked about their product; the thread names a topic the reader works on), never the reader's unrelated projects, fundraising, pitch or other products when the meeting gives no link to them; and one piece of advice fitted to the reader's own stance, when the material shows one.\n- thin: true only when neither the reader's material, how memory knows them, nor the research says anything useful about this call; then questions and predictions are empty.\n- questions: at most 3, only for gaps the material cannot fill and only if the answer would change the preparation. When RESEARCH lists what is STILL UNKNOWN AFTER SEARCHING, ask only from that list; never ask what RESEARCH answered. When WHERE YOU CONNECTED says not found, the first question asks where they connected and what the call is for. Never ask what the material answers. Skip questions the reader has answered or declined to answer.\n- predictions: up to 6 points that will probably come up or that the reader should bring up, each serving the reader's goal for the call: what the other person said they want and how the reader can meet it, where the reader's stance matters, what to have ready (a deck, a link, a doc from their last days). Each with why (one sentence), source (a fragment copied verbatim from the material, from any section), and say (one line the reader might use, or null). No point without a source. No generic points (\"ask how they measure X\") that do not serve the reader's goal. No point about the reader's own unrelated work (their pitch, investors, other products) unless this meeting's material links it. Never include a point the reader has said will not come up.\n- last_time: one sentence on the last exchange with these people, starting with when and where (\"14 Oct on X: they offered to help ...\"), only from WHERE YOU CONNECTED, another chat with them, or a past meeting; null otherwise. Never from a mailbox or a page.\nRefer to other people by name, never by he or she: their pronouns are not known. Plain words, the reader's own names for things, no preamble. Never invent a fact. Output JSON only: {\"agenda\": \"...\", \"thin\": false, \"questions\": [\"...\"], \"predictions\": [{\"point\": \"...\", \"why\": \"...\", \"source\": \"...\", \"say\": null}], \"last_time\": null}");

/// The source a point carries when the reader typed it in themselves.
pub const READER_SOURCE: &str = "you";

/// Builds the preparation for a meeting to come, from memory alone plus
/// what the reader has answered so far. One mid-tier call; the digging
/// is local and bounded, so a preparation stays under a cent.
pub fn build_prep(
    storage: &Storage,
    vectors: &crate::vector_store::VectorStore,
    task: &Task,
    code: Option<String>,
    prior: Option<&MeetingPrep>,
) -> MeetingPrep {
    // The chat the link came from, when it is a chat WITH them: never a
    // mailbox (a Gmail inbox held the link, and its newest line, a
    // welcome mail from a website, became "Last time").
    let thread = code
        .as_deref()
        .and_then(|c| storage.meeting_thread_for_code(c))
        .filter(|t| !t.is_group && !crate::relevance::is_mailbox(&t.app_name, &t.contact) && !t.contact.contains(" - ") && !t.contact.contains(" -- "));
    let me = crate::notch::user_first_name(storage).to_lowercase();
    // Who: what the reader confirmed, else the chat's contact and the
    // task's contact.
    let mut people: Vec<String> = prior.map(|p| p.participants.clone()).filter(|p| !p.is_empty()).unwrap_or_default();
    if people.is_empty() {
        for name in task.contact.iter().cloned().chain(thread.as_ref().map(|t| t.contact.clone())) {
            let lower = name.to_lowercase();
            if !me.is_empty() && lower == me {
                continue;
            }
            if !people.iter().any(|p| p.eq_ignore_ascii_case(&name)) {
                people.push(name);
            }
        }
    }

    let mut material = String::new();
    material.push_str(&format!("MEETING: {}\n", task.description));
    // What research found out (prep_research.rs), first: the prep is
    // written from it, and asks only what it could not find.
    let research = crate::prep_research::research(storage, vectors, task, now_ms());
    // The people research identified replace a list that only named the
    // team the title already names (a "<Company> Team" chip that
    // stayed while research had found the person).
    if let Some(r) = research.as_ref().filter(|r| !r.people.is_empty()) {
        let title = task.description.to_lowercase();
        if people.is_empty() || people.iter().all(|p| title.contains(&p.trim().to_lowercase())) {
            people = r.people.iter().map(|(n, _)| n.clone()).collect();
        }
    }
    if let Some(r) = research.as_ref().filter(|r| !r.text.trim().is_empty()) {
        material.push_str(&format!("\n## RESEARCH (Jelly looked this up; every fact has its source; this leads)\n{}\n", clip(&r.text, 6_000)));
        if r.unknowns.is_empty() {
            material.push_str("\n## Research answered everything it needed; ask the reader nothing unless the reader's own goal is unclear\n");
        }
    }
    // The reader first: with little in memory about
    // the other person, the preparation still knows who it is for.
    let reader = crate::meeting_brief::reader_context(storage, now_ms());
    if !reader.trim().is_empty() {
        // With research, only who the reader is: what of their work
        // matters is in RESEARCH, judged; the whole of it pushed their
        // unrelated projects into the prep.
        if research.as_ref().is_some_and(|r| !r.text.trim().is_empty()) {
            material.push_str(&format!("\n## WHO THE READER IS (only this; what of their work matters is in RESEARCH)\n{}\n", clip(&reader, 1_200)));
        } else {
            material.push_str(&format!("\n## ABOUT THE READER\n{}\n", clip(&reader, 9_000)));
        }
    }
    // Who they are and where you connected, from all of memory
    // (person_dossier.rs): the chat the meeting was arranged in, in any
    // app, never a mailbox.
    let mut whom = crate::meeting_brief::attendees(storage, task);
    if whom.is_empty() {
        whom = people.iter().map(|n| crate::meeting_brief::Attendee { name: n.clone(), email: None }).collect();
    }
    let dossiers: Vec<crate::person_dossier::Dossier> = whom.iter().take(3).map(|a| crate::person_dossier::build(storage, task, a, now_ms())).collect();
    if !dossiers.is_empty() {
        material.push_str("\n## WHO THEY ARE AND WHERE YOU CONNECTED\n");
        for d in &dossiers {
            material.push_str(&clip(&crate::person_dossier::render(d), 4_000));
            material.push('\n');
        }
    } else if let Some(t) = &thread {
        material.push_str(&thread_block(t));
    }
    // What the web says about them, when the meeting brief looked them up,
    // and the brief itself (meeting_brief.rs): the prep and the
    // brief agree. Near the top: the material is cut at 9,000 characters,
    // and at the end the research was the part cut (the prep said "I
    // don't have enough context" while the brief knew the person).
    let mut web = String::new();
    for a in crate::meeting_brief::attendees(storage, task) {
        let key = a.email.clone().unwrap_or_else(|| format!("name:{}", a.name.to_lowercase()));
        if let Some(r) = storage.person_research(&key) {
            web.push_str(&format!("\n### {}\n{}\n", a.name, clip(&r.summary, 1200)));
        }
    }
    if !web.is_empty() {
        material.push_str(&format!("\n## What the public web says about them\n{web}"));
    }
    if let Some(b) = storage.meeting_brief_kept(&task.id) {
        material.push_str(&format!("\n## The brief Jelly sent the reader before this call\n{}\n", clip(&b.message, 1500)));
    }
    material.push_str(&prepare(storage, vectors, &people, None));
    // Session memory: the reader's own recent work that touches these
    // people or this subject.
    let keywords: Vec<String> = task
        .description
        .split_whitespace()
        .map(|w| w.trim_matches(|c: char| !c.is_alphanumeric()).to_lowercase())
        .filter(|w| w.len() >= 5)
        .collect();
    let episodes: Vec<String> = storage
        .list_episodes(80)
        .into_iter()
        .filter(|e| {
            let hay = format!("{} {} {}", e.title, e.subject.clone().unwrap_or_default(), e.summary.clone().unwrap_or_default()).to_lowercase();
            people.iter().any(|p| hay.contains(&p.to_lowercase())) || keywords.iter().any(|k| hay.contains(k))
        })
        .take(5)
        .map(|e| format!("- ({}) {}: {}", date(e.started_at), e.title, clip(&e.summary.unwrap_or_default(), 200)))
        .collect();
    if !episodes.is_empty() {
        material.push_str("\n## The reader's recent sessions that touch this\n");
        for e in &episodes {
            material.push_str(e);
            material.push('\n');
        }
    }
    // The last meeting with them.
    if let Some(note) = storage.list_meeting_notes(40).into_iter().find(|n| {
        n.participants.iter().any(|q| people.iter().any(|p| q.eq_ignore_ascii_case(p)))
    }) {
        if let Some(s) = note.summary.as_deref().filter(|s| !s.trim().is_empty()) {
            material.push_str(&format!("\n## Last meeting with them ({})\n{}\n", date(note.started_at), clip(s, 400)));
        }
    }
    let answered: Vec<&PrepQuestion> = prior.map(|p| p.questions.iter().filter(|q| q.answer.as_deref().map(|a| !a.trim().is_empty()).unwrap_or(false)).collect()).unwrap_or_default();
    if !answered.is_empty() {
        material.push_str("\n## The reader has answered\n");
        for q in &answered {
            material.push_str(&format!("- Q: {}\n  A: {}\n", q.question, q.answer.clone().unwrap_or_default()));
        }
    }
    // A skipped question (answer kept as "") is not asked again.
    let skipped: Vec<&PrepQuestion> = prior.map(|p| p.questions.iter().filter(|q| q.answer.as_deref().is_some_and(|a| a.trim().is_empty())).collect()).unwrap_or_default();
    if !skipped.is_empty() {
        material.push_str("\n## The reader declined to answer these; do not ask them again\n");
        for q in &skipped {
            material.push_str(&format!("- {}\n", q.question));
        }
    }
    let dropped: Vec<String> = prior.map(|p| p.dropped.clone()).unwrap_or_default();
    if !dropped.is_empty() {
        material.push_str("\n## The reader says these will NOT come up; never predict them\n");
        for d in &dropped {
            material.push_str(&format!("- {d}\n"));
        }
    }

    let had_exchange = dossiers.iter().any(|d| d.origin.is_some()) || (dossiers.is_empty() && thread.is_some()) || material.contains("\n## Last meeting with them");
    // What went in, by section, so a thin or odd prep can be traced.
    let sizes: Vec<String> = material
        .split("\n## ")
        .map(|sec| format!("{}={}", sec.lines().next().unwrap_or("").chars().take(28).collect::<String>(), sec.chars().count()))
        .collect();
    println!("[meeting-prep] {} material {} chars (cut at 18000): {}", task.description.chars().take(50).collect::<String>(), material.chars().count(), sizes.join(" | "));
    let prompt = format!("PARTICIPANTS: {}\n\n{}", if people.is_empty() { "(unknown)".to_string() } else { people.join(", ") }, clip(&material, 18_000));
    let raw = match crate::openai::generate_json(&format!("{PREP_SYSTEM}\n\n{}", crate::deliberation::NO_DASHES), &prompt, "meeting_prep") {
        Ok(r) => r,
        Err(e) => {
            log_meeting(&format!("meeting prep failed for {}: {}", task.id, e.0));
            String::new()
        }
    };
    let v: serde_json::Value = serde_json::from_str(&raw).unwrap_or(serde_json::Value::Null);
    let thin = v["thin"].as_bool().unwrap_or(raw.is_empty());
    let agenda = v["agenda"].as_str().unwrap_or("").trim().to_string();
    let agenda = match research.as_ref() {
        Some(r) => crate::prep_research::trim_to_relevant(r, task, &agenda),
        None => agenda,
    };
    let mut questions: Vec<PrepQuestion> = if thin {
        Vec::new()
    } else {
        v["questions"]
            .as_array()
            .map(|a| a.iter().filter_map(|q| q.as_str()).map(|q| PrepQuestion { question: q.trim().to_string(), answer: None }).filter(|q| !q.question.is_empty()).take(3).collect())
            .unwrap_or_default()
    };
    // Answers already given stay attached to their question.
    if let Some(p) = prior {
        for q in &mut questions {
            if let Some(old) = p.questions.iter().find(|o| o.question == q.question) {
                q.answer = old.answer.clone();
            }
        }
        for old in p.questions.iter().filter(|o| o.answer.is_some()) {
            if !questions.iter().any(|q| q.question == old.question) {
                questions.push(old.clone());
            }
        }
    }
    let is_dropped = |point: &str| dropped.iter().any(|d| d.eq_ignore_ascii_case(point.trim()));
    // What the reader typed in themselves comes first and survives a
    // rebuild; the model's points follow, minus anything dropped.
    let mut predictions: Vec<Prediction> = prior
        .map(|p| p.predictions.iter().filter(|x| x.source == READER_SOURCE && !is_dropped(&x.point)).cloned().collect())
        .unwrap_or_default();
    if !thin {
        let model: Vec<Prediction> = v["predictions"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|x| {
                        let point = x["point"].as_str()?.trim().to_string();
                        let source = x["source"].as_str().unwrap_or("").trim().to_string();
                        if point.is_empty() || source.is_empty() || is_dropped(&point) {
                            return None;
                        }
                        Some(Prediction {
                            point,
                            why: x["why"].as_str().unwrap_or("").trim().to_string(),
                            source,
                            say: x["say"].as_str().map(|s| s.trim().to_string()).filter(|s| !s.is_empty()),
                        })
                    })
                    .take(8)
                    .collect()
            })
            .unwrap_or_default();
        // Each point judged against what research found: kept only when
        // it would come up with these people for this purpose.
        let model = match research.as_ref() {
            Some(r) => {
                let pairs: Vec<(String, String)> = model.iter().map(|m| (m.point.clone(), m.why.clone())).collect();
                let keep = crate::prep_research::keep_relevant(r, task, &pairs);
                model.into_iter().enumerate().filter(|(i, _)| keep.contains(i)).map(|(_, m)| m).collect()
            }
            None => model,
        };
        for m in model {
            if !predictions.iter().any(|p| p.point.eq_ignore_ascii_case(&m.point)) {
                predictions.push(m);
            }
        }
    }
    // Only from a chat or meeting with them; the place the meeting was
    // arranged when the model gives none.
    let last_time = v["last_time"]
        .as_str()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty() && had_exchange)
        .or_else(|| dossiers.iter().find_map(crate::person_dossier::last_exchange));
    println!(
        "[meeting-prep] {} -> thin={thin}\n  agenda: {agenda}\n  last_time: {}\n  questions: {}\n  predictions:\n{}",
        task.description.chars().take(50).collect::<String>(),
        last_time.as_deref().unwrap_or("(none)"),
        questions.iter().map(|q| q.question.as_str()).collect::<Vec<_>>().join(" / "),
        predictions.iter().map(|p| format!("    - {} [source: {}]", p.point, p.source.chars().take(90).collect::<String>())).collect::<Vec<_>>().join("\n")
    );
    log_meeting(&format!(
        "meeting prep for {}: {} people, thin={thin}, {} question(s), {} prediction(s)",
        task.id,
        people.len(),
        questions.len(),
        predictions.len()
    ));
    MeetingPrep {
        task_id: task.id.clone(),
        code,
        participants: people,
        agenda,
        questions,
        predictions,
        thin,
        meeting_at: task.deadline_ts,
        updated_at: now_ms(),
        last_time,
        dropped,
    }
}

/// The reader said a predicted point will not come up: it leaves the
/// preparation now and is never predicted again. No model call.
pub fn drop_prediction(app: &AppHandle, task_id: &str, index: usize) -> Result<MeetingPrep, String> {
    let storage = app.state::<Storage>();
    let mut prep = storage.meeting_prep_for_task(task_id).ok_or_else(|| "no preparation for this meeting".to_string())?;
    if index >= prep.predictions.len() {
        return Err("no such point".into());
    }
    let gone = prep.predictions.remove(index);
    if !prep.dropped.iter().any(|d| d.eq_ignore_ascii_case(&gone.point)) {
        prep.dropped.push(gone.point);
    }
    prep.updated_at = now_ms();
    storage.save_meeting_prep(&prep);
    let _ = app.emit("meeting-prep-changed", ());
    Ok(prep)
}

/// The reader added a point of their own. It carries `READER_SOURCE`
/// so a rebuild keeps it. No model call.
pub fn add_prediction(app: &AppHandle, task_id: &str, point: &str) -> Result<MeetingPrep, String> {
    let storage = app.state::<Storage>();
    let point = point.trim();
    if point.is_empty() {
        return Err("an empty point".into());
    }
    let mut prep = storage.meeting_prep_for_task(task_id).ok_or_else(|| "no preparation for this meeting".to_string())?;
    if prep.predictions.iter().any(|p| p.point.eq_ignore_ascii_case(point)) {
        return Ok(prep);
    }
    prep.dropped.retain(|d| !d.eq_ignore_ascii_case(point));
    prep.predictions.insert(
        0,
        Prediction { point: point.to_string(), why: "You added this.".into(), source: READER_SOURCE.into(), say: None },
    );
    prep.updated_at = now_ms();
    storage.save_meeting_prep(&prep);
    let _ = app.emit("meeting-prep-changed", ());
    Ok(prep)
}

/// The preparation as text for the live prompt.
fn prep_text(p: &MeetingPrep) -> String {
    let mut out = String::new();
    out.push_str("## Prepared before the call\n");
    if !p.agenda.is_empty() {
        out.push_str(&format!("Agenda: {}\n", p.agenda));
    }
    for q in p.questions.iter().filter(|q| q.answer.is_some()) {
        out.push_str(&format!("- The reader said, to \"{}\": {}\n", q.question, q.answer.clone().unwrap_or_default()));
    }
    for x in &p.predictions {
        out.push_str(&format!("- Expected: {} ({}) [source: {}]\n", x.point, x.why, clip(&x.source, 160)));
    }
    if !p.dropped.is_empty() {
        out.push_str(&format!("- The reader says these will not come up: {}\n", p.dropped.join("; ")));
    }
    out.push('\n');
    out
}

/// The agenda plus what the reader answered, for the card and the prompt.
fn agenda_with_answers(p: &MeetingPrep) -> String {
    let mut s = p.agenda.clone();
    for q in p.questions.iter().filter_map(|q| q.answer.as_deref().map(|a| (q, a))) {
        if !q.1.trim().is_empty() {
            s.push_str(&format!(" {}", q.1.trim()));
        }
    }
    s.trim().to_string()
}

static PREP_BUSY: AtomicBool = AtomicBool::new(false);

/// Prepares every meeting to come that has no current preparation, one
/// at a time, on its own thread. Called when the Meetings view asks for
/// the upcoming meetings, so the card fills in shortly after it shows.
pub fn ensure_prep_for_upcoming(app: &AppHandle) {
    // Pre-meeting notes are a switch, off for new people.
    if !crate::user_features::pre_meeting_notes_on(&app.state::<Storage>()) || PREP_BUSY.swap(true, Ordering::SeqCst) {
        return;
    }
    let app = app.clone();
    std::thread::spawn(move || {
        let storage = app.state::<Storage>();
        let vectors = app.state::<crate::vector_store::VectorStore>();
        let stale = now_ms() - 6 * 3_600_000;
        for (task, code) in storage.upcoming_meeting_tasks() {
            let have = storage.meeting_prep_for_task(&task.id);
            if have.as_ref().map(|p| p.updated_at >= stale).unwrap_or(false) {
                continue;
            }
            let prep = build_prep(&storage, &vectors, &task, code, have.as_ref());
            storage.save_meeting_prep(&prep);
            let _ = app.emit("meeting-prep-changed", ());
        }
        PREP_BUSY.store(false, Ordering::SeqCst);
    });
}

/// A meeting's brief was just written (meeting_brief.rs): its prep is
/// rebuilt now, however fresh, so the page says what the brief found.
pub fn rebuild_prep_after_brief(app: &AppHandle, task_id: &str) {
    let app = app.clone();
    let task_id = task_id.to_string();
    std::thread::spawn(move || {
        let storage = app.state::<Storage>();
        let vectors = app.state::<crate::vector_store::VectorStore>();
        let Some(task) = storage.meeting_task(&task_id) else { return };
        let prior = storage.meeting_prep_for_task(&task_id);
        let code = prior.as_ref().and_then(|p| p.code.clone()).or_else(|| crate::storage::meeting_code_in_task(&format!("{} {}", task.description, task.source_snippet)));
        let prep = build_prep(&storage, &vectors, &task, code, prior.as_ref());
        storage.save_meeting_prep(&prep);
        let _ = app.emit("meeting-prep-changed", ());
        println!("[meeting-brief] prep rebuilt for \"{}\"", task.description.chars().take(60).collect::<String>());
    });
}

/// The preparation for the latest past calls, built and logged, never
/// saved (2026-10-16: a check that it reads any meeting the same way).
pub fn sample_past_preps(app: &AppHandle, n: usize) {
    let app = app.clone();
    std::thread::spawn(move || {
        let storage = app.state::<Storage>();
        let vectors = app.state::<crate::vector_store::VectorStore>();

        // Past calls are meeting notes, not tasks: each stands in as a
        // task (a copy of any task, its meeting fields replaced).
        let Some(template) = storage.list_tasks().into_iter().next() else { return };
        let me = crate::notch::user_first_name(&storage).to_lowercase();
        let mut done = 0;
        let mut seen: Vec<String> = Vec::new();
        let notes = storage.list_meeting_notes(40);
        println!("[meeting-prep] sample: {} meeting note(s) to choose from", notes.len());
        for note in notes {
            let mut others: Vec<String> = note.participants.iter().filter(|p| !p.trim().is_empty() && (me.is_empty() || !p.to_lowercase().contains(&me))).cloned().collect();
            // No names kept: the note's own title, when it names someone.
            if others.is_empty() {
                if let Some(t) = note.title.as_deref().map(str::trim).filter(|t| !t.is_empty() && t.split_whitespace().count() <= 4 && !t.to_lowercase().contains("meet")) {
                    others.push(t.to_string());
                }
            }
            let Some(who) = others.first().cloned() else { continue };
            if seen.contains(&who.to_lowercase()) || note.started_at > now_ms() {
                continue;
            }
            seen.push(who.to_lowercase());
            let mut t = template.clone();
            t.id = format!("sample:{}", note.id);
            t.description = format!("Call with {}", others.join(", "));
            t.contact = Some(who);
            t.deadline_ts = Some(note.started_at);
            t.source_snippet = note.title.clone().unwrap_or_default();
            println!("[meeting-prep] sample: {} on {}", t.description, note.started_at);
            let _ = build_prep(&storage, &vectors, &t, note.meeting_code.clone(), None);
            done += 1;
            if done >= n {
                break;
            }
        }
    });
}

/// The reader answered a question, or confirmed who is coming: rebuild.
pub fn revise_prep(app: &AppHandle, task_id: &str, answer: Option<(usize, String)>, participants: Option<Vec<String>>) -> Result<MeetingPrep, String> {
    let storage = app.state::<Storage>();
    let vectors = app.state::<crate::vector_store::VectorStore>();
    let task = storage.meeting_task(task_id).ok_or_else(|| "task not found".to_string())?;
    let mut prior = storage.meeting_prep_for_task(task_id).unwrap_or_else(|| MeetingPrep { task_id: task_id.to_string(), ..Default::default() });
    if let Some((i, a)) = answer {
        if let Some(q) = prior.questions.get_mut(i) {
            q.answer = Some(a);
        }
    }
    if let Some(p) = participants {
        prior.participants = p.into_iter().map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect();
    }
    storage.save_meeting_prep(&prior);
    let code = prior.code.clone().or_else(|| crate::storage::meeting_code_in_task(&format!("{} {}", task.description, task.source_snippet)));
    let prep = build_prep(&storage, &vectors, &task, code, Some(&prior));
    storage.save_meeting_prep(&prep);
    let _ = app.emit("meeting-prep-changed", ());
    Ok(prep)
}

// ---- the running summary ---------------------------------------------

const SUMMARY_SYSTEM: &str = crate::named_prompt!("meeting_helper.summary_system", "Keep a running summary of a meeting in progress. You get the summary so far and the transcript lines it does not yet cover. Return the updated summary: what has been discussed, what was asked, what was agreed or promised and by whom, what is still open. Under 180 words. Output JSON: {\"summary\": \"...\"}");

fn summarise(previous: &str, older: &[Line]) -> Option<String> {
    let text = older.iter().map(|l| format!("{}: {}", l.label(), l.text)).collect::<Vec<_>>().join("\n");
    let prompt = format!("SUMMARY SO FAR:\n{}\n\nLINES NOT YET COVERED:\n{}", if previous.is_empty() { "(none)" } else { previous }, clip(&text, 9000));
    match crate::openai::generate_json(&format!("{SUMMARY_SYSTEM}\n\n{}", crate::deliberation::NO_DASHES), &prompt, "meeting_summary") {
        Ok(raw) => serde_json::from_str::<serde_json::Value>(&raw)
            .ok()
            .and_then(|v| v["summary"].as_str().map(|s| s.trim().to_string()))
            .filter(|s| !s.is_empty()),
        Err(e) => {
            log_meeting(&format!("helper summary failed: {}", e.0));
            None
        }
    }
}

// ---- the think ---------------------------------------------------------

const SYSTEM: &str = crate::named_prompt!("meeting_helper.system", "You are Jelly, sitting silently in the reader's meeting. You see the agenda, the people, what memory holds about them and the chat the call came from (PREP), a running summary, what the memory index returned for the last thing said (RETRIEVED), the recent transcript, and the lines that are new since you last looked. 'You' is the reader; every other label is another participant. Decide whether ONE card is worth showing right now.\nWhen MODE is subtle, recall is the only kind allowed: every other kind is none.\nSilence is the default. Answer none for small talk, for anything not on the agenda unless memory has a strong source, and whenever you would be guessing.\nKinds:\n- recall: something from PREP or RETRIEVED that bears on what was just said: a promise, an earlier answer, a date, a number. Must cite at least one source fragment copied from PREP or RETRIEVED.\n- verify: another participant proposed something or asked whether something is possible. Give a verdict in the first sentence, then two or three short numbered reasons drawn from PREP or RETRIEVED. Cite them.\n- answer: the reader is being asked something and memory helps: words they could say next, one or two sentences, in the reader's own register.\n- pushback: ONLY when MODE is active: the READER just made a claim or a commitment (a date, a number, a capability) that conflicts with PREP or RETRIEVED. Say what conflicts, cite it, and offer a softer line in 'say'. Never push back on the other participants.\n- notraised: ONLY when the prompt says a nudge is allowed and lists PREDICTED POINTS: one predicted point that clearly has not come up although the talk has moved past where it belonged. Name it in the body, put the point's own text in sources.\n- none: nothing worth showing.\nRules: never invent facts; a source is a fragment copied verbatim from PREP or RETRIEVED, never from the transcript; title under 8 words; body under 2 sentences; say under 1 sentence or null; confidence is your honest 0-1 estimate that this card is worth interrupting for.\nTHE BODY MUST ADD SOMETHING THEY DO NOT ALREADY KNOW. They were in the room for the last minute, so retelling it is worth nothing: never summarise the transcript, never repeat what was just said, never open with \"they said\" or \"you discussed\". Say the thing from memory that changes what to do next, and say it in one breath. If the only thing you can write is a restatement of the conversation, the answer is none.\nThe card is read mid-sentence, in a live call, by someone who also has to keep talking. Every word that is not doing work costs them the point. Write \"say\" as the exact words to use, not a description of what to say.\nOutput JSON only: {\"kind\": \"recall|verify|answer|pushback|notraised|none\", \"title\": \"...\", \"body\": \"...\", \"say\": \"...\" or null, \"sources\": [\"...\"], \"confidence\": 0.0}");

/// `build_prompt` plus the predicted points and whether a "Not raised"
/// nudge is allowed right now.
#[allow(clippy::too_many_arguments)]
pub fn build_prompt_full(
    agenda: &str,
    participants: &[String],
    prep: &str,
    summary: &str,
    retrieved: &[String],
    recent: &[Line],
    fresh: &[Line],
    mode: Mode,
    predictions: &[Prediction],
    may_nudge: bool,
) -> String {
    let mut p = build_prompt(agenda, participants, prep, summary, retrieved, recent, fresh, mode);
    if !predictions.is_empty() {
        p.push_str("\nPREDICTED POINTS (from the preparation):\n");
        for x in predictions {
            p.push_str(&format!("- {}\n", x.point));
        }
        p.push_str(if may_nudge {
            "A notraised card is allowed now, once, for one point clearly skipped.\n"
        } else {
            "No notraised card yet.\n"
        });
    }
    p
}

#[allow(clippy::too_many_arguments)]
pub fn build_prompt(
    agenda: &str,
    participants: &[String],
    prep: &str,
    summary: &str,
    retrieved: &[String],
    recent: &[Line],
    fresh: &[Line],
    mode: Mode,
) -> String {
    let mut p = String::new();
    p.push_str(&format!("MODE: {}\n", mode.as_str()));
    p.push_str(&format!("AGENDA: {}\n", if agenda.is_empty() { "(not known)" } else { agenda }));
    p.push_str(&format!("PARTICIPANTS: {}\n\n", if participants.is_empty() { "(unknown)".to_string() } else { participants.join(", ") }));
    p.push_str("PREP (memory about the people, and the chat the call came from):\n");
    p.push_str(if prep.trim().is_empty() { "(nothing)\n" } else { prep });
    p.push_str("\n\nRUNNING SUMMARY:\n");
    p.push_str(if summary.trim().is_empty() { "(the call has just started)" } else { summary });
    p.push_str("\n\nRETRIEVED (memory for the last thing said):\n");
    if retrieved.is_empty() {
        p.push_str("(nothing)\n");
    }
    for r in retrieved {
        p.push_str(&format!("- {r}\n"));
    }
    p.push_str("\nRECENT TRANSCRIPT:\n");
    for l in recent {
        p.push_str(&format!("{}: {}\n", l.label(), l.text));
    }
    p.push_str("\nNEW SINCE YOU LAST LOOKED:\n");
    for l in fresh {
        p.push_str(&format!("{}: {}\n", l.label(), l.text));
    }
    p
}

/// The model's answer as a card, or `None` when it said none, was unsure,
/// or broke a rule (a recall or push back without a source).
pub fn parse_card(raw: &str) -> Option<Card> {
    let v: serde_json::Value = serde_json::from_str(raw).ok()?;
    let kind = v["kind"].as_str()?.trim().to_ascii_lowercase().replace([' ', '_', '-'], "");
    if !matches!(kind.as_str(), "recall" | "verify" | "answer" | "pushback" | "notraised") {
        return None;
    }
    let confidence = v["confidence"].as_f64().unwrap_or(0.0);
    if confidence < MIN_CONFIDENCE {
        return None;
    }
    let sources: Vec<String> = v["sources"]
        .as_array()
        .map(|a| a.iter().filter_map(|s| s.as_str()).map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect())
        .unwrap_or_default();
    if matches!(kind.as_str(), "recall" | "pushback" | "verify" | "notraised") && sources.is_empty() {
        return None;
    }
    let title = v["title"].as_str().unwrap_or("").trim().to_string();
    let body = v["body"].as_str().unwrap_or("").trim().to_string();
    if body.is_empty() && title.is_empty() {
        return None;
    }
    let say = v["say"].as_str().map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
    Some(Card { kind, title, body, say, sources, confidence, at: now_ms(), id: uuid::Uuid::new_v4().to_string(), streaming: false, label: String::new() })
}

const VERIFY_SYSTEM: &str = crate::named_prompt!("meeting_helper.verify_system", "You are Jelly, checking another participant's proposal against what you know about the reader's product and architecture, in the middle of their call. You get the proposal as heard, the recent transcript, and what memory returned for it (SOURCES). Give a verdict in ONE first sentence, then two or three numbered reasons, each one a fact from the SOURCES (say which), then one sentence the reader could say. If the sources do not settle it, say so in the verdict rather than guessing. Output JSON: {\"title\": \"...\", \"body\": \"verdict. 1) ... 2) ... 3) ...\", \"say\": \"...\", \"sources\": [\"...\"], \"confidence\": 0.0}");

/// The second pass a verify card gets: the reasoning model, with what
/// memory holds about the claim itself rather than about the people.
fn verify(storage: &Storage, vectors: &crate::vector_store::VectorStore, draft: &Card, recent: &[Line]) -> Option<Card> {
    let query = format!("{} {}", draft.title, draft.body);
    let sources: Vec<String> = crate::memory_search::recall_lines(storage, vectors, &query, crate::jobs::now_ms(), 8, 400, true);
    let transcript = recent.iter().rev().take(12).rev().map(|l| format!("{}: {}", l.label(), l.text)).collect::<Vec<_>>().join("\n");
    let prompt = format!(
        "PROPOSAL AS HEARD: {}\n{}\n\nRECENT TRANSCRIPT:\n{}\n\nSOURCES:\n{}",
        draft.title,
        draft.body,
        transcript,
        if sources.is_empty() { "(nothing)".to_string() } else { sources.iter().map(|s| format!("- {s}")).collect::<Vec<_>>().join("\n") }
    );
    let raw = match crate::openai::generate_json(VERIFY_SYSTEM, &prompt, "meeting_verify") {
        Ok(r) => r,
        Err(e) => {
            log_meeting(&format!("helper verify failed: {}", e.0));
            return None;
        }
    };
    let v: serde_json::Value = serde_json::from_str(&raw).ok()?;
    let body = v["body"].as_str().unwrap_or("").trim().to_string();
    if body.is_empty() {
        return None;
    }
    Some(Card {
        kind: "verify".into(),
        title: v["title"].as_str().map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).unwrap_or_else(|| draft.title.clone()),
        body,
        say: v["say"].as_str().map(|s| s.trim().to_string()).filter(|s| !s.is_empty()),
        sources: v["sources"].as_array().map(|a| a.iter().filter_map(|s| s.as_str()).map(|s| s.to_string()).collect()).unwrap_or_default(),
        confidence: v["confidence"].as_f64().unwrap_or(draft.confidence),
        at: now_ms(),
        id: uuid::Uuid::new_v4().to_string(),
        streaming: false,
        label: String::new(),
    })
}

// ---- small helpers -----------------------------------------------------

fn clip(s: &str, max: usize) -> String {
    let s = s.trim();
    if s.chars().count() <= max {
        return s.to_string();
    }
    let cut: String = s.chars().take(max.saturating_sub(1)).collect();
    format!("{cut}…")
}

fn date(ms: i64) -> String {
    chrono::DateTime::from_timestamp_millis(ms).map(|d| d.format("%-d %b").to_string()).unwrap_or_default()
}

fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

/// Every named prompt in this file, for the registry test.
#[cfg(test)]
pub(crate) fn named_prompts() -> Vec<String> {
    vec![AGENDA_SYSTEM.to_string(), PREP_SYSTEM.to_string(), SUMMARY_SYSTEM.to_string(), SYSTEM.to_string(), VERIFY_SYSTEM.to_string()]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::meeting_transcribe::Speaker;
    use crate::storage::MeetingThreadLine;

    fn line(who: Speaker, text: &str) -> Line {
        Line { speaker: who, speaker_index: None, text: text.into(), lang: None }
    }

    fn thread() -> MeetingThread {
        MeetingThread {
            conversation_id: "c1".into(),
            contact: "Pranav".into(),
            app_name: "WhatsApp".into(),
            is_group: false,
            shared_direction: "incoming".into(),
            shared_at: 1_790_000_000_000,
            lines: vec![
                MeetingThreadLine { sender: Some("Pranav".into()), direction: "incoming".into(), text: "did you see the proposal draft".into(), ts_utc: 1_789_999_000_000 },
                MeetingThreadLine { sender: None, direction: "outgoing".into(), text: "yes, the scope is too wide".into(), ts_utc: 1_789_999_500_000 },
                MeetingThreadLine { sender: Some("Pranav".into()), direction: "incoming".into(), text: "https://meet.google.com/abc-defg-hij".into(), ts_utc: 1_790_000_000_000 },
            ],
        }
    }

    #[test]
    fn a_card_needs_a_kind_a_floor_and_for_some_kinds_a_source() {
        assert!(parse_card(r#"{"kind":"none","confidence":0.9}"#).is_none());
        assert!(parse_card(r#"{"kind":"recall","title":"t","body":"b","sources":[],"confidence":0.9}"#).is_none(), "recall without a source");
        assert!(parse_card(r#"{"kind":"pushback","title":"t","body":"b","sources":[],"confidence":0.9}"#).is_none(), "push back without a source");
        assert!(parse_card(r#"{"kind":"recall","title":"t","body":"b","sources":["x"],"confidence":0.4}"#).is_none(), "under the floor");
        let c = parse_card(r#"{"kind":"answer","title":"Say this","body":"Per person today.","say":"Per person today, on purpose.","sources":[],"confidence":0.8}"#).unwrap();
        assert_eq!(c.kind, "answer");
        assert_eq!(c.say.as_deref(), Some("Per person today, on purpose."));
        let c = parse_card(r#"{"kind":"Recall","title":"t","body":"b","sources":[" a source "],"confidence":0.7}"#).unwrap();
        assert_eq!(c.sources, vec!["a source"]);
        assert!(parse_card("not json").is_none());
    }

    #[test]
    fn modes_gate_what_is_shown() {
        assert!(!Mode::Quiet.allows("recall"));
        assert!(!Mode::Quiet.allows("prep") && !Mode::Quiet.allows("answer"));
        // Subtle is memory recall and nothing else.
        assert!(Mode::Subtle.allows("recall"));
        for kind in ["verify", "answer", "prep", "pushback", "notraised"] {
            assert!(!Mode::Subtle.allows(kind), "{kind}");
        }
        for kind in ["recall", "verify", "answer", "prep", "pushback", "notraised"] {
            assert!(Mode::Active.allows(kind), "{kind}");
        }
        // Stored under the older names, they keep working.
        assert_eq!(Mode::parse("helper"), Mode::Active);
        assert_eq!(Mode::parse("pushback"), Mode::Active);
        assert_eq!(Mode::parse("subtle"), Mode::Subtle);
        assert_eq!(Mode::parse("quiet"), Mode::Quiet);
        // New users start on Subtle; someone already set up keeps Active,
        // and a stored choice is never touched.
        assert_eq!(starting_mode("", false), None);
        assert_eq!(starting_mode("", true), Some("active"));
        assert_eq!(starting_mode("subtle", true), None);
        assert_eq!(starting_mode("quiet", true), None);
        assert_eq!(Mode::parse("push back"), Mode::Active);
        assert_eq!(Mode::parse(""), Mode::Active);
        assert_eq!(Mode::parse("off"), Mode::Quiet);
    }

    #[test]
    fn thinking_waits_for_enough_new_speech() {
        assert!(!should_think(3, None), "a few words are not worth a look");
        assert!(should_think(10, None), "first look as soon as there is a sentence");
        assert!(!should_think(10, Some(Duration::from_secs(5))), "too soon");
        assert!(should_think(10, Some(Duration::from_secs(21))));
        assert!(should_think(60, Some(Duration::from_secs(5))), "a burst of speech does not wait");
    }

    #[test]
    fn the_prompt_carries_every_section_and_labels_the_reader() {
        let recent = vec![line(Speaker::Me, "we could ship in two weeks"), Line { speaker: Speaker::Others, speaker_index: Some(1), text: "really?".into(), lang: None }];
        let p = build_prompt("the deck", &["Priya".into()], "## Priya\n- promised the deck", "so far: intro", &["Adil said five weeks".into()], &recent, &recent[1..], Mode::Active);
        for s in ["MODE: active", "AGENDA: the deck", "PARTICIPANTS: Priya", "promised the deck", "RUNNING SUMMARY:\nso far: intro", "- Adil said five weeks", "You: we could ship in two weeks", "Speaker 1: really?", "NEW SINCE YOU LAST LOOKED:\nSpeaker 1: really?"] {
            assert!(p.contains(s), "missing {s:?} in:\n{p}");
        }
    }

    #[test]
    fn prep_highlights_are_the_bullet_lines() {
        let prep = "## Priya\ncontext line\n- promised the deck\n- asked about privacy\nOpen with them:\n- Send the deck (recorded 9 Sep)\n";
        assert_eq!(prep_highlights(prep), vec!["promised the deck", "asked about privacy", "Send the deck (recorded 9 Sep)"]);
    }

    /// The chat the link came from is the first thing the card shows,
    /// newest last, the link itself left out.
    #[test]
    fn the_chat_the_link_came_from_leads_the_preparation() {
        let t = thread();
        let h = thread_highlights(&t);
        assert_eq!(h, vec!["Pranav: did you see the proposal draft", "You: yes, the scope is too wide"]);
        let block = thread_block(&t);
        assert!(block.starts_with("## Recent chat with Pranav (WhatsApp), they shared the link"), "{block}");
        assert!(block.contains("You: yes, the scope is too wide"), "{block}");
        assert!(block.contains("Pranav: did you see the proposal draft"), "{block}");
    }
}

/// Phase 0 of real-time assist (2026-09-30): measurements, not features.
/// `JELLYSYNC_LIVE_TESTS=1 JELLY_ENV=staging cargo test --lib realtime_probe -- --ignored --nocapture`
/// Billed (a few cents). Times one realistic meeting moment -- two
/// questions in one breath, one answerable from memory and one only from
/// general knowledge -- through each path, and tries the web search tool.
#[cfg(test)]
mod realtime_probe {
    use std::time::Instant;

    const SYSTEM: &str = "You are Jelly, helping the reader live in a meeting. The other person just spoke. \
Answer EVERY question they asked, in the order asked, each as: a headline of at most 6 words on its own line, \
then one or two bullets of at most 15 words, then a line starting 'Say:' with words the reader can use. Use MEMORY \
when it answers a question and mark that answer '(from memory)'; otherwise answer from general knowledge and mark \
it '(general knowledge)'. No preamble, no headers.";
    const MOMENT: &str = "MEMORY:\n- 19 Sep, Slack to Kenji: \"I'll send the rollback checklist by Friday 3 Oct.\"\n\n\
TRANSCRIPT:\nYou: so that's the plan for the event log.\n\
Kenji: Two quick things. Would Postgres or Mongo be the better fit for an append-only event log at about fifty \
thousand events a day? And when did you say the rollback checklist would be ready?";

    fn base() -> String {
        crate::backend::proxy_base_public()
    }

    async fn post(path: &str, purpose: &str, body: serde_json::Value) -> reqwest::Response {
        let token = crate::backend::session_token().expect("no hosted session");
        reqwest::Client::new()
            .post(format!("{}{path}", base()))
            .bearer_auth(token)
            .header("x-jelly-purpose", purpose)
            .json(&body)
            .timeout(std::time::Duration::from_secs(90))
            .send()
            .await
            .expect("request failed")
    }

    #[test]
    #[ignore]
    fn realtime_probe() {
        if !crate::openai::prime_key_from_settings_for_tests() {
            return;
        }
        eprintln!("PROXY {}", base());
        crate::rt::block_on(async {
            for model in ["gpt-5.6-terra", "gpt-6-luna"] {
                for rep in 1..=2 {
                    // 1. Today's path: the chat route, whole reply at once.
                    let t = Instant::now();
                    let r = post("/v1/chat/completions", "realtime_probe", serde_json::json!({
                        "model": model,
                        "messages": [{"role": "system", "content": SYSTEM}, {"role": "user", "content": MOMENT}],
                    })).await;
                    let status = r.status();
                    let v: serde_json::Value = r.json().await.unwrap_or_default();
                    let text = v["choices"][0]["message"]["content"].as_str().unwrap_or("").to_string();
                    eprintln!("CHAT   {model} #{rep}: HTTP {status} total {:>5} ms, answered by {}", t.elapsed().as_millis(), v["model"]);
                    if rep == 1 {
                        eprintln!("---- answer ----\n{text}\n----------------");
                    }

                    // 2. Streamed, through the voice route (reasoning off).
                    let t = Instant::now();
                    let mut r = post("/v1/agent/think", "realtime_probe", serde_json::json!({
                        "model": model,
                        "stream": true,
                        "messages": [{"role": "system", "content": SYSTEM}, {"role": "user", "content": MOMENT}],
                    })).await;
                    let status = r.status();
                    let mut first: Option<u128> = None;
                    let mut buf = String::new();
                    let mut streamed = String::new();
                    while let Ok(Some(chunk)) = r.chunk().await {
                        buf.push_str(&String::from_utf8_lossy(&chunk));
                        while let Some(i) = buf.find('\n') {
                            let line = buf[..i].trim().to_string();
                            buf.drain(..=i);
                            let Some(data) = line.strip_prefix("data:") else { continue };
                            let Ok(j) = serde_json::from_str::<serde_json::Value>(data.trim()) else { continue };
                            if let Some(d) = j["choices"][0]["delta"]["content"].as_str() {
                                if !d.is_empty() && first.is_none() {
                                    first = Some(t.elapsed().as_millis());
                                }
                                streamed.push_str(d);
                            }
                        }
                    }
                    eprintln!("STREAM {model} #{rep}: HTTP {status} first words {:>5?} ms, total {:>5} ms, {} chars", first, t.elapsed().as_millis(), streamed.len());
                    if rep == 1 && model == "gpt-6-luna" {
                        eprintln!("---- streamed answer (reasoning off) ----\n{streamed}\n----------------");
                    }
                }
            }

            // 3. Web search, through the Responses API.
            for model in ["gpt-6-luna", "gpt-5.6-terra"] {
                let t = Instant::now();
                let r = post("/v1/responses", "realtime_probe_search", serde_json::json!({
                    "model": model,
                    "instructions": "Answer in at most three short bullets. Cite sources.",
                    "input": "What does Deepgram currently charge per minute for Nova-3 streaming transcription (pay as you go)?",
                    "tools": [{"type": "web_search"}],
                })).await;
                let status = r.status();
                let v: serde_json::Value = r.json().await.unwrap_or_default();
                let mut text = String::new();
                let mut citations = 0;
                let mut searches = 0;
                for item in v["output"].as_array().cloned().unwrap_or_default() {
                    if item["type"] == "web_search_call" {
                        searches += 1;
                    }
                    for c in item["content"].as_array().cloned().unwrap_or_default() {
                        if let Some(s) = c["text"].as_str() {
                            text.push_str(s);
                        }
                        citations += c["annotations"].as_array().map(|a| a.iter().filter(|x| x["type"] == "url_citation").count()).unwrap_or(0);
                    }
                }
                eprintln!("SEARCH {model}: HTTP {status} total {:>5} ms, {searches} search call(s), {citations} citation(s), model {}", t.elapsed().as_millis(), v["model"]);
                if !status.is_success() {
                    eprintln!("  error: {}", v["error"]["message"]);
                } else {
                    eprintln!("---- search answer ----\n{text}\n----------------");
                }
            }
        });
    }
}
