//! Decide, while the reading has already started: a decision model takes
//! the place of a written plan for which memories to read.
//!
//! Before this, Ask Jelly waited on a written plan from the fast model
//! (`ask_plan.rs`, 1.3 to 3.1 s) before any memory was read, and a typed
//! chat also waited on the flagship sorting the request (once 6.6 s).
//!
//! Now one request to Jev (TypeSafe's System One model, through the relay:
//! `typesafe.rs`) asks, in parallel on its side, typed questions over the
//! question and the last exchange:
//!   - which reads it needs: the conversation alone, memory, the web, both;
//!   - whether it continues the last exchange with no subject of its own;
//!   - which of the person's Google apps it is about;
//!   - whether it asks Jelly to do or make something;
//!   - how much thinking its answer needs, as a score over described levels;
//!   - for a typed chat, which handler takes it (an answer, or the to-do
//!     list, messages, a change to a to-do, one to-do's details).
//! Jev picks and scores; it does not write. So the cheap reads start the
//! moment the question arrives (the memory search on the question and its
//! last exchange, the standing blocks), and the written plan and the
//! flagship's sorting start beside them, speculatively. Code uses Jev's
//! answers to keep or drop each: a question with its own subject and no
//! web or Google read is answered from the reads already under way, and
//! the written plan is waited for only when its words are needed (a web
//! search, a Gmail search or a name to narrow Google by, a follow-up with
//! no subject). When Jev cannot be reached, everything goes on exactly as
//! before. The admin's `ask_decide` switch (on by default) turns this off,
//! and `JELLY_ASK_DECIDE=plan|jev` picks a path for a comparison run.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use crate::typesafe::{choice, judge, noul, score, Answer};

/// Longest a question waits for Jev before going on as before.
pub const WAIT: Duration = Duration::from_secs(3);

/// The same for the person's own AI app, which starts afresh for each
/// request: its smallest model still answers before the written plan,
/// which starts beside it on a larger one.
const APP_WAIT: Duration = Duration::from_secs(8);

/// How long this decision may take: Jev's wait, or their AI app's.
fn wait() -> Duration {
    if !crate::backend::relay_thinks() && crate::own_engine::chosen().is_some() {
        APP_WAIT
    } else {
        WAIT
    }
}

/// Memory is skipped only when Jev is this sure the conversation and
/// general knowledge answer it: reading memory costs no time here (it is
/// already under way), and an answer missing what the person said costs
/// trust (ask_plan: "when unsure, memory").
pub const DIRECT_FLOOR: f64 = 0.85;

/// A typed chat skips the flagship's sorting only when Jev is this sure it
/// is a question for an answer (not the to-do list, messages, or a change
/// to a to-do).
pub const ANSWER_FLOOR: f64 = 0.8;

/// A yes from a yes/no question.
const YES: f64 = 0.5;

/// The whole to-do list is read up front when the to-do list may be what
/// a question is about: reading it costs nothing next to a model round.
const TASKS_FLOOR: f64 = 0.3;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Path {
    /// As before: the written plan first, then the reads.
    Plan,
    /// Jev decides while the reads run.
    Jev,
}

/// Which path this run takes: `JELLY_ASK_DECIDE` for a comparison run,
/// else the admin's switch.
pub fn path(storage: &crate::storage::Storage) -> Path {
    if let Some(p) = forced() {
        return p;
    }
    match std::env::var("JELLY_ASK_DECIDE").ok().as_deref().map(str::trim) {
        Some("plan") => Path::Plan,
        Some("jev") => Path::Jev,
        // With no session the person's own AI makes the same judgements
        // (typesafe.rs `judge_own`); with nothing to think, the written
        // plan decides, without a doomed attempt first.
        _ if !crate::backend::relay_thinks() && !crate::typesafe::own_can_judge() => Path::Plan,
        _ if crate::features::enabled(storage, "ask_decide") => Path::Jev,
        _ => Path::Plan,
    }
}

static FORCED: std::sync::Mutex<Option<Path>> = std::sync::Mutex::new(None);

fn forced() -> Option<Path> {
    *FORCED.lock().unwrap()
}

/// The eval runs both paths in one process.
#[cfg(test)]
pub fn force(p: Option<Path>) {
    *FORCED.lock().unwrap() = p;
}

