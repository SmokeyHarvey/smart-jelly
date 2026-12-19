//! The one next step Jelly offers, weighed the same way everywhere, from
//! the work in front of the person plus what memory holds. After an answer in
//! Ask Jelly, after the morning brief, on a call's notes and before a call,
//! the same six steps:
//!
//! 1. The moment: what just happened, and who it is about. People are
//!    found in memory, never from how a word looks: full names and aliases
//!    in any script, and the reasoning model for first names, nicknames and
//!    roles ("my cofounder") against the people the reader knows.
//! 2. The work context, each item with an id the model must cite: their
//!    card (he or she only with proof, where the two talk, the reader's
//!    language with them, the reader's notes), the newest lines in every
//!    place they talk, the loops open both ways (and those just closed),
//!    the last and next call, what Jelly already made for them, what the
//!    reader turned down, how the reader works (procedural memory), and
//!    the situation pass's read of everything with them (`situation.rs`).
//! 3. Up to three possible next steps, each with the item that set it off.
//! 4. Each checked, by the model and then here in code: every cited id
//!    exists; a "you usually..." cites a habit; nothing already done or
//!    already drafted; nothing turned down for this person lately; Jelly
//!    can do it now (Google allowed for mail, docs, invites); a message
//!    goes only to a place the two actually talk.
//! 5. The gate: only a step that passed everything and is "very likely
//!    wanted" is offered; most moments offer nothing.
//! 6. What the reader does with it is kept (`offer_log`): a kind they turn
//!    down three times and never take stops, and the kinds they take come
//!    first. Per reader, from their own taps: nothing here is about anyone
//!    in particular.

use chrono::{Local, TimeZone};
use serde::Deserialize;

use crate::offers::{Offer, OfferChoice};
use crate::storage::{OfferDecision, Storage};

const DAY: i64 = 24 * 60 * 60_000;
/// A step turned down for someone isn't offered for them again for this long.
const DECLINED_FOR: i64 = 14 * DAY;
/// Something Jelly drafted for someone this recently covers the same kind of step.
const DRAFTED_WITHIN: i64 = 3 * DAY;
/// Turned down this many times, never taken: that kind of offer stops.
const STRIKES: usize = 3;
const STRIKE_WINDOW: i64 = 60 * DAY;

/// What Jelly can make from a tap, by kind.
pub const KINDS: &[&str] = &["email", "chat_message", "doc", "sheet", "slides", "calendar", "reminder", "call_prep", "research", "agent_work"];

/// Something that just happened, worth weighing a next step for.
#[derive(Debug, Clone, Default)]
pub struct Moment {
    /// "answer" | "brief" | "meeting_notes" | "meeting_prep" | "checkin"
    pub kind: &'static str,
    /// What it is, for the log: a chat and turn, a day, a meeting.
    pub key: String,
    /// What just happened, in words.
    pub said: String,
    /// The reader's question, for an answer.
    pub asked: String,
    /// People already known for it (a call's roster); others are found.
    pub people: Vec<String>,
}

fn moment_line(kind: &str) -> &'static str {
    match kind {
        "brief" => "You just gave the reader their morning brief (WHAT HAPPENED).",
        "meeting_notes" => "A call just ended and its notes are written (WHAT HAPPENED). What the reader promised on it is the usual next step; what the other person promised is watched as a loop and is not the reader's to chase now.",
        "checkin" => "Something the reader planned away from the computer was due, and they just told you how it went (WHAT HAPPENED). Offer only the obvious next step that follows from what they said, never the event itself again.",
        "meeting_prep" => "A call is coming up (WHAT HAPPENED is its prep). Offer only something worth doing BEFORE the call (a message so the other person comes prepared, a file the reader owes them, an agenda), never the call's own topics.",
        _ => "You just answered the reader in Ask Jelly (THE QUESTION, then WHAT HAPPENED is your answer).",
    }
}

/// Which kinds Jelly can do right now.
#[derive(Debug, Clone, Copy, Default)]
pub struct Can {
    pub gmail: bool,
    pub drive: bool,
    pub calendar: bool,
    /// One of their agents may do the work (the morning brief only, on a
    /// plan with agents).
    pub agents: bool,
}

impl Can {
    pub fn now() -> Can {
        match crate::google_auth::load() {
            Some(t) if !t.refresh_token.is_empty() => Can { gmail: t.has("gmail"), drive: t.has("drive"), calendar: t.has("calendar"), agents: false },
            _ => Can::default(),
        }
    }

    pub fn allows(&self, kind: &str) -> bool {
        match kind {
            "email" => self.gmail,
            "doc" | "sheet" | "slides" => self.drive,
            "calendar" => self.calendar,
            "chat_message" | "reminder" | "call_prep" | "research" => true,
            "agent_work" => self.agents,
            _ => false,
        }
    }

    fn text(&self) -> String {
        KINDS
            .iter()
            .filter(|k| self.allows(k))
            .map(|k| match *k {
                "email" => "email (a Gmail draft)",
                "chat_message" => "chat_message (a message drafted for a chat app, copied for the reader to paste)",
                "doc" => "doc (a Google Doc)",
                "sheet" => "sheet (a Google Sheet)",
                "slides" => "slides (a Google Slides deck)",
                "calendar" => "calendar (an event or invite)",
                "reminder" => "reminder",
                "call_prep" => "call_prep (the prep for a call)",
                "agent_work" => "agent_work (one of their agents does a piece of the work now and leaves it for their OK: a code change on its own branch, a doc or slides, or research; set agent_kind on its choice to code, docs, reply or research)",
                _ => "research (looking something up)",
            })
            .collect::<Vec<_>>()
            .join(", ")
    }
}

