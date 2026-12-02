//! What the briefing says, decided before a model says it.
//!
//! The briefing used to hand a model a fixed list -- overdue, due soon,
//! replies, five "noticed" statuses -- and the model chose. It could not
//! know that a status was already done, and it could not tell the
//! reader's own half-filled web form from a person waiting on them; on
//! 2026-09-27 it read out two finished tasks and two browser forms.
//!
//! Now the deciding is done here, deterministically, from what the app
//! already knows about the reader: what they finish, dismiss, snooze and
//! reopen; how fast they usually answer someone; who they deal with most;
//! what they said to ignore or watch; what the briefing already said and
//! whether anything came of it. Every candidate is gathered, some are
//! suppressed (and the reason kept, so a probe can show it), the rest
//! are scored with each term named, and the top few are rendered as
//! lines that carry their WHY. The model's whole job is to say those
//! lines well. No model call happens in here.

use std::collections::{HashMap, HashSet};

use crate::storage::{Storage, Task};
use crate::tasks::{content_words, overlap};

const DAY: i64 = 86_400_000;
const HOUR: i64 = 3_600_000;
/// How many lines the briefing gets.
const MAX_ITEMS: usize = 4;
/// At most this many lines about one person.
const PER_PERSON: usize = 2;
/// A status is briefed only inside this window of being seen.
const STATUS_MAX_AGE: i64 = 5 * DAY;
/// Score floors: a task needs less to make the cut than a thing Jelly
/// merely noticed, which is not on the list and might be wrong.
const FLOOR_TASK: f64 = 25.0;
const FLOOR_MAIL: f64 = 40.0;
const FLOOR_STATUS: f64 = 50.0;
/// Two texts about the same person that share this much are one thing.
const SAME_THING: f64 = 0.5;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Slot {
    Morning,
    Afternoon,
    Evening,
}