/// The reads Jev may choose, as `ask_plan` names its routes.
pub const READS: &[(&str, &str)] = &[
    (
        "conversation",
        "What was already said in last_exchange, or general knowledge, fully answers it, and nothing about the user's own life, work, people, plans or past is needed: rephrasing or explaining the last answer, making it shorter, translating it, defining a general term, arithmetic, a general how-to, a greeting or thanks.",
    ),
    (
        "memory",
        "It needs something about the user: a person in their life, what was said, promised, decided or sent, their work, product, projects, meetings, mail, tasks, dates, preferences, or what they saw or did.",
    ),
    (
        "web",
        "It needs facts about the outside world that may be recent or specific (a company, product, service, price, release, news, documentation) and nothing about the user.",
    ),
    (
        "memory_web",
        "It needs both: the user's own memory and facts from the public web, such as comparing an outside product with their own work, or the public background of someone they are dealing with.",
    ),
];

/// The handlers a typed chat may go to (`deliberation::INTENT_INSTRUCTIONS`).
pub const HANDLERS: &[(&str, &str)] = &[
    (
        "answer",
        "Anything Jelly answers in words: a question about what the user saw, did, said, read or worked on, their mail, calendar, contacts or documents, a person, advice, a plan or a view on something; a request to write, draft, make, book or send something; small talk, thanks or a question about Jelly itself.",
    ),
    ("tasks", "A question about their to-do list itself: what they owe or have pending, deadlines, who they are waiting on, what is open from an app or with a person."),
    ("messages", "A question about the latest chat messages themselves: what people sent them, any new messages or texts, from an app."),
    ("action", "Telling Jelly to change one of its own to-dos: mark one done, snooze it, add a new to-do, or stop showing mail from a sender."),
    ("task_detail", "A question about one specific to-do already on their list: its details, where it came from, who it is with, when it is due."),
    ("noise", "A fragment or stray words with no askable meaning, not addressed to Jelly."),
];

/// The thinking levels, lowest first, each a situation (Jev's Score reads
/// each level on its own, without its number).
pub const THINKING: &[&str] = &[
    "The answer can be written straight away from what is read: a greeting or thanks, one fact looked up, a list of items, who someone is, what was said, or a rewording of the last answer.",
    "The answer gathers and summarises several things that were read, or drafts a short message, with little to weigh.",
    "The answer weighs several things against each other: advice, a plan, a comparison, a judgement on what matters most, or a careful piece of writing.",
    "The answer needs careful step-by-step reasoning to be right: arithmetic over several numbers, dates or durations to work out, a tricky trade-off with many parts, or a long piece of writing that must hold together.",
];

/// The effort each thinking level is answered with.
pub const EFFORTS: [&str; 4] = ["none", "low", "medium", "high"];

/// The Google reads Jev may name, as `ask_plan::GOOGLE_READS`.
const GOOGLE: &[(&str, &str)] = &[
    ("mail", "Is `question` about the user's email: something particular someone wrote, sent or asked them by mail, a certain email, thread, invoice or invite, or their recent mail?"),
    ("mail_attention", "Does `question` ask which of the user's emails need their attention, are important, or need a reply?"),
    ("calendar", "Is `question` about the user's calendar: their meetings, events or schedule, past or coming?"),
    ("contacts", "Is `question` about a particular person the user deals with: who they are, how to reach them, or what is between them?"),
    ("drive", "Is `question` about one of the user's own documents, sheets, slides or files?"),
];

#[derive(Debug, Clone)]
pub struct Decision {
    /// Probability per read (`READS`).
    pub reads: BTreeMap<String, f64>,
    /// It continues the last exchange and names no subject of its own.
    pub follow_on: f64,
    /// The Google reads Jev picked (when Google is connected).
    pub google: Vec<String>,
    /// It asks Jelly to do or make something.
    pub acts: f64,
    /// 0 to 3 over `THINKING`.
    pub thinking: f64,
    /// Probability per handler (`HANDLERS`), for a typed chat.
    pub handlers: BTreeMap<String, f64>,
    pub ms: u128,
}