/// One thing the model may cite.
#[derive(Debug, Clone, Default)]
pub struct Item {
    pub id: String,
    pub person: Option<String>,
    pub text: String,
    /// A chat where the two talk: a chat_message may go here.
    pub chat: bool,
    /// Their email: an email may go here.
    pub mail: bool,
}

/// What Jelly already made for someone: (person, ready kind, state, when).
pub type Made = (String, String, String, i64);

/// Everything step 2 gathered.
#[derive(Debug, Clone, Default)]
pub struct Context {
    pub people: Vec<String>,
    pub items: Vec<Item>,
    pub made: Vec<Made>,
}

impl Context {
    fn has(&self, id: &str) -> Option<&Item> {
        self.items.iter().find(|i| i.id == id)
    }

    fn render(&self) -> String {
        if self.items.is_empty() {
            return "(nothing more)".into();
        }
        self.items.iter().map(|i| format!("[{}] {}", i.id, i.text)).collect::<Vec<_>>().join("\n")
    }
}

fn day(ms: i64) -> String {
    Local.timestamp_millis_opt(ms).single().map(|t| t.format("%a %-d %b").to_string()).unwrap_or_default()
}

fn day_and_clock(ms: i64) -> String {
    Local.timestamp_millis_opt(ms).single().map(|t| t.format("%a %-d %b, %-I:%M %p").to_string()).unwrap_or_default()
}

fn clip(t: &str, n: usize) -> String {
    let t = t.trim();
    if t.chars().count() <= n { t.to_string() } else { format!("{}…", t.chars().take(n).collect::<String>()) }
}

fn same(a: &str, b: &str) -> bool {
    a.eq_ignore_ascii_case(b) || crate::resolution::same_person(a, b)
}

// ---- 1. who it is about -------------------------------------------------------------------

/// `needle` in `hay` as whole words (both lowercased): no letter or digit
/// right before or after it, in any script.
fn has_words(hay: &str, needle: &str) -> bool {
    if needle.is_empty() {
        return false;
    }
    let mut from = 0;
    while let Some(i) = hay[from..].find(needle) {
        let at = from + i;
        let end = at + needle.len();
        let before = hay[..at].chars().next_back().is_none_or(|c| !c.is_alphanumeric());
        let after = hay[end..].chars().next().is_none_or(|c| !c.is_alphanumeric());
        if before && after {
            return true;
        }
        from = at + needle.chars().next().map(char::len_utf8).unwrap_or(1);
    }
    false
}

/// People named in full in the text: a whole name or alias of two words
/// or more, or one in a script other than Latin. Single Latin words
/// ("Will", "Mark") are left to the model, which reads them in context.
pub fn named_in(text: &str, known: &[(String, Vec<String>)]) -> Vec<String> {
    let hay = text.to_lowercase();
    let mut out: Vec<String> = Vec::new();
    for (name, aliases) in known {
        let hit = std::iter::once(name).chain(aliases.iter()).any(|n| {
            let n = n.trim().trim_start_matches('@').to_lowercase();
            let distinct = n.split_whitespace().count() >= 2 || (n.chars().count() >= 2 && n.chars().any(|c| c.is_alphabetic() && !c.is_ascii()));
            distinct && has_words(&hay, &n)
        });
        if hit && !out.iter().any(|o| same(o, name)) {
            out.push(name.clone());
        }
    }
    out
}

const WHO_SYSTEM: &str = crate::named_prompt!("next_step.who_system", "Which of THE PEOPLE is this text about? Count someone when they are named (full name, first name, nickname, in any language or script) \
or meant by their relation to the reader ('my cofounder', 'my brother') as THE PEOPLE list it. Not someone who only shares a common word with a name. \
Only names from THE PEOPLE, copied exactly; at most three; most relevant first. Answer JSON: {\"people\": [\"...\"]}");