impl Slot {
    pub fn from_hour(hour: u32) -> Slot {
        match hour {
            5..=11 => Slot::Morning,
            12..=16 => Slot::Afternoon,
            _ => Slot::Evening,
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Slot::Morning => "morning",
            Slot::Afternoon => "afternoon",
            Slot::Evening => "evening",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum ItemKind {
    Task,
    Reply,
    Meeting,
    Status,
    Mail,
}

impl ItemKind {
    fn label(self) -> &'static str {
        match self {
            ItemKind::Task => "TASK",
            ItemKind::Reply => "REPLY",
            ItemKind::Meeting => "MEETING",
            ItemKind::Status => "SPOTTED (not on your list)",
            ItemKind::Mail => "MAIL",
        }
    }
    fn key_prefix(self) -> &'static str {
        match self {
            ItemKind::Task | ItemKind::Reply | ItemKind::Meeting => "task",
            ItemKind::Status => "status",
            ItemKind::Mail => "mail",
        }
    }
}

/// Why an item scored what it did -- rendered into the WHY the model reads.
#[derive(Clone, Debug, PartialEq, serde::Serialize)]
pub enum Reason {
    OverdueDays(i64),
    DueWithinHours(i64),
    MeetingInHours { hours: i64, prep_thin: bool },
    WaitingDays(i64),
    UsuallyAnswerWithinHours(i64),
    PendingDays(i64),
    PersonMatters,
    OpenWithPerson(i64),
    ActRatePct(i64),
    LooksUnwanted,
    Emphasized,
    SlotFit,
    RepeatedNoAction(i64),
    LowConfidence,
    NotOnList,
}

impl Reason {
    fn phrase(&self) -> String {
        match self {
            Reason::OverdueDays(0) => "overdue since earlier today".into(),
            Reason::OverdueDays(d) => format!("overdue by {d} day{}", if *d == 1 { "" } else { "s" }),
            Reason::DueWithinHours(h) if *h <= 1 => "due within the hour".into(),
            Reason::DueWithinHours(h) => format!("due within {h} hours"),
            Reason::MeetingInHours { hours, prep_thin } => {
                let when = if *hours <= 1 { "meeting within the hour".to_string() } else { format!("meeting in {hours} hours") };
                if *prep_thin { format!("{when}; prep is thin") } else { when }
            }
            Reason::WaitingDays(0) => "waiting since today".into(),
            Reason::WaitingDays(d) => format!("waiting {d} day{}", if *d == 1 { "" } else { "s" }),
            Reason::UsuallyAnswerWithinHours(h) if *h <= 1 => "you usually answer them within the hour".into(),
            Reason::UsuallyAnswerWithinHours(h) => format!("you usually answer them within {h} hours"),
            Reason::PendingDays(d) => format!("pending for {} weeks", (*d / 7).max(1)),
            Reason::PersonMatters => "someone you deal with a lot".into(),
            Reason::OpenWithPerson(n) => format!("{n} open things with them"),
            Reason::ActRatePct(p) => format!("you usually act on this kind ({p}%)"),
            Reason::LooksUnwanted => "like things you dismissed before".into(),
            Reason::Emphasized => "you asked to be reminded about this".into(),
            Reason::SlotFit => "fits this time of day".into(),
            Reason::RepeatedNoAction(n) => format!("briefed {n}x before without action"),
            Reason::LowConfidence => "possibly a task".into(),
            Reason::NotOnList => "not on your list".into(),
        }
    }
}

/// Why an item was kept out -- never shown, always kept for the probe.
#[derive(Clone, Debug, PartialEq, serde::Serialize)]
pub enum Suppression {
    DuplicatesOpenTask(String),
    ClosedTaskSimilar(String),
    ClosedAfterStatus(String),
    Settled,
    ScreenBorn,
    Ignored,
    Expired,
    PromotedToTask(String),
}

#[derive(Clone, Debug)]
pub struct Candidate {
    pub kind: ItemKind,
    pub key: String,
    pub task_id: Option<String>,
    pub person_id: Option<String>,
    pub who: Option<String>,
    pub what: String,
    pub app: Option<String>,
    /// When it was recorded or last seen.
    pub seen_at: i64,
    pub deadline_ts: Option<i64>,
    pub deadline_label: Option<String>,
    pub confidence_low: bool,
    pub status_since: Option<i64>,
    pub origin: Option<String>,
    pub status_kind: Option<String>,
    pub status_until: Option<i64>,
    pub prep_thin: bool,
    /// When the task last moved (`updated_at`), for "pending for weeks".
    pub last_moved: i64,
    pub score: f64,
    pub reasons: Vec<Reason>,
    pub suppressed: Option<Suppression>,
}

impl Candidate {
    fn person_key(&self) -> String {
        self.person_id.clone().or_else(|| self.who.as_ref().map(|w| w.to_lowercase())).unwrap_or_else(|| self.key.clone())
    }
}

/// What the scorer knows about the reader, computed once per briefing.
pub struct ScoreContext {
    /// (kind, source_app) -> smoothed act rate; "" app = per kind.
    pub act_rates: HashMap<(String, String), f64>,
    pub unwanted: Vec<(String, Option<String>)>,
    /// person_id -> activation 0..1.
    pub activation: HashMap<String, f64>,
    pub emphasize: Vec<String>,
    pub ignore: Vec<String>,
    /// item_key -> (times briefed, times acted) over the last week.
    pub history: HashMap<String, (i64, i64)>,
}

pub struct Report {
    pub slot: Slot,
    pub open_count: usize,
    pub selected: Vec<Candidate>,
    pub pool: Vec<Candidate>,
    pub text: String,
}

// ---------------------------------------------------------------- gather

pub fn gather(storage: &Storage, now: i64) -> Vec<Candidate> {
    let mut out: Vec<Candidate> = Vec::new();
    let meta: HashMap<String, (Option<String>, i64)> =
        storage.open_task_meta().into_iter().map(|(id, pid, at)| (id, (pid, at))).collect();

    // Tasks, plus snoozed ones whose snooze has run out.
    let meetings: HashMap<String, Option<String>> = storage.upcoming_meeting_tasks().into_iter().map(|(t, code)| (t.id, code)).collect();
    for t in storage.list_tasks() {
        let live = t.status == "open" || (t.status == "snoozed" && t.snoozed_until.is_some_and(|u| u <= now));
        if !live {
            continue;
        }
        let (person_id, last_moved) = meta.get(&t.id).cloned().unwrap_or((None, t.created_at));
        let person_id = person_id.or_else(|| t.contact.as_deref().and_then(|c| storage.find_person_by_name(c)));
        let kind = if meetings.contains_key(&t.id) {
            ItemKind::Meeting
        } else if t.kind == "reply" || t.kind == "followup" || t.also_needs_reply {
            ItemKind::Reply
        } else {
            ItemKind::Task
        };
        let prep_thin = kind == ItemKind::Meeting && storage.meeting_prep_for_task(&t.id).map(|p| p.thin).unwrap_or(true);
        out.push(Candidate {
            kind,
            key: format!("task:{}", t.id),
            task_id: Some(t.id.clone()),
            person_id,
            who: t.contact.clone(),
            what: t.description.clone(),
            app: Some(t.source_site.clone().unwrap_or_else(|| t.source_app_name.clone())),
            seen_at: t.created_at,
            deadline_ts: t.deadline_ts,
            deadline_label: t.deadline_label.clone(),
            confidence_low: t.confidence == "low",
            status_since: None,
            origin: None,
            status_kind: None,
            status_until: None,
            prep_thin,
            last_moved,
            score: 0.0,
            reasons: Vec::new(),
            suppressed: None,
        });
    }

    // Things Jelly noticed that ask something of the reader.
    for s in storage.briefable_statuses(now, STATUS_MAX_AGE) {
        out.push(Candidate {
            kind: ItemKind::Status,
            key: format!("status:{}|{}", s.name.to_lowercase(), s.kind),
            task_id: None,
            person_id: s.person_id.clone(),
            who: Some(s.name.clone()),
            what: s.status.clone(),
            app: s.source_app.clone(),
            seen_at: s.updated_at,
            deadline_ts: s.status_until,
            deadline_label: None,
            confidence_low: false,
            status_since: s.status_since.or(Some(s.updated_at)),
            origin: s.origin.clone(),
            status_kind: s.status_kind.clone(),
            status_until: s.status_until,
            prep_thin: false,
            last_moved: s.updated_at,
            score: 0.0,
            reasons: Vec::new(),
            suppressed: None,
        });
    }

    // Mail a person sent that has waited, or that the reader asked to be
    // reminded of.
    for m in storage.list_mail_items(&["remind_pending", "pending", "seen"]) {
        if !m.from_person {
            continue;
        }
        let due_reminder = m.state == "remind_pending" && m.remind_at.is_some_and(|r| r <= now + DAY);
        let waited = m.state != "remind_pending" && m.created_at < now - 2 * DAY;
        if !due_reminder && !waited {
            continue;
        }
        out.push(Candidate {
            kind: ItemKind::Mail,
            key: format!("mail:{}", m.id),
            task_id: None,
            person_id: storage.find_person_by_name(&m.sender),
            who: Some(m.sender.clone()),
            what: m.summary.clone(),
            app: Some(m.app_name.clone()),
            seen_at: m.created_at,
            deadline_ts: if due_reminder { m.remind_at } else { None },
            deadline_label: None,
            confidence_low: false,
            status_since: None,
            origin: None,
            status_kind: None,
            status_until: None,
            prep_thin: false,
            last_moved: m.created_at,
            score: 0.0,
            reasons: Vec::new(),
            suppressed: if m.promoted_task_id.is_some() { m.promoted_task_id.clone().map(Suppression::PromotedToTask) } else { None },
        });
    }
    out
}

// -------------------------------------------------------------- suppress

fn same_person(a: &Candidate, b_person: Option<&str>, b_contact: Option<&str>, b_name: Option<&str>) -> bool {
    if let (Some(x), Some(y)) = (a.person_id.as_deref(), b_person) {
        if x == y {
            return true;
        }
    }
    let who = a.who.as_deref().map(str::to_lowercase);
    let Some(who) = who else { return false };
    let who = who.trim();
    [b_contact, b_name].into_iter().flatten().any(|n| {
        let n = n.trim().to_lowercase();
        !n.is_empty() && (n == who || (n.len() > 2 && (who.contains(&n) || n.contains(who))))
    })
}

fn similar(a: &str, b: &str) -> bool {
    let (x, y) = (content_words(a), content_words(b));
    if x.is_empty() || y.is_empty() {
        return false;
    }
    overlap(&x, &y).max(overlap(&y, &x)) >= SAME_THING
}

fn instruction_matches(instruction: &str, c: &Candidate) -> bool {
    let words = content_words(instruction);
    if words.is_empty() {
        return false;
    }
    let mut hay = content_words(&c.what);
    if let Some(w) = &c.who {
        hay.extend(content_words(w));
    }
    words.iter().all(|w| hay.contains(w))
}

pub fn suppress(storage: &Storage, pool: &mut [Candidate], now: i64) {
    let open_tasks: Vec<(String, String, Option<String>, Option<String>)> = pool
        .iter()
        .filter(|c| c.task_id.is_some())
        .map(|c| (c.task_id.clone().unwrap(), c.what.clone(), c.person_id.clone(), c.who.clone()))
        .collect();
    let closed = storage.recently_closed_tasks(now - 14 * DAY);
    let settled = storage.settled_statuses_since(now - 30 * DAY);
    let ignore: Vec<String> = storage.list_instructions("ignore").into_iter().map(|i| i.text).collect();

    for c in pool.iter_mut() {
        if c.suppressed.is_some() {
            continue;
        }
        if let Some(i) = ignore.iter().find(|i| instruction_matches(i, c)) {
            let _ = i;
            c.suppressed = Some(Suppression::Ignored);
            continue;
        }
        if c.kind != ItemKind::Status {
            continue;
        }
        // Born on the reader's own screen, not in anyone's words: only a
        // dated obligation about a known person survives. "The signup
        // still needs its launch code" does not.
        let personal_dated = c.person_id.is_some() && c.status_kind.as_deref() == Some("action_needed") && c.status_until.is_some();
        if !matches!(c.origin.as_deref(), Some("thread") | Some("meeting")) && !personal_dated {
            c.suppressed = Some(Suppression::ScreenBorn);
            continue;
        }
        if c.status_kind.as_deref() == Some("awaiting") && c.status_until.is_some_and(|u| u < now) {
            c.suppressed = Some(Suppression::Expired);
            continue;
        }
        // The list already has it: the task is the item.
        if let Some((id, _, _, _)) = open_tasks.iter().find(|(_, what, pid, who)| {
            same_person(c, pid.as_deref(), who.as_deref(), None) && similar(&c.what, what)
        }) {
            c.suppressed = Some(Suppression::DuplicatesOpenTask(id.clone()));
            continue;
        }
        // The reader already dealt with it.
        let since = c.status_since.unwrap_or(c.seen_at);
        let name = c.who.clone().unwrap_or_default();
        if let Some(t) = closed.iter().find(|t| {
            let person = same_person(c, t.person_id.as_deref(), t.contact.as_deref(), None);
            let names_it = t.description.to_lowercase().contains(&name.to_lowercase()) && name.len() > 2;
            (person && similar(&c.what, &t.description)) || ((person || names_it) && t.closed_at > since)
        }) {
            c.suppressed = Some(if similar(&c.what, &t.description) {
                Suppression::ClosedTaskSimilar(t.id.clone())
            } else {
                Suppression::ClosedAfterStatus(t.id.clone())
            });
            continue;
        }
        if settled.iter().any(|(n, s)| n.eq_ignore_ascii_case(&name) && similar(s, &c.what)) {
            c.suppressed = Some(Suppression::Settled);
            continue;
        }
    }
}

// ----------------------------------------------------------------- score

pub fn score_context(storage: &Storage, now: i64) -> ScoreContext {
    // Beta(2,2)-smoothed act rate per (kind, app) and per kind.
    let mut done: HashMap<(String, String), (i64, i64)> = HashMap::new();
    for (kind, app, status, n) in storage.closed_task_counts_since(now - 90 * DAY) {
        for key in [(kind.clone(), app.clone()), (kind.clone(), String::new())] {
            let e = done.entry(key).or_insert((0, 0));
            if status == "done" { e.0 += n } else { e.1 += n }
        }
    }
    let mut act_rates: HashMap<(String, String), f64> = HashMap::new();
    for (key, (d, x)) in done {
        if d + x >= 5 {
            act_rates.insert(key, (d as f64 + 2.0) / ((d + x) as f64 + 4.0));
        }
    }
    // The briefing's own record, once there is enough of it.
    for (kind, briefed, acted) in storage.briefing_outcome_counts() {
        if briefed >= 10 {
            let learned = (acted as f64 + 2.0) / (briefed as f64 + 4.0);
            let key = (kind, String::new());
            let blended = act_rates.get(&key).map(|r| (r + learned) / 2.0).unwrap_or(learned);
            act_rates.insert(key, blended);
        }
    }
    // Who the reader deals with most: spreading activation from "me".
    let hits = storage.activate(&[("person".to_string(), "me".to_string())], 2, 60, now);
    let top = hits.iter().map(|(_, s)| *s).fold(0.0_f64, f64::max);
    let activation: HashMap<String, f64> = hits
        .into_iter()
        .filter(|((k, _), _)| k == "person")
        .map(|((_, id), s)| (id, if top > 0.0 { s / top } else { 0.0 }))
        .collect();
    let history: HashMap<String, (i64, i64)> =
        storage.briefing_history_since(now - 7 * DAY).into_iter().map(|(k, t, a)| (k, (t, a))).collect();
    ScoreContext {
        act_rates,
        unwanted: storage.unwanted_dismissals_since(now - 60 * DAY),
        activation,
        emphasize: storage.list_instructions("emphasize").into_iter().map(|i| i.text).collect(),
        ignore: Vec::new(),
        history,
    }
}

fn is_today(ts: i64, now: i64) -> bool {
    use chrono::TimeZone;
    match (chrono::Local.timestamp_millis_opt(ts).single(), chrono::Local.timestamp_millis_opt(now).single()) {
        (Some(a), Some(b)) => a.date_naive() == b.date_naive(),
        _ => false,
    }
}

fn is_tomorrow(ts: i64, now: i64) -> bool {
    use chrono::TimeZone;
    match (chrono::Local.timestamp_millis_opt(ts).single(), chrono::Local.timestamp_millis_opt(now).single()) {
        (Some(a), Some(b)) => a.date_naive() == b.date_naive() + chrono::Duration::days(1),
        _ => false,
    }
}

pub fn score(c: &mut Candidate, storage: &Storage, ctx: &ScoreContext, now: i64, slot: Slot) {
    let mut s = 0.0;
    let mut reasons: Vec<Reason> = Vec::new();
    fn push(v: f64, r: Reason, s: &mut f64, reasons: &mut Vec<Reason>) {
        *s += v;
        reasons.push(r);
    }
    let overdue = c.deadline_ts.is_some_and(|d| d <= now);

    // How urgent.
    if c.kind == ItemKind::Meeting {
        if let Some(d) = c.deadline_ts {
            let hours = ((d - now).max(0) + HOUR - 1) / HOUR;
            if d - now <= DAY {
                push(40.0 + if c.prep_thin { 10.0 } else { 0.0 }, Reason::MeetingInHours { hours, prep_thin: c.prep_thin }, &mut s, &mut reasons);
            } else if d - now <= 36 * HOUR {
                push(25.0, Reason::MeetingInHours { hours, prep_thin: c.prep_thin }, &mut s, &mut reasons);
            }
        }
    } else if let Some(d) = c.deadline_ts {
        if d <= now {
            let days = (now - d) / DAY;
            push(40.0 + 3.0 * days.min(7) as f64, Reason::OverdueDays(days), &mut s, &mut reasons);
        } else if d - now <= DAY {
            push(35.0, Reason::DueWithinHours(((d - now) + HOUR - 1) / HOUR), &mut s, &mut reasons);
        } else if d - now <= 2 * DAY {
            push(25.0, Reason::DueWithinHours(((d - now) + HOUR - 1) / HOUR), &mut s, &mut reasons);
        }
    }

    // Someone is waiting.
    let waiting = matches!(c.kind, ItemKind::Reply | ItemKind::Status | ItemKind::Mail);
    if waiting {
        let since = c.status_since.unwrap_or(c.seen_at);
        let days = (now - since).max(0) / DAY;
        push(10.0 + 3.0 * days.min(10) as f64, Reason::WaitingDays(days), &mut s, &mut reasons);
        if let Some(pid) = &c.person_id {
            if let Some(median) = storage.reply_latency_ms(pid) {
                if now - since > 2 * median {
                    push(10.0, Reason::UsuallyAnswerWithinHours((median + HOUR - 1) / HOUR), &mut s, &mut reasons);
                }
            }
        }
    }

    // Pending for long, with nothing moving.
    if c.kind == ItemKind::Task && c.deadline_ts.is_none() {
        let days = (now - c.last_moved).max(0) / DAY;
        // Three weeks untouched clears the floor on its own: a thing
        // that has sat that long is exactly what a briefing is for.
        let v = if days >= 30 { 32.0 } else if days >= 21 { 26.0 } else if days >= 14 { 20.0 } else if days >= 7 { 10.0 } else { 0.0 };
        if v > 0.0 {
            push(v, Reason::PendingDays(days), &mut s, &mut reasons);
        }
    }

    // Who it is with.
    if let Some(pid) = &c.person_id {
        if let Some(a) = ctx.activation.get(pid) {
            if *a >= 0.5 {
                push(12.0 * a, Reason::PersonMatters, &mut s, &mut reasons);
            }
        }
        if storage.relation_for(pid).is_some() {
            s += 4.0;
        }
        let open_with = storage.open_tasks_for_person(pid).len() as i64;
        if open_with >= 3 {
            push(6.0, Reason::OpenWithPerson(open_with), &mut s, &mut reasons);
        }
    }

    // What the reader tends to do with this kind of thing.
    if let Some(tid) = &c.task_id {
        let _ = tid;
        let kind = match c.kind {
            ItemKind::Reply => "reply",
            _ => "task",
        };
        let app = c.app.clone().unwrap_or_default();
        let rate = ctx
            .act_rates
            .get(&(kind.to_string(), app))
            .or_else(|| ctx.act_rates.get(&(kind.to_string(), String::new())))
            .copied();
        if let Some(r) = rate {
            let v = (r - 0.5) * 30.0;
            if v.abs() >= 3.0 {
                push(v, Reason::ActRatePct((r * 100.0).round() as i64), &mut s, &mut reasons);
            }
        }
    }
    if ctx.unwanted.iter().any(|(d, contact)| {
        Storage::descriptions_are_similar(d, &c.what)
            || (contact.is_some() && c.who.is_some() && contact.as_deref().map(str::to_lowercase) == c.who.as_deref().map(str::to_lowercase) && similar(d, &c.what))
    }) {
        push(-40.0, Reason::LooksUnwanted, &mut s, &mut reasons);
    }

    // The time of day.
    let fits = match slot {
        Slot::Morning => c.deadline_ts.is_some_and(|d| is_today(d, now)),
        Slot::Afternoon => c.deadline_ts.is_some_and(|d| is_today(d, now)) || c.kind == ItemKind::Reply,
        Slot::Evening => c.deadline_ts.is_some_and(|d| is_tomorrow(d, now)),
    };
    if fits {
        push(8.0, Reason::SlotFit, &mut s, &mut reasons);
    }

    // What the reader said.
    if ctx.emphasize.iter().any(|e| instruction_matches(e, c)) {
        push(15.0, Reason::Emphasized, &mut s, &mut reasons);
    }

    // Said before, nothing came of it.
    if let Some((times, acted)) = ctx.history.get(&c.key) {
        let ignored = times - acted;
        if ignored > 0 && !overdue {
            push(-(8.0 * ignored as f64).min(24.0), Reason::RepeatedNoAction(ignored), &mut s, &mut reasons);
        }
    }
    if c.confidence_low {
        push(-10.0, Reason::LowConfidence, &mut s, &mut reasons);
    }
    if c.kind == ItemKind::Status {
        push(-10.0, Reason::NotOnList, &mut s, &mut reasons);
    }
    c.reasons = reasons;
    c.score = s.clamp(0.0, 100.0);
}

// ---------------------------------------------------------------- select

fn floor(kind: ItemKind) -> f64 {
    match kind {
        ItemKind::Task | ItemKind::Reply | ItemKind::Meeting => FLOOR_TASK,
        ItemKind::Mail => FLOOR_MAIL,
        ItemKind::Status => FLOOR_STATUS,
    }
}

/// Returns (selected, quiet): `quiet` when nothing cleared its floor and
/// the single item is only "worth getting ahead of".
pub fn select(pool: &[Candidate], now: i64) -> (Vec<Candidate>, bool) {
    let mut live: Vec<&Candidate> = pool.iter().filter(|c| c.suppressed.is_none()).collect();
    live.sort_by(|a, b| b.score.partial_cmp(&a.score).unwrap_or(std::cmp::Ordering::Equal));
    let mut chosen: Vec<Candidate> = Vec::new();
    let mut per_person: HashMap<String, usize> = HashMap::new();
    for c in &live {
        if chosen.len() >= MAX_ITEMS {
            break;
        }
        if c.score < floor(c.kind) {
            continue;
        }
        let pk = c.person_key();
        let n = per_person.entry(pk).or_insert(0);
        if *n >= PER_PERSON {
            continue;
        }
        *n += 1;
        chosen.push((*c).clone());
    }
    // A meeting inside a day is never left out.
    if let Some(m) = live.iter().find(|c| c.kind == ItemKind::Meeting && c.deadline_ts.is_some_and(|d| d - now <= DAY && d >= now - HOUR)) {
        if !chosen.iter().any(|c| c.key == m.key) {
            if chosen.len() >= MAX_ITEMS {
                if let Some(pos) = chosen.iter().rposition(|c| c.kind != ItemKind::Meeting) {
                    chosen.remove(pos);
                }
            }
            chosen.push((*m).clone());
        }
    }
    if chosen.is_empty() {
        return (live.first().map(|c| vec![(*c).clone()]).unwrap_or_default(), true);
    }
    (chosen, false)
}

// ---------------------------------------------------------------- render

/// "today" / "yesterday" / "on Saturday" / "on 4 August".
pub fn day_label(ts: i64, now: i64) -> String {
    use chrono::TimeZone;
    let (Some(then), Some(today)) = (chrono::Local.timestamp_millis_opt(ts).single(), chrono::Local.timestamp_millis_opt(now).single()) else {
        return "an unknown date".to_string();
    };
    match (today.date_naive() - then.date_naive()).num_days() {
        0 => "today".to_string(),
        1 => "yesterday".to_string(),
        2..=6 => format!("on {}", then.format("%A")),
        _ => format!("on {}", then.format("%-d %B")),
    }
}

fn when_label(c: &Candidate, now: i64) -> Option<String> {
    use chrono::TimeZone;
    let d = c.deadline_ts?;
    if c.kind == ItemKind::Meeting {
        let t = chrono::Local.timestamp_millis_opt(d).single()?;
        return Some(if is_today(d, now) {
            format!("at {} today", t.format("%H:%M"))
        } else if is_tomorrow(d, now) {
            format!("at {} tomorrow", t.format("%H:%M"))
        } else {
            format!("{} at {}", day_label(d, now), t.format("%H:%M"))
        });
    }
    Some(match &c.deadline_label {
        Some(l) if !l.trim().is_empty() => format!("due {}", l.trim()),
        _ if d <= now => "was due".to_string(),
        _ if is_today(d, now) => "due today".to_string(),
        _ if is_tomorrow(d, now) => "due tomorrow".to_string(),
        _ => format!("due {}", day_label(d, now)),
    })
}

fn render_line(n: usize, c: &Candidate, now: i64) -> String {
    let mut parts = vec![format!("{n}. {}", c.kind.label()), c.what.clone()];
    if let Some(w) = &c.who {
        parts.push(format!("who: {w}"));
    }
    let seen = day_label(c.seen_at, now);
    parts.push(match &c.app {
        Some(a) if !a.is_empty() => format!("{a}, {seen}"),
        _ => seen,
    });
    if let Some(w) = when_label(c, now) {
        parts.push(w);
    }
    let why: Vec<String> = c.reasons.iter().filter(|r| !matches!(r, Reason::SlotFit | Reason::ActRatePct(_))).map(Reason::phrase).collect();
    if !why.is_empty() {
        parts.push(format!("WHY: {}", why.join("; ")));
    }
    parts.join(" | ")
}

pub fn render_report(slot: Slot, open_count: usize, selected: &[Candidate], quiet: bool, now: i64) -> String {
    let mut lines = vec![format!("It is currently {}.", slot.label()), format!("Open tasks: {open_count}")];
    if quiet {
        match selected.first() {
            Some(c) => lines.push(format!("QUIET: nothing is urgent. Worth getting ahead of: {}", render_line(1, c, now))),
            None => lines.push("QUIET: nothing is urgent and nothing is waiting.".to_string()),
        }
        return lines.join("\n");
    }
    for (i, c) in selected.iter().enumerate() {
        lines.push(render_line(i + 1, c, now));
    }
    lines.push("NOTHING ELSE NEEDS ATTENTION.".to_string());
    lines.join("\n")
}

// ----------------------------------------------------------------- build

pub fn build(storage: &Storage, now: i64, slot: Slot) -> Report {
    let mut pool = gather(storage, now);
    suppress(storage, &mut pool, now);
    let ctx = score_context(storage, now);
    for c in pool.iter_mut() {
        if c.suppressed.is_none() {
            score(c, storage, &ctx, now, slot);
        }
    }
    let open_count = pool.iter().filter(|c| c.task_id.is_some() && c.suppressed.is_none()).count();
    let (selected, quiet) = select(&pool, now);
    let text = render_report(slot, open_count, &selected, quiet, now);
    println!(
        "[briefing] {} candidate(s): {} suppressed, {} selected{}",
        pool.len(),
        pool.iter().filter(|c| c.suppressed.is_some()).count(),
        selected.len(),
        if quiet { " (quiet)" } else { "" }
    );
    Report { slot, open_count, selected, pool, text }
}

/// The pool as a person can read it -- for the probes.
pub fn describe_pool(pool: &[Candidate]) -> String {
    let mut sorted: Vec<&Candidate> = pool.iter().collect();
    sorted.sort_by(|a, b| b.score.partial_cmp(&a.score).unwrap_or(std::cmp::Ordering::Equal));
    sorted
        .iter()
        .map(|c| match &c.suppressed {
            Some(s) => format!("  -- {:?} {:<40} {:?}", c.kind, c.what.chars().take(40).collect::<String>(), s),
            None => format!("  {:>5.1} {:?} {:<40} {}", c.score, c.kind, c.what.chars().take(40).collect::<String>(), c.reasons.iter().map(Reason::phrase).collect::<Vec<_>>().join("; ")),
        })
        .collect::<Vec<_>>()
        .join("\n")
}

// -------------------------------------------------------------- feedback

pub fn record_briefed(storage: &Storage, report: &Report, channel: &str, now: i64) {
    storage.mark_usage("brief_delivered");
    for c in &report.selected {
        let reasons = serde_json::to_string(&c.reasons).unwrap_or_else(|_| "[]".into());
        let kind = match c.kind {
            ItemKind::Task => "task",
            ItemKind::Reply => "reply",
            ItemKind::Meeting => "meeting",
            ItemKind::Status => "status",
            ItemKind::Mail => "mail",
        };
        storage.record_briefing_item(now, channel, kind, &c.key, c.task_id.as_deref(), c.person_id.as_deref(), c.score, &reasons);
    }
}

/// What became of what was said: a task that moved, a status that
/// changed or was settled, mail whose state changed. Two days without
/// any of that is "ignored". Returns how many rows were settled.
pub fn record_outcomes(storage: &Storage, now: i64) -> usize {
    let mut n = 0;
    for row in storage.open_briefing_items() {
        let outcome: Option<(Option<i64>, String)> = match row.item_kind.as_str() {
            "task" | "reply" | "meeting" => row.task_id.as_deref().and_then(|id| storage.get_task(id)).and_then(|t| {
                let moved = storage.open_task_meta().into_iter().find(|(i, _, _)| *i == t.id).map(|(_, _, at)| at).unwrap_or(t.created_at);
                if t.status != "open" && t.status != "snoozed" {
                    Some((t.completed_at.or(Some(now)), t.status.clone()))
                } else if t.status == "snoozed" || moved > row.briefed_at {
                    Some((Some(moved.max(row.briefed_at)), t.status.clone()))
                } else {
                    None
                }
            }),
            "status" => {
                let rest = row.item_key.trim_start_matches("status:");
                let (name, kind) = rest.rsplit_once('|').unwrap_or((rest, ""));
                match storage.status_of_entity(name, kind) {
                    Some((None, _)) => Some((Some(now), "settled".to_string())),
                    Some((Some(_), Some(since))) if since > row.briefed_at => Some((Some(since), "settled".to_string())),
                    _ => {
                        let settled = storage.settled_statuses_since(row.briefed_at).iter().any(|(n, _)| n.eq_ignore_ascii_case(name));
                        settled.then(|| (Some(now), "settled".to_string()))
                    }
                }
            }
            "mail" => {
                let id = row.item_key.trim_start_matches("mail:");
                storage.list_mail_items(&["kept", "remind_pending", "promoted", "dismissed", "archived", "resolved"])
                    .into_iter()
                    .find(|m| m.id == id)
                    .map(|m| (Some(now), m.state))
            }
            _ => None,
        };
        match outcome {
            Some((at, what)) => {
                storage.set_briefing_outcome(row.id, at, &what);
                n += 1;
            }
            None if now - row.briefed_at > 2 * DAY => {
                storage.set_briefing_outcome(row.id, None, "ignored");
                n += 1;
            }
            None => {}
        }
    }
    n
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::FactSource;

    /// The pool on the live store, ranked, with every suppression and
    /// its reason, then the report the model would read. No model call.
    /// `Storage::open` takes the database's lock, so quit the app first.
    ///
    ///   JELLY_ENV=staging cargo test --lib db_briefing_pool -- --ignored --nocapture
    #[test]
    #[ignore]
    fn db_briefing_pool() {
        let Ok(storage) = std::panic::catch_unwind(Storage::open) else {
            eprintln!("skipping: the database is locked -- quit the app first");
            return;
        };
        let n = now();
        let report = build(&storage, n, Slot::from_hour({
            use chrono::Timelike;
            chrono::Local::now().hour()
        }));
        eprintln!("=== POOL ({}) ===\n{}", report.pool.len(), describe_pool(&report.pool));
        eprintln!("=== REPORT ===\n{}", report.text);
        let by_origin = storage.conn_for_tests()
            .prepare("SELECT COALESCE(origin,'NULL'), COALESCE(status_kind,'NULL'), COUNT(*) FROM world_entities WHERE status IS NOT NULL GROUP BY 1, 2")
            .and_then(|mut st| st.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, i64>(2)?))).map(|it| it.filter_map(Result::ok).collect::<Vec<_>>()))
            .unwrap_or_default();
        eprintln!("=== statuses by (origin, kind) === {by_origin:?}");
    }

    fn now() -> i64 {
        crate::jobs::now_ms()
    }

    fn task(storage: &Storage, what: &str, contact: Option<&str>, created: i64, deadline: Option<i64>) -> Task {
        let t = storage.insert_task_at(what, None, None, "WhatsApp", None, what, deadline, None, "high", None, Some(created), None);
        if let Some(c) = contact {
            storage.set_task_contact_and_kind(&t.id, c, "task");
        }
        t
    }

    fn status(storage: &Storage, name: &str, text: &str, origin: &str) {
        storage.upsert_world_entity(
            name,
            "person",
            "someone",
            Some(text),
            Some("action_needed"),
            None,
            None,
            &[],
            &FactSource { conversation_id: "c1", app_name: "WhatsApp", excerpt: "x", origin },
        );
    }

    fn statuses(pool: &[Candidate]) -> Vec<&Candidate> {
        pool.iter().filter(|c| c.kind == ItemKind::Status).collect()
    }

    /// A finished task, then the same thread re-digested: the status text
    /// did not change, so `status_since` stays put and the task closed
    /// after it still settles it.
    #[test]
    fn re_observation_does_not_resurrect_a_settled_status() {
        let storage = Storage::in_memory_for_tests();
        let n = now();
        status(&storage, "Sam Rao", "needs the meeting update and the deck", "thread");
        let t = task(&storage, "Send the meeting update and the deck", Some("Sam Rao"), n - 1000, None);
        storage.update_task_status(&t.id, "done");
        std::thread::sleep(std::time::Duration::from_millis(5));
        status(&storage, "Sam Rao", "needs the meeting update and the deck", "thread");
        let mut pool = gather(&storage, now());
        suppress(&storage, &mut pool, now());
        let s = statuses(&pool);
        assert_eq!(s.len(), 1);
        assert!(matches!(s[0].suppressed, Some(Suppression::ClosedTaskSimilar(_)) | Some(Suppression::ClosedAfterStatus(_))), "{:?}", s[0].suppressed);
    }

    /// Rows from before `status_since` existed get it from the version
    /// history: the start of the current text, not the last time it was
    /// seen. The live case: a status re-read two minutes after its task
    /// closed, which made the closing look older than the status.
    #[test]
    fn status_since_is_recovered_from_the_version_history() {
        let storage = Storage::in_memory_for_tests();
        let t0 = now();
        status(&storage, "Sam Rao", "waiting for the user to call", "thread");
        std::thread::sleep(std::time::Duration::from_millis(5));
        status(&storage, "Sam Rao", "plans to call him tomorrow", "thread");
        let began = storage.status_of_entity("Sam Rao", "person").unwrap().1.unwrap();
        assert!(began > t0);
        // A summary-only change, then a plain re-observation: the text is
        // unchanged, so the start is unchanged.
        std::thread::sleep(std::time::Duration::from_millis(5));
        storage.upsert_world_entity("Sam Rao", "person", "someone else", Some("plans to call him tomorrow"), Some("action_needed"), None, None, &[], &FactSource { conversation_id: "c1", app_name: "WhatsApp", excerpt: "x", origin: "thread" });
        std::thread::sleep(std::time::Duration::from_millis(5));
        status(&storage, "Sam Rao", "plans to call him tomorrow", "thread");
        assert_eq!(storage.status_of_entity("Sam Rao", "person").unwrap().1, Some(began));
        // Forget it (as an old row would have it) and recover it.
        {
            let conn = storage.conn_for_tests();
            conn.execute("UPDATE world_entities SET status_since = updated_at", []).unwrap();
            conn.execute("DELETE FROM settings WHERE key = 'status_since_backfill_v2'", []).unwrap();
            Storage::backfill_status_since_conn(&conn);
        }
        assert_eq!(storage.status_of_entity("Sam Rao", "person").unwrap().1, Some(began), "recovered from the versions");
    }

    /// Dismissing carries no `completed_at`; the dismissal event is the moment.
    #[test]
    fn a_dismissed_task_settles_the_status_it_duplicates() {
        let storage = Storage::in_memory_for_tests();
        let n = now();
        status(&storage, "Sam Rao", "wants the invoice sent", "thread");
        let t = task(&storage, "Send Sam Rao the invoice", Some("Sam Rao"), n - 1000, None);
        std::thread::sleep(std::time::Duration::from_millis(5));
        storage.update_task_status(&t.id, "dismissed");
        let mut pool = gather(&storage, now());
        suppress(&storage, &mut pool, now());
        assert!(statuses(&pool)[0].suppressed.is_some(), "a dismissed task is a dealt-with task");
    }

    /// The list already has it: the task is briefed, the status is not.
    #[test]
    fn similar_text_on_the_same_person_is_the_task_not_the_status() {
        let storage = Storage::in_memory_for_tests();
        let n = now();
        status(&storage, "Sam Rao", "needs the meeting update and the deck", "thread");
        task(&storage, "Send Sam Rao the meeting update", Some("Sam Rao"), n - 1000, None);
        let mut pool = gather(&storage, now());
        suppress(&storage, &mut pool, now());
        assert!(matches!(statuses(&pool)[0].suppressed, Some(Suppression::DuplicatesOpenTask(_))));
        assert!(pool.iter().any(|c| c.kind == ItemKind::Task && c.suppressed.is_none()));
    }

    /// The reader's own browser session is not a person waiting on them.
    #[test]
    fn a_screen_born_status_never_briefs_unless_dated_and_personal() {
        let storage = Storage::in_memory_for_tests();
        status(&storage, "Developer Program signup", "still needs work-email verification", "episode");
        let mut pool = gather(&storage, now());
        suppress(&storage, &mut pool, now());
        assert_eq!(statuses(&pool)[0].suppressed, Some(Suppression::ScreenBorn));

        // Unknown origin (rows from before the column) is treated the same.
        let storage = Storage::in_memory_for_tests();
        status(&storage, "Some Form", "needs its launch code", "thread");
        storage.conn_for_tests().execute("UPDATE world_entities SET origin = NULL", []).unwrap();
        let mut pool = gather(&storage, now());
        suppress(&storage, &mut pool, now());
        assert_eq!(statuses(&pool)[0].suppressed, Some(Suppression::ScreenBorn));
    }

    /// "Stop telling me about that" holds even after the thread is read again.
    #[test]
    fn settled_that_survives_a_redigest() {
        let storage = Storage::in_memory_for_tests();
        status(&storage, "Sam Rao", "needs the meeting update and the deck", "thread");
        assert_eq!(storage.clear_entity_status("Sam").len(), 1);
        status(&storage, "Sam Rao", "needs the meeting update and the deck", "thread");
        let mut pool = gather(&storage, now());
        suppress(&storage, &mut pool, now());
        assert_eq!(statuses(&pool)[0].suppressed, Some(Suppression::Settled));
    }

    #[test]
    fn an_ignore_instruction_suppresses_and_emphasize_boosts() {
        let storage = Storage::in_memory_for_tests();
        let n = now();
        task(&storage, "Renew the gym membership", None, n - DAY, None);
        task(&storage, "Send the pitch deck to the investor", None, n - DAY, None);
        storage.add_instruction("ignore", "gym membership");
        storage.add_instruction("emphasize", "pitch deck");
        let report = build(&storage, n, Slot::Morning);
        let gym = report.pool.iter().find(|c| c.what.contains("gym")).unwrap();
        assert_eq!(gym.suppressed, Some(Suppression::Ignored));
        let deck = report.pool.iter().find(|c| c.what.contains("pitch")).unwrap();
        assert!(deck.reasons.contains(&Reason::Emphasized));
    }

    #[test]
    fn overdue_outranks_due_soon_outranks_long_pending() {
        let storage = Storage::in_memory_for_tests();
        let n = now();
        task(&storage, "Pay the electricity bill", None, n - 3 * DAY, Some(n - DAY));
        task(&storage, "Book the dentist", None, n - DAY, Some(n + 20 * HOUR));
        task(&storage, "Sort the old photos", None, n - 25 * DAY, None);
        let report = build(&storage, n, Slot::Morning);
        let order: Vec<&str> = report.selected.iter().map(|c| c.what.as_str()).collect();
        assert_eq!(order, vec!["Pay the electricity bill", "Book the dentist", "Sort the old photos"]);
        assert!(report.selected[0].reasons.iter().any(|r| matches!(r, Reason::OverdueDays(1))));
        assert!(report.selected[2].reasons.iter().any(|r| matches!(r, Reason::PendingDays(_))));
    }

    #[test]
    fn at_most_two_items_per_person_and_a_meeting_within_a_day_is_kept() {
        let storage = Storage::in_memory_for_tests();
        let n = now();
        for i in 0..4 {
            task(&storage, &format!("Thing {i} for Sam"), Some("Sam Rao"), n - 2 * DAY, Some(n - i * HOUR));
        }
        let m = task(&storage, "Sync call with Priya about the roadmap", Some("Priya"), n - DAY, Some(n + 5 * HOUR));
        let _ = m;
        let report = build(&storage, n, Slot::Morning);
        let sam = report.selected.iter().filter(|c| c.who.as_deref() == Some("Sam Rao")).count();
        assert!(sam <= 2, "{sam} items for one person");
        assert!(report.selected.iter().any(|c| c.kind == ItemKind::Meeting), "the meeting made the cut");
    }

    #[test]
    fn nothing_urgent_renders_quiet_with_one_thing_worth_getting_ahead_of() {
        let storage = Storage::in_memory_for_tests();
        let n = now();
        task(&storage, "Read the new design guidelines", None, n - DAY, None);
        let report = build(&storage, n, Slot::Morning);
        assert!(report.text.contains("QUIET"), "{}", report.text);
        assert!(report.text.contains("Read the new design guidelines"));
    }

    #[test]
    fn briefed_items_are_marked_acted_when_the_task_closes_and_ignored_after_two_days() {
        let storage = Storage::in_memory_for_tests();
        let n = now();
        let t = task(&storage, "Pay the electricity bill", None, n - 3 * DAY, Some(n - DAY));
        task(&storage, "Call the bank about the card", None, n - 3 * DAY, Some(n - DAY));
        let report = build(&storage, n, Slot::Morning);
        record_briefed(&storage, &report, "auto", n - 3 * DAY);
        storage.update_task_status(&t.id, "done");
        assert_eq!(record_outcomes(&storage, n), 2);
        let history = storage.briefing_history_since(n - 7 * DAY);
        let acted: i64 = history.iter().map(|(_, _, a)| *a).sum();
        assert_eq!(acted, 1, "one closed, one ignored: {history:?}");
        // The ignored one now sinks on the next build (not overdue-proof
        // here because it is overdue: overdue items are never demoted).
        let again = build(&storage, n, Slot::Morning);
        assert!(again.selected.iter().any(|c| c.what.contains("bank")));
    }
}