impl Decision {
    fn p(map: &BTreeMap<String, f64>, k: &str) -> f64 {
        map.get(k).copied().unwrap_or(0.0)
    }
    /// Memory is read unless Jev is sure the conversation answers it.
    pub fn reads_memory(&self) -> bool {
        Self::p(&self.reads, "conversation") < DIRECT_FLOOR
    }
    pub fn wants_web(&self) -> bool {
        Self::p(&self.reads, "web") + Self::p(&self.reads, "memory_web") >= YES
    }
    pub fn is_follow_on(&self) -> bool {
        self.follow_on >= YES
    }
    pub fn acts(&self) -> bool {
        self.acts >= YES
    }
    /// Whether the written plan's words are needed: a web search, a read of
    /// their Google apps (a Gmail search, a name to narrow by), or a search
    /// for a follow-up whose own words name nothing.
    pub fn needs_plan(&self) -> bool {
        self.wants_web() || self.google_needs_words() || (self.is_follow_on() && self.reads_memory())
    }
    /// Whether a Google read Jev picked needs the plan's words: a name or a
    /// search. The calendar is read around the question and the mail that
    /// needs attention whole, so neither waits on the plan (2026-11-26
    /// timing run: meeting questions waited 2 to 3 s for words they never
    /// used).
    pub fn google_needs_words(&self) -> bool {
        if !crate::commands::first_words_on() {
            return !self.google.is_empty();
        }
        self.google.iter().any(|g| !matches!(g.as_str(), "calendar" | "mail_attention"))
    }
    /// The answer's thinking setting: the level Jev scored, rounded. A
    /// question that asks Jelly to act keeps today's setting, because the
    /// flagship takes no thinking with its tools (openai.rs, 2026-10-16).
    pub fn effort(&self) -> Option<&'static str> {
        if self.acts() {
            return None;
        }
        let level = self.thinking.round().clamp(0.0, 3.0) as usize;
        (level > 0).then_some(EFFORTS[level])
    }
    /// The handler a typed chat goes to without waiting for the sorting:
    /// "answer" (noise is answered too when typed), when Jev is sure.
    pub fn answers_in_words(&self) -> bool {
        Self::p(&self.handlers, "answer") + Self::p(&self.handlers, "noise") >= ANSWER_FLOOR
    }
    /// It is about the to-do list itself: the whole list is read with the
    /// rest, not fetched by the answer in a round of its own (2026-11-26).
    pub fn about_tasks(&self) -> bool {
        self.handler_name() == "tasks" || Self::p(&self.handlers, "tasks") >= TASKS_FLOOR
    }
    pub fn read_name(&self) -> &str {
        self.reads.iter().max_by(|a, b| a.1.partial_cmp(b.1).unwrap_or(std::cmp::Ordering::Equal)).map(|(k, _)| k.as_str()).unwrap_or("")
    }
    pub fn handler_name(&self) -> &str {
        self.handlers.iter().max_by(|a, b| a.1.partial_cmp(b.1).unwrap_or(std::cmp::Ordering::Equal)).map(|(k, _)| k.as_str()).unwrap_or("")
    }
}

/// The questions, built once: their wording never changes between calls.
pub fn questions(google_connected: bool) -> BTreeMap<String, crate::typesafe::Question> {
    let mut q = BTreeMap::new();
    q.insert(
        "reads".to_string(),
        choice(
            "Smart Jelly is the user's personal assistant with a memory of their life (what they saw on screen, their chats, mail, meetings, documents, people and tasks), and it can also search the public web. What must Jelly read before it answers `question`? A `question` with no subject of its own continues `last_exchange`: judge it by what that exchange was about. When unsure whether the user's own memory matters, it does.",
            READS,
        ),
    );
    q.insert(
        "follow_on".to_string(),
        noul("Does `question` continue `last_exchange` without naming its own subject, so that its words alone would not say what it is about (for example \"why?\", \"make it shorter\", \"and the price?\", \"what did he say then?\", \"explain that simply\")?"),
    );
    q.insert(
        "acts".to_string(),
        noul("Does `question` ask Jelly to do or make something rather than answer: send, draft or write an email or message, book or change a meeting, make a document, deck or sheet, add or change a to-do, or hand a job to an agent?"),
    );
    q.insert(
        "thinking".to_string(),
        score("How much careful thinking does a good answer to `question` need, once what it needs has been read?", THINKING),
    );
    q.insert(
        "handler".to_string(),
        choice("Which part of Smart Jelly should take `question`, a message the user typed to it?", HANDLERS),
    );
    if google_connected {
        for (k, text) in GOOGLE {
            q.insert(format!("google_{k}"), noul(text));
        }
    }
    q
}

/// The state Jev reads: the question, the exchange before it, and nothing
/// else (Jev's docs: unrelated content acts as a distractor).
pub fn state(question: &str, last_exchange: &str, google_connected: bool) -> serde_json::Value {
    serde_json::json!({
        "question": question,
        "last_exchange": if last_exchange.trim().is_empty() { "(none: this is the first message)" } else { last_exchange.trim() },
        "google_connected": google_connected,
    })
}