/// Step 1: who the moment is about.
fn people_for(storage: &Storage, m: &Moment) -> Vec<String> {
    let mut out: Vec<String> = m.people.iter().filter(|p| !p.trim().is_empty()).cloned().collect();
    // A call's roster, or the person a check-in is about, is already known:
    // no look-up, and no wait for one.
    if matches!(m.kind, "meeting_notes" | "meeting_prep") || (m.kind == "checkin" && !out.is_empty()) {
        out.truncate(3);
        return out;
    }
    let mut known = storage.list_people_you_know();
    known.sort_by_key(|p| std::cmp::Reverse(p.last_interaction_ts.unwrap_or(0)));
    let text = format!("{}\n{}", m.asked, m.said);
    let names: Vec<(String, Vec<String>)> = known.iter().map(|p| (p.display_name.clone(), p.aliases.iter().map(|(raw, _)| raw.clone()).collect())).collect();
    for n in named_in(&text, &names) {
        if !out.iter().any(|o| same(o, &n)) {
            out.push(n);
        }
    }
    // First names, nicknames and roles: the model, against the people the
    // reader knows best (most recent first).
    let roster: Vec<String> = known
        .iter()
        .take(80)
        .map(|p| {
            let rel: Vec<String> = p.relations.iter().filter(|r| r.confidence != "rejected").take(2).map(|r| r.value.clone()).collect();
            let also: Vec<String> = p.aliases.iter().map(|(raw, _)| raw.clone()).filter(|a| !a.eq_ignore_ascii_case(&p.display_name)).take(3).collect();
            let mut s = p.display_name.clone();
            if !rel.is_empty() {
                s.push_str(&format!(" (the reader's {})", rel.join(", ")));
            }
            if !also.is_empty() {
                s.push_str(&format!(" also called {}", also.join(", ")));
            }
            s
        })
        .collect();
    if !roster.is_empty() && !text.trim().is_empty() {
        let prompt = format!("THE PEOPLE:\n{}\n\nTHE TEXT:\n{}", roster.join("\n"), clip(&text, 6000));
        if let Some(v) = crate::openai::generate_json(WHO_SYSTEM, &prompt, "next_step_people").ok().and_then(|raw| json_of(&raw)) {
            for n in v.get("people").and_then(|p| p.as_array()).into_iter().flatten().filter_map(|x| x.as_str()) {
                if let Some(p) = known.iter().take(80).find(|p| p.display_name.eq_ignore_ascii_case(n.trim())) {
                    if !out.iter().any(|o| same(o, &p.display_name)) {
                        out.push(p.display_name.clone());
                    }
                }
            }
        }
    }
    out.truncate(3);
    out
}

fn json_of(raw: &str) -> Option<serde_json::Value> {
    let json = match (raw.find('{'), raw.rfind('}')) {
        (Some(a), Some(b)) if b > a => &raw[a..=b],
        _ => return None,
    };
    serde_json::from_str(json).ok()
}

// ---- 2. the work context ------------------------------------------------------------------

fn made_line(r: &crate::storage::ReadyItem) -> String {
    let what = match r.kind.as_str() {
        "followup" => "drafted a follow-up",
        "nudge" => "drafted a nudge",
        "brief" => "wrote a brief before a call",
        "clash" => "drafted a reply to a clashing invite",
        _ => "got something ready",
    };
    let state = match r.state.as_str() {
        "ready" => "waiting for the reader",
        "done" => "sent or used",
        "dismissed" => "the reader said not needed",
        s => s,
    };
    format!("{}: Jelly {what} ({}); {state}", day(r.created_at), clip(&r.title, 100))
}

/// Step 2: everything known that bears on a next step, each with an id.
fn gather(storage: &Storage, m: &Moment, people: &[String], now: i64) -> Context {
    let mut cx = Context { people: people.to_vec(), ..Default::default() };
    let mut n = std::collections::HashMap::<char, usize>::new();
    let mut push = |cx: &mut Context, prefix: char, person: Option<&str>, text: String, chat: bool, mail: bool| {
        let k = n.entry(prefix).or_insert(0);
        *k += 1;
        cx.items.push(Item { id: format!("{prefix}{k}"), person: person.map(str::to_string), text, chat, mail });
    };
    let tasks = storage.list_tasks();
    let notes = storage.list_meeting_notes(120);
    let upcoming = storage.upcoming_meeting_tasks();
    let decisions = storage.offer_decisions(now - 30 * DAY);
    let reader = storage.get_string_setting("user_name", "");
    for p in people {
        crate::person_card::fresh(storage, p, now);
        let card = crate::person_card::text_for(storage, p);
        if !card.trim().is_empty() {
            push(&mut cx, 'P', Some(p), card.trim().trim_start_matches("THEIR CARD:").trim().to_string(), false, false);
        }
        let email = crate::initiative::email_for(storage, p, None, now);
        for c in crate::initiative::channels_with(storage, p, email.as_deref(), now - 30 * DAY) {
            let mail = matches!(c.to, crate::initiative::Route::Mail { .. });
            let text = crate::initiative::channels_text(std::slice::from_ref(&c));
            let text = text.split_once("] ").map(|(_, rest)| rest.to_string()).unwrap_or(text);
            push(&mut cx, 'C', Some(p), format!("where {p} and the reader talk: {text}"), !mail, mail);
        }
        let first = p.split_whitespace().next().unwrap_or(p);
        let about = |t: &crate::storage::Task| t.contact.as_deref().is_some_and(|c| same(c, p)) || (first.chars().count() >= 3 && has_words(&t.description.to_lowercase(), &first.to_lowercase()));
        for t in tasks.iter().filter(|t| t.status == "open" && about(t)).take(6) {
            let who = if t.kind == "followup" { format!("{p} owes the reader") } else { format!("the reader owes {p}") };
            push(&mut cx, 'L', Some(p), format!("open loop, {who}: {} (since {}{})", t.description, day(t.created_at), t.deadline_label.as_deref().map(|d| format!(", due {d}")).unwrap_or_default()), false, false);
        }
        for t in tasks.iter().filter(|t| t.status == "done" && t.completed_at.is_some_and(|c| c >= now - 7 * DAY) && about(t)).take(4) {
            push(&mut cx, 'L', Some(p), format!("DONE {}: {}", day(t.completed_at.unwrap_or(t.created_at)), t.description), false, false);
        }
        for note in notes.iter().filter(|x| x.participants.iter().any(|q| same(q, p) && !(reader.trim().len() > 1 && same(q, &reader)))).take(2) {
            let summary = note.summary.as_deref().map(|s| clip(s, 700)).unwrap_or_else(|| "(no notes written)".into());
            push(&mut cx, 'M', Some(p), format!("past call with {p}, {}: {summary}", day_and_clock(note.started_at)), false, false);
        }
        for (t, _) in upcoming.iter().filter(|(t, _)| t.deadline_ts.is_some_and(|d| d > now) && (t.contact.as_deref().is_some_and(|c| same(c, p)) || storage.meeting_prep_for_task(&t.id).is_some_and(|pr| pr.participants.iter().any(|q| same(q, p))))).take(1) {
            push(&mut cx, 'M', Some(p), format!("next call with {p}: {} at {}", t.description, day_and_clock(t.deadline_ts.unwrap_or(now))), false, false);
        }
        // The situation pass (situation.rs) read everything with them:
        // where things stand, and what the reader will likely want next,
        // each with its own quote. Evidence to cite, never an offer by itself.
        if let Some(sum) = storage.find_person_by_name(p).and_then(|pid| storage.situation_summary(&pid)) {
            push(&mut cx, 'S', Some(p), format!("where things stand with {p}, from everything Jelly read: {}", clip(&sum, 400)), false, false);
        }
        for x in storage.situation_next_for(p, now - 7 * DAY).into_iter().take(2) {
            push(&mut cx, 'S', Some(p), format!("likely next with {p} ({}, read {}): {}, because {}; they said: \"{}\"", x.kind, day(x.created_at), x.text, x.why, clip(&x.quote, 200)), false, false);
        }
        for r in storage.ready_for_contact(p, now - 30 * DAY).into_iter().take(5) {
            cx.made.push((p.clone(), r.kind.clone(), r.state.clone(), r.created_at));
            push(&mut cx, 'R', Some(p), made_line(&r), false, false);
        }
        for d in decisions.iter().filter(|d| d.state == "dismissed" && d.person.as_deref().is_some_and(|x| same(x, p))).take(4) {
            push(&mut cx, 'D', Some(p), format!("{}: the reader said Not now to \"{}\" ({})", day(d.at), clip(&d.question, 140), d.kind), false, false);
        }
    }
    let person_id = people.first().and_then(|p| storage.find_person_by_name(p));
    let want = crate::procedural::Want { app: None, person_id: person_id.as_deref(), kinds: None };
    for h in crate::procedural::lines_for_text(storage, &format!("{}\n{}", m.asked, clip(&m.said, 1500)), &want, 5, "next_step") {
        push(&mut cx, 'H', None, format!("how the reader works: {}", h.trim().trim_start_matches("- ")), false, false);
    }
    cx
}

// ---- 3-5. candidates, checks, the gate -----------------------------------------------------

const NEXT_STEP_SYSTEM: &str = crate::named_prompt!("next_step.next_step_system", "You are Jelly, the reader's personal assistant on their computer. You get THE READER, NOW, THE MOMENT (something that just happened), sometimes THE QUESTION, WHAT HAPPENED, KINDS JELLY CAN DO NOW and WHAT YOU KNOW (items with ids such as [L1]). Decide whether there is ONE next thing the reader would very likely want you to do now. Think it through in these steps, writing each into the JSON:\n1. moment: one line on what just happened and what it means for the reader.\n2. candidates: up to three next steps you could take, only of the KINDS JELLY CAN DO NOW. For each:\n- kind; person: exactly as named in WHAT YOU KNOW, or null;\n- trigger: the id of the item that makes it worth doing now;\n- evidence: every id the offer relies on. Cite only listed ids, and say nothing the cited items don't say;\n- claims_habit: true when the why says how the reader usually or always does something; then habit is the [H..] id that says so. A habit not listed may not be claimed;\n- already_done: true when anything listed shows it done or under way: a later message or mail from the reader about it, a loop marked DONE, something Jelly already made ([R..]) that is waiting or sent, a call that already covered it;\n- declined_before: true when a [D..] item shows the reader turned this or something like it down;\n- channel: for chat_message and email, the id of the place to send it: where the two actually talk now (their card's 'reach them on' and the newest real back-and-forth), never just where something was said once. null for other kinds;\n- likely: \"very\" only when the reader would almost surely say yes right now: something they promised and haven't done, something they are about to need, a reply someone is waiting for. \"maybe\" for nice to have, \"no\" otherwise; likely_reason: one line on why;\n- why: one line for the reader naming what you know, from the cited items only, in plain words, without ids;\n- question: the offer in plain words;\n- choices: one or two, the likely one first. Each ask is the exact, complete request you will be given if it is tapped, naming the people, the things and the place (\"Draft a WhatsApp message to Priya with the pricing sheet from Tuesday's call\"). agent_kind, for agent_work only, is code, docs, reply or research; null otherwise. Don't add 'Not now'; it is added.\n3. pick: the index of the one candidate to offer, or null. Most moments deserve null: a plain fact, small talk, something done or under way, something turned down, anything you would have to guess about.\nNo em dashes. Write as the reader would to that person: the language and script their card says; he or she only as a card's pronoun says, else the name. Never invent people, dates, files or facts.\nAnswer JSON: {\"moment\": \"...\", \"candidates\": [{\"kind\": \"...\", \"person\": null, \"trigger\": \"L1\", \"evidence\": [\"L1\"], \"claims_habit\": false, \"habit\": null, \"already_done\": false, \"declined_before\": false, \"channel\": null, \"likely\": \"very\", \"likely_reason\": \"...\", \"why\": \"...\", \"question\": \"...\", \"choices\": [{\"label\": \"...\", \"ask\": \"...\", \"agent_kind\": null}]}], \"pick\": 0}");

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct ChoiceIn {
    pub label: String,
    pub ask: Option<String>,
    /// For agent_work: code, docs, reply or research.
    pub agent_kind: Option<String>,
}