/// Jev's answers as a decision; `None` when one is missing or malformed.
pub fn read(answers: &BTreeMap<String, Answer>, google_connected: bool, ms: u128) -> Option<Decision> {
    let probs = |k: &str| match answers.get(k) {
        Some(Answer::Choice { probabilities, .. }) => Some(probabilities.clone()),
        _ => None,
    };
    let yes = |k: &str| match answers.get(k) {
        Some(Answer::Noul { noul }) => Some(*noul),
        _ => None,
    };
    let thinking = match answers.get("thinking") {
        Some(Answer::Score { score, .. }) => *score,
        _ => return None,
    };
    let google = if google_connected {
        GOOGLE.iter().filter(|(k, _)| yes(&format!("google_{k}")).is_some_and(|p| p >= YES)).map(|(k, _)| k.to_string()).collect()
    } else {
        Vec::new()
    };
    Some(Decision { reads: probs("reads")?, follow_on: yes("follow_on")?, google, acts: yes("acts")?, thinking, handlers: probs("handler")?, ms })
}

/// One Jev request, at most `WAIT` long. `None` when it fails or is slow:
/// the caller then goes on as before.
pub fn decide(question: &str, last_exchange: &str, google_connected: bool) -> Option<Decision> {
    let started = Instant::now();
    let st = state(question, last_exchange, google_connected);
    let qs = questions(google_connected);
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(judge(&st, &qs, "ask_decide"));
    });
    let wait = wait();
    let out = match rx.recv_timeout(wait) {
        Ok(Ok(answers)) => read(&answers, google_connected, started.elapsed().as_millis()),
        Ok(Err(e)) => {
            println!("[ask-decide] Jev failed: {}", e.0);
            None
        }
        Err(_) => {
            println!("[ask-decide] no decision within {} s; going on as before", wait.as_secs());
            None
        }
    };
    let said = match &out {
        Some(d) => format!(
            "[ask-decide] decided in {} ms: reads {} (memory {}), follow-on {:.2}, google {:?}, acts {:.2}, thinking {:.2} ({}), handler {}",
            d.ms,
            d.read_name(),
            d.reads_memory(),
            d.follow_on,
            d.google,
            d.acts,
            d.thinking,
            d.effort().unwrap_or("none"),
            d.handler_name()
        ),
        None => format!("[ask-decide] none after {} ms", started.elapsed().as_millis()),
    };
    println!("{said}");
    crate::db_lock::note_timing(&said);
    out
}

// ---- one decision, two readers --------------------------------------------------------

/// A typed chat's question is answered early on one thread while another
/// decides who takes it (`commands::send_chat`). Both read the one
/// decision: the answer publishes it here, the sorting waits on it.
type Slot = std::sync::Arc<(std::sync::Mutex<Option<Option<Decision>>>, std::sync::Condvar)>;

static SLOTS: std::sync::Mutex<Vec<(String, String, Slot, Instant)>> = std::sync::Mutex::new(Vec::new());

fn slot(chat: &str, question: &str) -> Slot {
    let mut all = SLOTS.lock().unwrap();
    all.retain(|(_, _, _, at)| at.elapsed() < Duration::from_secs(120));
    if let Some((_, _, s, _)) = all.iter().find(|(c, q, _, _)| c == chat && q == question.trim()) {
        return s.clone();
    }
    let s: Slot = Default::default();
    all.push((chat.to_string(), question.trim().to_string(), s.clone(), Instant::now()));
    s
}

/// The decision for this chat's question, as soon as it is made (or that
/// none will be).
pub fn publish(chat: &str, question: &str, d: Option<Decision>) {
    let s = slot(chat, question);
    *s.0.lock().unwrap() = Some(d);
    s.1.notify_all();
}