/// One possible next step, as the model reasoned it.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct Cand {
    pub kind: String,
    pub person: Option<String>,
    pub trigger: String,
    pub evidence: Vec<String>,
    pub claims_habit: bool,
    pub habit: Option<String>,
    pub already_done: bool,
    pub declined_before: bool,
    pub channel: Option<String>,
    pub likely: String,
    pub likely_reason: String,
    pub why: String,
    pub question: String,
    pub choices: Vec<ChoiceIn>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
struct Thought {
    moment: String,
    candidates: Vec<Cand>,
    pick: Option<usize>,
}

/// "[L2]", "l2 " -> "L2".
fn norm_ref(r: &str) -> String {
    r.trim().trim_matches(|c| c == '[' || c == ']').trim().to_uppercase()
}

/// Ids written into text for the reader come out: "(see [L2])" -> "".
fn strip_refs(t: &str) -> String {
    let mut out = String::with_capacity(t.len());
    let mut rest = t;
    while let Some(i) = rest.find('[') {
        out.push_str(&rest[..i]);
        let after = &rest[i + 1..];
        match after.find(']') {
            Some(j) if (2..=4).contains(&j) && after.chars().next().is_some_and(|c| c.is_ascii_alphabetic()) && after[1..j].chars().all(|c| c.is_ascii_digit()) => rest = &after[j + 1..],
            _ => {
                out.push('[');
                rest = after;
            }
        }
    }
    out.push_str(rest);
    // No em dashes in what the reader sees.
    let mut out = out.replace(" — ", ", ").replace(" – ", ", ").replace('—', ", ");
    for gone in ["(see )", "(see: )", "( )", "()"] {
        out = out.replace(gone, "");
    }
    while out.contains("  ") {
        out = out.replace("  ", " ");
    }
    out.replace(" .", ".").replace(" ,", ",").trim().to_string()
}

/// Which ready kinds already cover a step of this kind.
fn covered_by(kind: &str) -> &'static [&'static str] {
    match kind {
        "email" | "chat_message" => &["followup", "nudge"],
        "call_prep" => &["brief"],
        "calendar" => &["clash"],
        _ => &[],
    }
}

/// Why a candidate fails, or `None` when it passes every check.
pub fn refuse(c: &Cand, cx: &Context, can: &Can, decisions: &[OfferDecision], now: i64) -> Option<&'static str> {
    if c.likely.trim() != "very" {
        return Some("not very likely wanted");
    }
    if c.already_done {
        return Some("already done");
    }
    if c.declined_before {
        return Some("turned down before");
    }
    if !KINDS.contains(&c.kind.as_str()) {
        return Some("not something Jelly makes");
    }
    if !can.allows(&c.kind) {
        return Some("Jelly can't do it now");
    }
    if c.question.trim().is_empty() || !c.choices.iter().any(|x| x.ask.as_deref().is_some_and(|a| !a.trim().is_empty())) {
        return Some("no question or choice");
    }
    let person = c.person.as_deref().map(str::trim).filter(|p| !p.is_empty() && !p.eq_ignore_ascii_case("null"));
    if let Some(p) = person {
        if !cx.people.iter().any(|q| same(q, p)) {
            return Some("a person not in the context");
        }
    }
    // Proof: the trigger and every cited id must be real; one at least.
    if cx.has(&norm_ref(&c.trigger)).is_none() {
        return Some("its trigger isn't in the context");
    }
    if c.evidence.iter().any(|e| cx.has(&norm_ref(e)).is_none()) {
        return Some("cites something that isn't there");
    }
    let habit = c.habit.as_deref().map(norm_ref).filter(|h| !h.is_empty() && h != "NULL");
    if let Some(h) = &habit {
        if !h.starts_with('H') || cx.has(h).is_none() {
            return Some("cites a habit that isn't there");
        }
    }
    if c.claims_habit && habit.is_none() {
        return Some("claims a habit without one");
    }
    // A message goes only where the two actually talk.
    if matches!(c.kind.as_str(), "chat_message" | "email") {
        let Some(ch) = c.channel.as_deref().map(norm_ref).and_then(|id| cx.has(&id).cloned()) else {
            return Some("no place to send it");
        };
        let right_kind = if c.kind == "email" { ch.mail } else { ch.chat };
        let right_person = person.is_none_or(|p| ch.person.as_deref().is_some_and(|q| same(q, p)));
        if !right_kind || !right_person {
            return Some("not a place the two talk");
        }
    }
    if let Some(p) = person {
        if cx.made.iter().any(|(who, k, state, at)| same(who, p) && covered_by(&c.kind).contains(&k.as_str()) && matches!(state.as_str(), "ready" | "done") && *at >= now - DRAFTED_WITHIN) {
            return Some("Jelly already drafted it");
        }
        if decisions.iter().any(|d| d.state == "dismissed" && d.kind == c.kind && d.person.as_deref().is_some_and(|x| same(x, p)) && d.at >= now - DECLINED_FOR) {
            return Some("turned down for them lately");
        }
    }
    let recent = |state: &str| decisions.iter().filter(|d| d.kind == c.kind && d.state == state && d.at >= now - STRIKE_WINDOW).count();
    if recent("dismissed") >= STRIKES && recent("taken") == 0 {
        return Some("a kind the reader keeps turning down");
    }
    None
}

/// How much this reader takes offers of a kind: Laplace-smoothed.
fn take_rate(kind: &str, decisions: &[OfferDecision]) -> f64 {
    let taken = decisions.iter().filter(|d| d.kind == kind && d.state == "taken").count() as f64;
    let dismissed = decisions.iter().filter(|d| d.kind == kind && d.state == "dismissed").count() as f64;
    (taken + 1.0) / (taken + dismissed + 2.0)
}

/// Steps 4 and 5: the candidates that pass, the model's pick first among
/// equals, then the kinds this reader takes most. The first one is offered.
pub fn survivors(cands: Vec<Cand>, pick: Option<usize>, cx: &Context, can: &Can, decisions: &[OfferDecision], now: i64) -> Vec<Cand> {
    let Some(pick) = pick else {
        return Vec::new();
    };
    let mut ok: Vec<(usize, Cand)> = Vec::new();
    for (i, c) in cands.into_iter().enumerate() {
        match refuse(&c, cx, can, decisions, now) {
            None => ok.push((i, c)),
            Some(why) => println!("[next-step] dropped {} for {}: {why}", c.kind, c.person.as_deref().unwrap_or("-")),
        }
    }
    ok.sort_by(|(ia, a), (ib, b)| {
        take_rate(&b.kind, decisions)
            .partial_cmp(&take_rate(&a.kind, decisions))
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| (*ib == pick).cmp(&(*ia == pick)))
            .then_with(|| ia.cmp(ib))
    });
    ok.into_iter().map(|(_, c)| c).collect()
}

/// The card for the step that passed.
pub fn offer_of(c: &Cand, moment: &str) -> Offer {
    let mut choices: Vec<OfferChoice> = c
        .choices
        .iter()
        .filter_map(|x| {
            let ask = x.ask.as_deref().map(strip_refs).filter(|a| !a.is_empty())?;
            let label = strip_refs(&x.label).chars().take(40).collect::<String>();
            let ask: String = ask.chars().take(400).collect();
            // agent_work: a yes hands the work to one of their agents.
            let agent = (c.kind == "agent_work").then(|| crate::offers::AgentStart {
                text: ask.clone(),
                kind: match x.agent_kind.as_deref().map(str::trim) {
                    Some(k @ ("code" | "docs" | "reply" | "research")) => k.to_string(),
                    _ => "research".into(),
                },
            });
            Some(OfferChoice { label: if label.is_empty() { "Do it".into() } else { label }, ask: Some(ask), agent, ..Default::default() })
        })
        .take(2)
        .collect();
    choices.push(OfferChoice { label: "Not now".into(), ..Default::default() });
    Offer {
        id: uuid::Uuid::new_v4().to_string(),
        kind: c.kind.clone(),
        person: c.person.clone().filter(|p| !p.trim().is_empty() && !p.eq_ignore_ascii_case("null")),
        moment: moment.to_string(),
        why: strip_refs(&c.why),
        question: strip_refs(&c.question),
        choices,
    }
}

/// All six steps for one moment: the offer, or nothing worth offering.
pub fn weigh(storage: &Storage, m: &Moment) -> Option<Offer> {
    if m.said.trim().chars().count() < 20 {
        return None;
    }
    let now = crate::jobs::now_ms();
    let people = people_for(storage, m);
    let cx = gather(storage, m, &people, now);
    let mut can = Can::now();
    // Phase 2: in the morning brief Jelly may offer to
    // have an agent do the work, when the plan has agents.
    if m.kind == "brief" {
        can.agents = crate::signin::plan_status_now().is_some_and(|p| p.agents_included != Some(false));
    }
    let decisions = storage.offer_decisions(now - STRIKE_WINDOW);
    let reader = storage.get_string_setting("user_name", "");
    let prompt = format!(
        "THE READER: {}\nNOW: {}\nTHE MOMENT: {}\n{}WHAT HAPPENED:\n{}\n\nKINDS JELLY CAN DO NOW: {}\n\nWHAT YOU KNOW (cite by id):\n{}",
        if reader.trim().is_empty() { "(name unknown)" } else { reader.trim() },
        day_and_clock(now),
        moment_line(m.kind),
        if m.asked.trim().is_empty() { String::new() } else { format!("THE QUESTION: {}\n", clip(&m.asked, 1500)) },
        clip(&m.said, 5000),
        can.text(),
        cx.render(),
    );
    let raw = crate::openai::generate_json(NEXT_STEP_SYSTEM, &prompt, "next_step").map_err(|e| println!("[next-step] model: {}", e.0)).ok()?;
    let thought: Thought = json_of(&raw).and_then(|v| serde_json::from_value(v).ok()).unwrap_or_default();
    println!("[next-step] {} {}: {} ({} people, {} items, {} candidates, pick {:?})", m.kind, m.key, clip(&thought.moment, 160), people.len(), cx.items.len(), thought.candidates.len(), thought.pick);
    let best = survivors(thought.candidates, thought.pick, &cx, &can, &decisions, now).into_iter().next()?;
    let offer = offer_of(&best, m.kind);
    println!("[next-step] offering {} for {}: {}", offer.kind, offer.person.as_deref().unwrap_or("-"), offer.question);
    Some(offer)
}