/// Waits up to `wait` for the decision on this chat's question.
pub fn wait_for(chat: &str, question: &str, wait: Duration) -> Option<Decision> {
    let s = slot(chat, question);
    let guard = s.0.lock().unwrap();
    let (guard, _) = s.1.wait_timeout_while(guard, wait, |v| v.is_none()).unwrap();
    guard.clone().flatten()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn choice_answer(p: &[(&str, f64)]) -> Answer {
        let probabilities: BTreeMap<String, f64> = p.iter().map(|(k, v)| (k.to_string(), *v)).collect();
        let choice = probabilities.iter().max_by(|a, b| a.1.partial_cmp(b.1).unwrap()).unwrap().0.clone();
        Answer::Choice { choice, probabilities, confidence: 0.8 }
    }

    fn answers(reads: &[(&str, f64)], follow_on: f64, acts: f64, thinking: f64, handler: &[(&str, f64)]) -> BTreeMap<String, Answer> {
        let mut a = BTreeMap::new();
        a.insert("reads".into(), choice_answer(reads));
        a.insert("follow_on".into(), Answer::Noul { noul: follow_on });
        a.insert("acts".into(), Answer::Noul { noul: acts });
        a.insert("thinking".into(), Answer::Score { score: thinking, probabilities: BTreeMap::new(), confidence: 0.7 });
        a.insert("handler".into(), choice_answer(handler));
        a
    }

    #[test]
    fn every_question_validates_and_the_wording_is_plain() {
        for connected in [false, true] {
            let qs = questions(connected);
            assert_eq!(qs.len(), if connected { 5 + GOOGLE.len() } else { 5 });
            let text = serde_json::to_string(&qs).unwrap();
            assert!(!text.contains('\u{2014}') && !text.contains('\u{2013}'), "no dashes in what the model reads");
        }
        // The questions are the same bytes every call (nothing in them
        // changes per question), so the relay sees one shape.
        assert_eq!(serde_json::to_string(&questions(true)).unwrap(), serde_json::to_string(&questions(true)).unwrap());
        assert_eq!(THINKING.len(), EFFORTS.len());
    }

    #[test]
    fn a_question_with_its_own_subject_needs_no_plan_and_reads_memory() {
        let a = answers(&[("conversation", 0.05), ("memory", 0.9), ("web", 0.03), ("memory_web", 0.02)], 0.1, 0.05, 0.3, &[("answer", 0.9), ("tasks", 0.05), ("messages", 0.02), ("action", 0.01), ("task_detail", 0.01), ("noise", 0.01)]);
        let d = read(&a, false, 120).unwrap();
        assert!(d.reads_memory() && !d.wants_web() && !d.needs_plan());
        assert_eq!(d.effort(), None, "a lookup thinks as today");
        assert!(d.answers_in_words());
        assert_eq!(d.read_name(), "memory");
    }

    #[test]
    fn memory_is_skipped_only_when_jev_is_sure() {
        let unsure = answers(&[("conversation", 0.7), ("memory", 0.3), ("web", 0.0), ("memory_web", 0.0)], 0.9, 0.0, 0.0, &[("answer", 1.0), ("tasks", 0.0), ("messages", 0.0), ("action", 0.0), ("task_detail", 0.0), ("noise", 0.0)]);
        assert!(read(&unsure, false, 1).unwrap().reads_memory());
        let sure = answers(&[("conversation", 0.95), ("memory", 0.05), ("web", 0.0), ("memory_web", 0.0)], 0.9, 0.0, 0.0, &[("answer", 1.0), ("tasks", 0.0), ("messages", 0.0), ("action", 0.0), ("task_detail", 0.0), ("noise", 0.0)]);
        let d = read(&sure, false, 1).unwrap();
        assert!(!d.reads_memory());
        assert!(!d.needs_plan(), "a follow-on answered from the conversation needs no search words");
    }

    #[test]
    fn the_plan_is_waited_for_when_its_words_are_needed() {
        let web = answers(&[("conversation", 0.0), ("memory", 0.3), ("web", 0.1), ("memory_web", 0.6)], 0.0, 0.0, 2.2, &[("answer", 1.0), ("tasks", 0.0), ("messages", 0.0), ("action", 0.0), ("task_detail", 0.0), ("noise", 0.0)]);
        let d = read(&web, false, 1).unwrap();
        assert!(d.wants_web() && d.needs_plan());
        assert_eq!(d.effort(), Some("medium"));
        let follow = answers(&[("conversation", 0.2), ("memory", 0.8), ("web", 0.0), ("memory_web", 0.0)], 0.8, 0.0, 0.0, &[("answer", 1.0), ("tasks", 0.0), ("messages", 0.0), ("action", 0.0), ("task_detail", 0.0), ("noise", 0.0)]);
        assert!(read(&follow, false, 1).unwrap().needs_plan());
        let mut mail = answers(&[("conversation", 0.0), ("memory", 1.0), ("web", 0.0), ("memory_web", 0.0)], 0.0, 0.0, 0.0, &[("answer", 1.0), ("tasks", 0.0), ("messages", 0.0), ("action", 0.0), ("task_detail", 0.0), ("noise", 0.0)]);
        mail.insert("google_mail".into(), Answer::Noul { noul: 0.9 });
        for (k, _) in GOOGLE.iter().skip(1) {
            mail.insert(format!("google_{k}"), Answer::Noul { noul: 0.1 });
        }
        let d = read(&mail, true, 1).unwrap();
        assert_eq!(d.google, vec!["mail"]);
        assert!(d.needs_plan());
        assert!(read(&mail, false, 1).unwrap().google.is_empty(), "no Google reads when it is not connected");
    }

    #[test]
    fn the_calendar_and_mail_needing_attention_wait_on_no_plan() {
        let mut a = answers(&[("conversation", 0.0), ("memory", 1.0), ("web", 0.0), ("memory_web", 0.0)], 0.0, 0.0, 0.0, &[("answer", 0.4), ("tasks", 0.6), ("messages", 0.0), ("action", 0.0), ("task_detail", 0.0), ("noise", 0.0)]);
        for (k, _) in GOOGLE.iter() {
            a.insert(format!("google_{k}"), Answer::Noul { noul: if *k == "calendar" || *k == "mail_attention" { 0.9 } else { 0.1 } });
        }
        let d = read(&a, true, 1).unwrap();
        assert_eq!(d.google, vec!["mail_attention", "calendar"]);
        assert!(!d.needs_plan(), "neither read takes the plan's words");
        assert!(d.about_tasks(), "the whole to-do list is read up front");
    }

    #[test]
    fn thinking_follows_the_score_and_an_action_keeps_todays_setting() {
        for (score, want) in [(0.2, None), (0.7, Some("low")), (1.6, Some("medium")), (2.8, Some("high"))] {
            let a = answers(&[("conversation", 0.0), ("memory", 1.0), ("web", 0.0), ("memory_web", 0.0)], 0.0, 0.1, score, &[("answer", 1.0), ("tasks", 0.0), ("messages", 0.0), ("action", 0.0), ("task_detail", 0.0), ("noise", 0.0)]);
            assert_eq!(read(&a, false, 1).unwrap().effort(), want, "{score}");
        }
        let acting = answers(&[("conversation", 0.0), ("memory", 1.0), ("web", 0.0), ("memory_web", 0.0)], 0.0, 0.9, 2.8, &[("answer", 1.0), ("tasks", 0.0), ("messages", 0.0), ("action", 0.0), ("task_detail", 0.0), ("noise", 0.0)]);
        assert_eq!(read(&acting, false, 1).unwrap().effort(), None);
    }

    #[test]
    fn a_to_do_question_waits_for_the_sorting() {
        let a = answers(&[("conversation", 0.0), ("memory", 1.0), ("web", 0.0), ("memory_web", 0.0)], 0.0, 0.0, 0.0, &[("answer", 0.3), ("tasks", 0.65), ("messages", 0.05), ("action", 0.0), ("task_detail", 0.0), ("noise", 0.0)]);
        let d = read(&a, false, 1).unwrap();
        assert!(!d.answers_in_words());
        assert_eq!(d.handler_name(), "tasks");
        let mut missing = a.clone();
        missing.remove("thinking");
        assert!(read(&missing, false, 1).is_none(), "a missing answer is no decision");
    }

    #[test]
    fn the_sorting_reads_the_decision_the_answer_published() {
        let a = answers(&[("conversation", 0.0), ("memory", 1.0), ("web", 0.0), ("memory_web", 0.0)], 0.0, 0.0, 0.0, &[("answer", 1.0), ("tasks", 0.0), ("messages", 0.0), ("action", 0.0), ("task_detail", 0.0), ("noise", 0.0)]);
        let d = read(&a, false, 5).unwrap();
        let waiter = std::thread::spawn(|| wait_for("chat-t", " what is up ", Duration::from_secs(5)));
        std::thread::sleep(Duration::from_millis(30));
        publish("chat-t", "what is up", Some(d));
        assert!(waiter.join().unwrap().is_some_and(|d| d.answers_in_words()));
        publish("chat-n", "q", None);
        assert!(wait_for("chat-n", "q", Duration::from_millis(10)).is_none());
        assert!(wait_for("chat-none", "q", Duration::from_millis(10)).is_none(), "nothing published: none after the wait");
    }
}