/// Every named prompt in this file, for the registry test.
#[cfg(test)]
pub(crate) fn named_prompts() -> Vec<String> {
    vec![WHO_SYSTEM.to_string(), NEXT_STEP_SYSTEM.to_string()]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cx() -> Context {
        Context {
            people: vec!["Harsh Mehta".into()],
            items: vec![
                Item { id: "P1".into(), person: Some("Harsh Mehta".into()), text: "reach them on X".into(), ..Default::default() },
                Item { id: "C1".into(), person: Some("Harsh Mehta".into()), text: "X chat".into(), chat: true, ..Default::default() },
                Item { id: "C2".into(), person: Some("Harsh Mehta".into()), text: "Email".into(), mail: true, ..Default::default() },
                Item { id: "L1".into(), person: Some("Harsh Mehta".into()), text: "the reader owes Harsh the requirements".into(), ..Default::default() },
                Item { id: "H1".into(), text: "writes requirements as a Google Doc".into(), ..Default::default() },
            ],
            made: vec![],
        }
    }

    fn cand() -> Cand {
        Cand {
            kind: "chat_message".into(),
            person: Some("Harsh Mehta".into()),
            trigger: "[L1]".into(),
            evidence: vec!["L1".into(), "C1".into()],
            channel: Some("C1".into()),
            likely: "very".into(),
            why: "You owe Harsh the requirements [L1].".into(),
            question: "Send them on X?".into(),
            choices: vec![ChoiceIn { label: "Draft it".into(), ask: Some("Draft a message to Harsh on X".into()), agent_kind: None }],
            ..Default::default()
        }
    }

    const ALL: Can = Can { gmail: true, drive: true, calendar: true, agents: false };

    /// Phase 2: an agent_work offer's yes starts one of
    /// their agents on the work, and only where agents are allowed.
    #[test]
    fn agent_work_starts_an_agent_and_needs_agents() {
        assert!(!ALL.allows("agent_work"));
        assert!(Can { agents: true, ..ALL }.allows("agent_work"));
        let c = Cand {
            kind: "agent_work".into(),
            why: "The signup bug has been open 3 days".into(),
            question: "Want me to have Code Helper fix the signup bug?".into(),
            choices: vec![
                ChoiceIn { label: "Fix it".into(), ask: Some("Fix the signup bug in the jellysync repo".into()), agent_kind: Some("code".into()) },
                ChoiceIn { label: "Look into it".into(), ask: Some("Find why sign-ups fail".into()), agent_kind: Some("whatever".into()) },
            ],
            ..Default::default()
        };
        let o = offer_of(&c, "brief");
        assert_eq!(o.choices[0].agent, Some(crate::offers::AgentStart { text: "Fix the signup bug in the jellysync repo".into(), kind: "code".into() }));
        assert_eq!(o.choices[1].agent.as_ref().map(|a| a.kind.as_str()), Some("research"), "an unknown kind is research");
        assert!(o.choices[2].agent.is_none(), "Not now starts nothing");
        let plain = offer_of(&Cand { kind: "email".into(), choices: vec![ChoiceIn { label: "Draft".into(), ask: Some("Draft it".into()), agent_kind: Some("code".into()) }], ..Default::default() }, "brief");
        assert!(plain.choices[0].agent.is_none(), "only agent_work starts an agent");
    }
    const NOW: i64 = 100 * DAY;

    #[test]
    fn a_step_with_real_proof_passes() {
        assert_eq!(refuse(&cand(), &cx(), &ALL, &[], NOW), None);
        let o = offer_of(&cand(), "answer");
        assert_eq!(o.why, "You owe Harsh the requirements.", "ids never reach the reader");
        assert_eq!(o.choices.last().unwrap().label, "Not now");
        assert_eq!(o.person.as_deref(), Some("Harsh Mehta"));
    }

    #[test]
    fn made_up_proof_is_refused() {
        let mut c = cand();
        c.evidence.push("M4".into());
        assert_eq!(refuse(&c, &cx(), &ALL, &[], NOW), Some("cites something that isn't there"));
        let mut c = cand();
        c.trigger = "L9".into();
        assert!(refuse(&c, &cx(), &ALL, &[], NOW).is_some());
        let mut c = cand();
        c.claims_habit = true;
        assert_eq!(refuse(&c, &cx(), &ALL, &[], NOW), Some("claims a habit without one"), "'you usually' needs a habit");
        c.habit = Some("L1".into());
        assert_eq!(refuse(&c, &cx(), &ALL, &[], NOW), Some("cites a habit that isn't there"), "a loop is not a habit");
        c.habit = Some("H1".into());
        assert_eq!(refuse(&c, &cx(), &ALL, &[], NOW), None);
        let mut c = cand();
        c.person = Some("Priya".into());
        assert_eq!(refuse(&c, &cx(), &ALL, &[], NOW), Some("a person not in the context"));
    }

    #[test]
    fn done_or_already_drafted_is_refused() {
        let mut c = cand();
        c.already_done = true;
        assert_eq!(refuse(&c, &cx(), &ALL, &[], NOW), Some("already done"));
        let mut x = cx();
        x.made.push(("Harsh Mehta".into(), "followup".into(), "ready".into(), NOW - DAY));
        assert_eq!(refuse(&cand(), &x, &ALL, &[], NOW), Some("Jelly already drafted it"));
        // Said not needed, or long ago: no longer covers it.
        x.made[0].2 = "dismissed".into();
        assert_eq!(refuse(&cand(), &x, &ALL, &[], NOW), None);
    }

    #[test]
    fn declined_lately_or_three_strikes_is_refused() {
        let d = |kind: &str, person: &str, state: &str, at: i64| OfferDecision { kind: kind.into(), person: Some(person.into()), state: state.into(), question: String::new(), at };
        let lately = vec![d("chat_message", "Harsh Mehta", "dismissed", NOW - 2 * DAY)];
        assert_eq!(refuse(&cand(), &cx(), &ALL, &lately, NOW), Some("turned down for them lately"));
        let long_ago = vec![d("chat_message", "Harsh Mehta", "dismissed", NOW - 20 * DAY)];
        assert_eq!(refuse(&cand(), &cx(), &ALL, &long_ago, NOW), None);
        let strikes = vec![d("chat_message", "A", "dismissed", NOW - 20 * DAY), d("chat_message", "B", "dismissed", NOW - 21 * DAY), d("chat_message", "C", "dismissed", NOW - 22 * DAY)];
        assert_eq!(refuse(&cand(), &cx(), &ALL, &strikes, NOW), Some("a kind the reader keeps turning down"));
        let mut once_taken = strikes.clone();
        once_taken.push(d("chat_message", "D", "taken", NOW - 25 * DAY));
        assert_eq!(refuse(&cand(), &cx(), &ALL, &once_taken, NOW), None, "taken even once: it still helps");
    }

    #[test]
    fn it_must_be_doable_and_go_where_they_talk() {
        let mut c = cand();
        c.kind = "doc".into();
        c.channel = None;
        assert_eq!(refuse(&c, &cx(), &Can::default(), &[], NOW), Some("Jelly can't do it now"));
        assert_eq!(refuse(&c, &cx(), &ALL, &[], NOW), None);
        let mut c = cand();
        c.channel = Some("C2".into());
        assert_eq!(refuse(&c, &cx(), &ALL, &[], NOW), Some("not a place the two talk"), "a chat message can't go to email");
        let mut c = cand();
        c.channel = None;
        assert_eq!(refuse(&c, &cx(), &ALL, &[], NOW), Some("no place to send it"));
        let mut c = cand();
        c.likely = "maybe".into();
        assert!(refuse(&c, &cx(), &ALL, &[], NOW).is_some(), "only what is very likely wanted");
    }

    #[test]
    fn no_pick_offers_nothing_and_taken_kinds_come_first() {
        assert!(survivors(vec![cand()], None, &cx(), &ALL, &[], NOW).is_empty());
        let mut doc = cand();
        doc.kind = "doc".into();
        doc.channel = None;
        let taken = vec![OfferDecision { kind: "doc".into(), person: None, state: "taken".into(), question: String::new(), at: NOW - DAY }];
        let out = survivors(vec![cand(), doc], Some(0), &cx(), &ALL, &taken, NOW);
        assert_eq!(out[0].kind, "doc");
        let out = survivors(vec![cand(), cand()], Some(1), &cx(), &ALL, &[], NOW);
        assert_eq!(out.len(), 2);
    }

    #[test]
    fn names_are_found_whole_in_any_script() {
        let known = vec![("Sinead Bhatt".to_string(), vec!["सिंधु".to_string()]), ("Will Turner".to_string(), vec![]), ("Mark".to_string(), vec![])];
        assert_eq!(named_in("सिंधु ने कहा था", &known), vec!["Sinead Bhatt".to_string()]);
        assert_eq!(named_in("Ask sinead bhatt about it", &known), vec!["Sinead Bhatt".to_string()]);
        assert!(named_in("I will mark it done", &known).is_empty(), "single Latin words are the model's to read");
        assert!(named_in("Sinead Bhattkar", &known).is_empty(), "whole words only");
    }

    #[test]
    fn ids_come_out_of_the_text() {
        assert_eq!(strip_refs("You owe him the sheet [L2] (see [C1])."), "You owe him the sheet.");
        assert_eq!(strip_refs("Keep [this] as is"), "Keep [this] as is");
        assert_eq!(strip_refs("You owe him the sheet — since Monday."), "You owe him the sheet, since Monday.");
    }
}
