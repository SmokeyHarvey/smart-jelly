//! Jelly takes the next step without being asked.
//!
//! Four moments, each looked at once:
//!
//!   * a call ends and the reader promised something on it: the follow-up
//!     email is drafted, with the Drive files they named attached;
//!   * someone promised the reader something and is past their time: a
//!     short nudge is drafted, where they promised (an email thread, or a
//!     chat app's message to copy and paste);
//!   * an invite or booking lands on top of another meeting: a reply
//!     offering free times is drafted;
//!   * a brief is written before a call (`meeting_brief.rs`): it joins
//!     the list.
//!
//! The rule: Jelly may read, look up, prepare and draft
//! on its own; NOTHING goes out without the reader's tap. Every draft is an
//! ordinary proposal card (`actions.rs`), in a chat of its own, shown on
//! the Home card "Jelly got these ready" and once in the notch. "Not
//! needed" twice for the same kind of thing with the same person, and
//! Jelly stops getting it ready for them.
//!
//! What counts as a promise is decided elsewhere (the commitments on a
//! call, the loops from chats); whether a follow-up is worth sending and
//! what it says is the model's call, from the reader's own words.

use chrono::{Datelike, Local, TimeZone};
use serde_json::{json, Value};
use tauri::{AppHandle, Emitter, Manager};

use crate::meeting_loops::Commitment;
use crate::storage::{MeetingForCommitments, NewReady, ReadyItem, ReadyQuote, Storage};

const DAY: i64 = 24 * 60 * 60_000;
/// "Not needed" this many times for a person, and that kind stops for them.
const DISMISSALS_TO_STOP: i64 = 2;
/// A promise with no time given is nudged after this long open.
const NO_DEADLINE_NUDGE_AFTER: i64 = 3 * DAY;
/// Promises older than this are left alone: a nudge weeks late reads odd.
const NUDGE_LOOKBACK: i64 = 7 * DAY;

/// On unless the reader turned it off.
pub fn enabled(storage: &Storage) -> bool {
    storage.get_bool_setting("jelly_initiative", true)
}

fn first_name(name: &str) -> String {
    name.split_whitespace().next().unwrap_or(name).to_string()
}

fn clock(ms: i64) -> String {
    Local.timestamp_millis_opt(ms).single().map(|t| t.format("%-I:%M %p").to_string()).unwrap_or_default()
}

fn day_and_clock(ms: i64) -> String {
    Local.timestamp_millis_opt(ms).single().map(|t| t.format("%a %-d %b, %-I:%M %p").to_string()).unwrap_or_default()
}

/// The model's JSON, or nothing.
fn ask_json(system: &str, prompt: &str) -> Option<Value> {
    let raw = crate::openai::generate_json(system, prompt, "initiative_draft").map_err(|e| println!("[initiative] model: {}", e.0)).ok()?;
    let json = match (raw.find('{'), raw.rfind('}')) {
        (Some(a), Some(b)) if b > a => &raw[a..=b],
        _ => return None,
    };
    serde_json::from_str(json).ok()
}

fn s(v: &Value, k: &str) -> String {
    v.get(k).and_then(|x| x.as_str()).map(str::trim).unwrap_or("").to_string()
}

/// The reader's name and how they write, for every draft.
fn writer(storage: &Storage) -> String {
    let name = storage.get_string_setting("user_name", "");
    let style = crate::procedural::dictation_block(storage);
    format!("THE READER: {}\n{style}", if name.trim().is_empty() { "(name unknown)" } else { name.trim() })
}

/// Someone's email: the calendar's attendee list for this call, a
/// Calendly booking, the booking mail, Google Contacts.
pub fn email_for(storage: &Storage, name: &str, code: Option<&str>, at_ms: i64) -> Option<String> {
    let first = first_name(name).to_lowercase();
    if first.is_empty() {
        return None;
    }
    if let Some(ev) = storage.gcal_event_for_call(code, at_ms) {
        let found = crate::meeting_brief::parse_attendees(&ev.attendees)
            .into_iter()
            .find(|a| a.name.to_lowercase().split_whitespace().next() == Some(first.as_str()))
            .and_then(|a| a.email);
        if found.is_some() {
            return found;
        }
    }
    storage
        .calendly_bookings_for(name)
        .into_iter()
        .find_map(|b| b.email)
        .or_else(|| crate::meeting_brief::invitee_email(storage, name))
        .or_else(|| storage.gcontact_email_for_name(name))
}

/// A chat of its own for one ready thing: Jelly's message first, unasked.
fn open_chat(app: &AppHandle, storage: &Storage, title: &str, message: &str) -> String {
    let now = crate::jobs::now_ms();
    let chat = storage.open_session("Smart Jelly", "chat", now);
    storage.close_session(&chat, now);
    storage.update_session_title(&chat, title);
    storage.insert_session_turn(&chat, "jelly", message);
    let _ = app.emit("chats-changed", ());
    chat
}

/// Records it, says so in the notch, and tells the Home card.
#[allow(clippy::too_many_arguments)]
fn announce(app: &AppHandle, storage: &Storage, new: &NewReady, notch_title: &str, notch_body: &str) -> Option<String> {
    let id = storage.insert_ready(new, crate::jobs::now_ms())?;
    let _ = app.emit("ready-changed", ());
    if let Some(chat) = new.chat_id {
        crate::notify::island_ready(app, notch_title, notch_body, chat, &id);
    }
    println!("[initiative] ready: {} ({})", new.title, new.kind);
    Some(id)
}

fn stopped_for(storage: &Storage, kind: &str, contact: &str) -> bool {
    storage.ready_dismissals(kind, contact, crate::jobs::now_ms() - 30 * DAY) >= DISMISSALS_TO_STOP
}

// ---- after a call --------------------------------------------------------------------------

const FOLLOWUP_SYSTEM: &str = crate::named_prompt!("initiative.followup_system", "You write the follow-up after a call, for the reader to send to the other person. They review it before anything is sent. You are given what the reader promised on the call (with their exact words), what the other person promised, the end of the transcript, WHERE THEY TALK, and FILES the reader has that might be what they promised to send.\n\
Rules:\n\
- worth_sending is false when nothing the reader promised is for this person (a promise to do something themselves, or nothing to send or confirm); then leave the rest empty.\n\
- The email: a short greeting with their first name, one line of thanks, then exactly what the reader promised, delivered or confirmed, then a one-line close and the reader's first name. Under 90 words. No fluff, no \"I hope this finds you well\".\n\
- attach: the ids of files from FILES that are clearly what the reader promised to send (a \"pricing sheet\" promise and a file named \"Pricing\"); none when unsure. The body mentions attached files only if attach is not empty; when a promised file is not attached, the body does not claim it is.\n\
- Never invent a fact, number, date or file. Write in the language the call was in, unless the call was mostly English.\n\
- why: one line for the reader, naming what they promised (\"you said you'd send the pricing sheet and the case study by Friday\").\n\
- channel: the id from WHERE THEY TALK to send it in: where the two of them actually talk now. Email when files are attached, when email is where they talk, or when nothing else is known. In a chat the body is a short chat message in the reader's way of writing there (no greeting line, no sign-off), and attach stays empty.\n\
THEIR CARD, when given, is what is known about them: follow every note from the reader in it, write in the language it says, and say he or she only as its pronoun says; with no pronoun, use their name.\n\
Answer JSON: {\"worth_sending\": true|false, \"channel\": \"id\", \"subject\": \"...\", \"body\": \"...\", \"attach\": [\"file id\"], \"why\": \"...\"}");

/// Words worth looking for in Drive: from what was promised.
fn file_words(text: &str) -> Vec<String> {
    const SKIP: &[&str] = &["send", "share", "will", "with", "them", "that", "this", "your", "their", "after", "before", "about", "today", "tomorrow", "friday", "monday", "week", "call", "email", "over", "once", "back", "have", "from", "into", "what"];
    let mut out: Vec<String> = Vec::new();
    for w in text.split(|c: char| !c.is_alphanumeric()).map(|w| w.to_lowercase()) {
        if w.chars().count() >= 4 && !SKIP.contains(&w.as_str()) && !out.contains(&w) {
            out.push(w);
        }
    }
    out.truncate(8);
    out
}

/// Who a call's follow-up is for. The people in the call decide: a name
/// from the transcript counts only when it is one of them. With nobody
/// listed, a name counts only when memory already knows that person
/// (a name heard once in a call with someone else once became the person
/// the follow-up was written to).
fn followup_person(named: Option<String>, roster: &[String], known: impl Fn(&str) -> bool) -> Option<String> {
    if roster.is_empty() {
        return named.filter(|n| known(n));
    }
    named
        .and_then(|n| roster.iter().find(|r| crate::resolution::same_person(r, &n)).cloned())
        .or_else(|| (roster.len() == 1).then(|| roster[0].clone()))
}

/// After a call's commitments are read (`meeting_loops::scan`): the
/// follow-up email, when the reader promised the other person something.
pub fn after_call(app: &AppHandle, storage: &Storage, m: &MeetingForCommitments, found: &[Commitment], roster: &[String]) {
    if !enabled(storage) {
        return;
    }
    let key = format!("followup:{}", m.id);
    if storage.ready_exists(&key) {
        return;
    }
    let now = crate::jobs::now_ms();
    let yours: Vec<&Commitment> = found.iter().filter(|c| c.yours).collect();
    let who = followup_person(yours.iter().find_map(|c| c.contact.clone()), roster, |n| storage.find_person_by_name(n).is_some());
    let (Some(who), false) = (who, yours.is_empty()) else {
        storage.mark_ready_skipped("followup", &key, now);
        return;
    };
    if stopped_for(storage, "followup", &who) {
        storage.mark_ready_skipped("followup", &key, now);
        return;
    }
    let email = email_for(storage, &who, m.code.as_deref(), m.ended_at - 15 * 60_000);
    let mut files: Vec<crate::storage::GdriveFile> = Vec::new();
    for w in file_words(&yours.iter().map(|c| c.description.as_str()).collect::<Vec<_>>().join(" ")) {
        for f in storage.gdrive_list(None, Some(&w), 4).1 {
            if !files.iter().any(|x| x.id == f.id) {
                files.push(f);
            }
        }
    }
    files.truncate(12);
    let listed: Vec<String> = files.iter().map(|f| format!("{} | {} | {} | modified {}", f.id, f.name, f.mime, day_and_clock(f.modified_ms))).collect();
    let tail: String = {
        let t = m.transcript.trim();
        let start = t.char_indices().rev().nth(3500).map(|(i, _)| i).unwrap_or(0);
        t[start..].to_string()
    };
    let promised = |cs: &[&Commitment]| cs.iter().map(|c| format!("- {} (said: \"{}\"){}", c.description, c.quote, c.deadline.as_deref().map(|d| format!(", by {d}")).unwrap_or_default())).collect::<Vec<_>>().join("\n");
    let theirs: Vec<&Commitment> = found.iter().filter(|c| !c.yours).collect();
    let channels = channels_with(storage, &who, email.as_deref(), m.ended_at - 30 * DAY);
    crate::person_card::fresh(storage, &who, now);
    let prompt = format!(
        "{}\n{}THE CALL: {} {}, ended {}\nTHE OTHER PERSON: {who}\nWHAT THE READER PROMISED:\n{}\nWHAT THEY PROMISED:\n{}\nFILES:\n{}\nWHERE THEY TALK:\n{}\nEND OF THE TRANSCRIPT:\n{tail}",
        writer(storage),
        crate::person_card::text_for(storage, &who),
        m.service,
        m.title.as_deref().unwrap_or(""),
        day_and_clock(m.ended_at),
        promised(&yours),
        if theirs.is_empty() { "(nothing)".into() } else { promised(&theirs) },
        if listed.is_empty() { "(none found)".into() } else { listed.join("\n") },
        if channels.is_empty() { format!("[mail] Email{} (nothing yet)", email.as_deref().map(|e| format!(" with {e}")).unwrap_or_else(|| ", address not known".into())) } else { channels_text(&channels) },
    );
    let Some(v) = ask_json(FOLLOWUP_SYSTEM, &prompt) else {
        // Not marked: the model was unreachable; meeting_loops won't call
        // again for this call, so mark it rather than retry forever.
        storage.mark_ready_skipped("followup", &key, now);
        return;
    };
    if !v.get("worth_sending").and_then(|x| x.as_bool()).unwrap_or(false) || s(&v, "body").is_empty() {
        storage.mark_ready_skipped("followup", &key, now);
        println!("[initiative] call {}: no follow-up worth sending", m.id);
        return;
    }
    let picked: Vec<Value> = v
        .get("attach")
        .and_then(|a| a.as_array())
        .into_iter()
        .flatten()
        .filter_map(|id| id.as_str())
        .filter_map(|id| files.iter().find(|f| f.id == id))
        .map(|f| json!({ "id": f.id, "name": f.name, "mime": f.mime }))
        .collect();
    let subject = { let x = s(&v, "subject"); if x.is_empty() { format!("Following up on our call") } else { x } };
    let body = s(&v, "body");
    let to: Vec<String> = email.iter().cloned().collect();
    let why = { let w = s(&v, "why"); if w.is_empty() { format!("From your {} call.", clock(m.ended_at)) } else { format!("From your {} call: {w}", clock(m.ended_at)) } };
    let mut message = format!("Your call with {who} ended at {}. {} So I drafted the follow-up", clock(m.ended_at), sentence(&s(&v, "why")));
    message.push_str(match picked.len() {
        0 => ".",
        1 => " and attached the file from your Drive.",
        _ => " and attached the files from your Drive.",
    });
    if email.is_none() {
        message.push_str(&format!(" I couldn't find {}'s email address: add it in the panel before sending.", first_name(&who)));
    }
    // In a chat where they talk now, when the model picked one and no file
    // has to go with it.
    let in_chat = channels.iter().find(|c| c.id == s(&v, "channel") && matches!(c.to, Route::Chat { .. })).filter(|_| picked.is_empty()).cloned();
    if let Some(c) = &in_chat {
        message = format!("Your call with {who} ended at {}. {} So I drafted the follow-up for your {} chat, where you two talk now.", clock(m.ended_at), sentence(&s(&v, "why")), c.app);
    }
    let chat = open_chat(app, storage, &format!("Follow-up to {}", first_name(&who)), &message);
    let card = match &in_chat {
        Some(Channel { app: chat_app_name, to: Route::Chat { url, open_app }, .. }) => crate::actions::propose_unasked(
            &chat,
            "message",
            format!("{chat_app_name} · to {who}"),
            body.clone(),
            json!({ "to": who, "app": chat_app_name, "url": url, "open_app": open_app, "text": body }),
        ),
        _ => crate::actions::propose_unasked(
            &chat,
            "email",
            format!("Email to {} · {subject}", if to.is_empty() { who.clone() } else { to.join(", ") }),
            format!("To: {}\nSubject: {subject}\n\n{body}", to.join(", ")),
            json!({ "to": to, "subject": subject, "body": body, "attach": picked }),
        ),
    };
    let quotes: Vec<ReadyQuote> = found
        .iter()
        .take(4)
        .map(|c| ReadyQuote { who: if c.yours { "You".into() } else { first_name(c.contact.as_deref().unwrap_or(&who)) }, text: c.quote.clone() })
        .collect();
    let title = format!("Follow-up to {who}");
    announce(
        app,
        storage,
        &NewReady {
            kind: "followup",
            ref_key: &key,
            title: &title,
            why: &why,
            source: &in_chat.as_ref().map(|c| c.app.to_lowercase()).unwrap_or_else(|| "gmail".into()),
            contact: Some(&who),
            chat_id: Some(&chat),
            action: Some(&serde_json::to_value(&card).unwrap_or(Value::Null)),
            quotes: &quotes,
        },
        &format!("Follow-up ready for {}", first_name(&who)),
        &format!("From your {} call · tap to review", clock(m.ended_at)),
    );
}

/// "you said you'd send it" -> "You said you'd send it."
fn sentence(why: &str) -> String {
    let w = why.trim().trim_end_matches('.');
    if w.is_empty() {
        return String::new();
    }
    let mut c = w.chars();
    let first = c.next().map(|f| f.to_uppercase().collect::<String>()).unwrap_or_default();
    format!("{first}{}.", c.as_str())
}

// ---- someone is late ------------------------------------------------------------------------

const NUDGE_SYSTEM: &str = crate::named_prompt!("initiative.nudge_system", "Someone promised the reader something and the time they gave has passed (or, with no time given, days have). Draft a reminder for the reader to review. You see the promise and WHERE THEY TALK: every place the reader and this person talk (chats in any app, and email), each with an id and its latest lines, newest last, with dates.\n\
Decide, from those lines, never from habit:\n\
- needed: false when anything after the promise settles it or makes a nudge wrong: they delivered it or answered about it, they gave a new time that hasn't passed, the reader already chased it, the two are talking about it right now, or the conversation moved on in a way that makes it stale. true only when it is still owed and nothing since says otherwise. When unsure, false.\n\
- channel: the id of the place to send it: where the two of them actually talk now (the most recent real back-and-forth), not where the promise happened to be made. Email only when email is where they talk, or the promise sits in an email thread nothing has replaced.\n\
- text: the nudge. A chat: one or two short sentences, written the way the reader writes in THAT chat (same language and same script: a mix of languages written in Latin letters stays that way), fitting the conversation where it left off, no greeting line and no sign-off. An email: their first name, the nudge in under 60 words, the reader's first name. Warm, never passive-aggressive; name the thing in plain words; ask when it might come or if anything is blocking. Never invent a detail.\n\
- subject: for an email.\n\
THEIR CARD, when given, is what is known about them: follow every note from the reader in it (\"use WhatsApp\" decides the channel), write in the language it says, and say he or she only as its pronoun says; with no pronoun, use their name.\n\
- reason: one short line for the reader on what you saw (\"You talk on WhatsApp now; nothing about the feedback since the call.\" or why no nudge).\n\
Answer JSON: {\"needed\": true|false, \"channel\": \"id\", \"text\": \"...\", \"subject\": \"...\", \"reason\": \"...\"}");

/// One place the reader and someone talk: a chat in some app, or email.
#[derive(Clone, Debug)]
pub(crate) struct Channel {
    pub(crate) id: String,
    /// "WhatsApp", "X", "Email".
    pub(crate) app: String,
    pub(crate) label: String,
    pub(crate) last_at: i64,
    pub(crate) lines: Vec<String>,
    pub(crate) to: Route,
}

#[derive(Clone, Debug)]
pub(crate) enum Route {
    Chat { url: Option<String>, open_app: Option<String> },
    Mail { email: String, thread: Option<(String, String)>, subject: Option<String> },
}

fn clip(t: &str, n: usize) -> String {
    let t = t.replace('\n', " ");
    if t.chars().count() <= n { t } else { format!("{}…", t.chars().take(n).collect::<String>()) }
}

/// Everywhere the reader and this person talk, with what was said lately
/// (a nudge goes where they talk now, not to mail by default): their
/// one-to-one chats in any app, and their email.
/// Most recent first.
pub(crate) fn channels_with(storage: &Storage, name: &str, email: Option<&str>, since: i64) -> Vec<Channel> {
    let first = first_name(name);
    let mut out: Vec<Channel> = Vec::new();
    for c in storage
        .conversations_titled(name)
        .into_iter()
        .filter(|c| !c.is_group && !crate::storage::is_mail_or_page_conversation(&c.app_name, &c.title))
        .take(3)
    {
        let site = crate::conversations::site_from_url_or_title(c.url.as_deref(), &c.title);
        let app = site.map(str::to_string).unwrap_or_else(|| c.app_name.clone());
        let lines: Vec<String> = storage
            .conversation_lines(&c.id, 16)
            .into_iter()
            .map(|l| format!("{} {}: {}", day_and_clock(l.ts_utc), if l.direction == "outgoing" { "Reader".to_string() } else { l.sender.clone().unwrap_or_else(|| first.clone()) }, clip(&l.text, 240)))
            .collect();
        out.push(Channel {
            id: format!("c{}", out.len() + 1),
            label: format!("{app} chat \"{}\"", c.title),
            app,
            last_at: c.last_message_at,
            lines,
            to: Route::Chat { url: c.url.clone().filter(|u| u.starts_with("http")), open_app: site.is_none().then(|| c.app_name.clone()) },
        });
    }
    if let Some(email) = email.filter(|e| e.contains('@')) {
        let mails = storage.gmail_recent(since, Some(email), 6);
        let newest = mails.first();
        let lines: Vec<String> = mails
            .iter()
            .rev()
            .map(|e| {
                let from = mail_from(&e.content).map(|(n, a)| if a.eq_ignore_ascii_case(email) { if n.is_empty() { first.clone() } else { n } } else { "Reader".into() }).unwrap_or_default();
                let body: String = e.content.lines().skip_while(|l| !l.trim().is_empty()).collect::<Vec<_>>().join(" ");
                format!("{} {from}: [{}] {}", day_and_clock(e.ts_utc), mail_subject(&e.content).unwrap_or_default(), clip(body.trim(), 200))
            })
            .collect();
        out.push(Channel {
            id: "mail".into(),
            app: "Email".into(),
            label: format!("Email with {email}"),
            last_at: newest.map(|e| e.ts_utc).unwrap_or(0),
            lines,
            to: Route::Mail { email: email.to_string(), thread: newest.and_then(|e| storage.gmail_ids_for_event(e.id)), subject: newest.and_then(|e| mail_subject(&e.content)) },
        });
    }
    out.sort_by_key(|c| std::cmp::Reverse(c.last_at));
    out
}

pub(crate) fn channels_text(channels: &[Channel]) -> String {
    channels
        .iter()
        .map(|c| {
            let last = if c.last_at > 0 { format!("last message {}", day_and_clock(c.last_at)) } else { "nothing yet".to_string() };
            let lines = if c.lines.is_empty() { "  (no messages read)".to_string() } else { c.lines.iter().map(|l| format!("  {l}")).collect::<Vec<_>>().join("\n") };
            format!("[{}] {} ({last})\n{lines}", c.id, c.label)
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Chat apps Smart Jelly reads but can't send in: the nudge is copied
/// and the chat opened.
const CHAT_APPS: &[&str] = &["WhatsApp", "X", "Telegram", "Slack", "LinkedIn", "Messages", "Discord", "Signal", "Microsoft Teams", "Instagram", "Messenger"];

pub fn chat_app(source_site: Option<&str>, app: &str) -> Option<&'static str> {
    let pick = |n: &str| CHAT_APPS.iter().find(|c| c.eq_ignore_ascii_case(n.trim())).copied();
    source_site.and_then(pick).or_else(|| pick(app))
}

/// When a promise is late: its deadline, else the time its words name
/// ("tonight"), else three days after it was made.
pub fn due_at(deadline_ts: Option<i64>, deadline_label: Option<&str>, created_at: i64) -> i64 {
    deadline_ts
        .or_else(|| deadline_label.and_then(|l| crate::tasks::parse_deadline_exact(l, created_at)))
        .unwrap_or(created_at + NO_DEADLINE_NUDGE_AFTER)
}

/// "From: Sidney Rao <sidney@example.com>" in a synced mail's text.
fn mail_from(content: &str) -> Option<(String, String)> {
    let line = content.lines().find(|l| l.starts_with("From:"))?.trim_start_matches("From:").trim();
    let (name, rest) = match line.rfind('<') {
        Some(i) => (line[..i].trim().trim_matches('"').to_string(), &line[i + 1..]),
        None => (String::new(), line),
    };
    let email = rest.trim_end_matches('>').trim().to_string();
    email.contains('@').then_some((name, email))
}

fn mail_subject(content: &str) -> Option<String> {
    content.lines().find(|l| l.starts_with("Subject:")).map(|l| l.trim_start_matches("Subject:").trim().to_string()).filter(|s| !s.is_empty())
}

fn nudges(app: &AppHandle, storage: &Storage) {
    let now = crate::jobs::now_ms();
    for t in storage.list_tasks() {
        if t.kind != "followup" || t.status != "open" || t.snoozed_until.is_some_and(|u| u > now) {
            continue;
        }
        let Some(who) = t.contact.clone().filter(|c| !c.trim().is_empty()) else { continue };
        let due = due_at(t.deadline_ts, t.deadline_label.as_deref(), t.created_at);
        // Late, by half an hour at least, and not by weeks.
        if due > now - 30 * 60_000 || due < now - NUDGE_LOOKBACK {
            continue;
        }
        let key = format!("nudge:{}", t.id);
        if storage.ready_exists(&key) {
            continue;
        }
        if stopped_for(storage, "nudge", &who) {
            storage.mark_ready_skipped("nudge", &key, now);
            continue;
        }
        nudge_one(app, storage, &t, &who, &key, due);
        // One per pass: each is a model call, and the reader reads them one at a time.
        return;
    }
}

fn nudge_one(app: &AppHandle, storage: &Storage, t: &crate::storage::Task, who: &str, key: &str, due: i64) {
    let now = crate::jobs::now_ms();
    let source = storage.task_source_event(&t.id);
    let origin = storage.task_origin(&t.id);
    let src_url = source.as_ref().and_then(|(_, _, url, _)| url.clone());
    // The site in the capture's own URL counts too: a promise read on X in
    // Chrome with no site recorded on the loop was announced as "In your
    // email" when there was no mail from that person at all.
    let promised_in = chat_app(t.source_site.as_deref(), &t.source_app_name)
        .or_else(|| src_url.as_deref().and_then(crate::conversations::site_from_url).and_then(|s| chat_app(Some(s), "")));
    // The promise's own mail thread, when it was made in mail.
    let from_mail = source.as_ref().filter(|(_, _, _, app)| app == "Gmail").and_then(|(id, content, _, _)| {
        let (_, email) = mail_from(content)?;
        Some((email, storage.gmail_ids_for_event(*id), mail_subject(content)))
    });
    let email = from_mail.as_ref().map(|m| m.0.clone()).or_else(|| email_for(storage, who, None, t.created_at));
    let mut channels = channels_with(storage, who, email.as_deref(), t.created_at - 30 * DAY);
    if let Some((_, ids, subject)) = &from_mail {
        for c in channels.iter_mut() {
            if let Route::Mail { thread, subject: subj, .. } = &mut c.to {
                if ids.is_some() {
                    *thread = ids.clone();
                }
                if subject.is_some() {
                    *subj = subject.clone();
                }
            }
        }
    }
    // A chat the promise was made in that isn't titled with their name.
    if let (Some(app_name), Some((_, _, url, _))) = (promised_in, source.as_ref()) {
        if !channels.iter().any(|c| c.app.eq_ignore_ascii_case(app_name)) {
            channels.push(Channel {
                id: format!("c{}", channels.len() + 1),
                app: app_name.to_string(),
                label: format!("{app_name} chat where it was promised"),
                last_at: t.created_at,
                lines: Vec::new(),
                to: Route::Chat { url: url.clone().filter(|u| u.starts_with("http")), open_app: t.source_site.is_none().then(|| t.source_app_name.clone()) },
            });
        }
    }
    if channels.is_empty() {
        storage.mark_ready_skipped("nudge", key, now);
        println!("[initiative] no nudge for {who}: no chat or email with them is known");
        return;
    }
    let quote = clean_quote(&t.source_line.clone().unwrap_or_default());
    let opening = where_promised(origin.as_deref(), promised_in, t.source_site.as_deref(), &t.source_app_name, src_url.as_deref());
    let place = lower_first(&opening);
    crate::person_card::fresh(storage, who, now);
    let prompt = format!(
        "{}\n{}NOW: {}\nTHE PERSON: {who}\nWHAT THEY PROMISED: {}\nTHEIR WORDS: \"{quote}\"\nWHERE AND WHEN: {place}, {}\nTHE TIME THEY GAVE: {}\nWHERE THEY TALK:\n{}",
        writer(storage),
        crate::person_card::text_for(storage, who),
        day_and_clock(now),
        t.description,
        day_and_clock(t.created_at),
        t.deadline_label.clone().unwrap_or_else(|| format!("none given (it is {} days now)", (now - t.created_at) / DAY)),
        channels_text(&channels),
    );
    let Some(v) = ask_json(NUDGE_SYSTEM, &prompt) else { return };
    let reason = s(&v, "reason");
    let text = s(&v, "text");
    if !v.get("needed").and_then(|x| x.as_bool()).unwrap_or(false) || text.is_empty() {
        storage.mark_ready_skipped("nudge", key, now);
        println!("[initiative] no nudge for {who}: {reason}");
        return;
    }
    let picked = s(&v, "channel");
    let chan = channels.iter().find(|c| c.id == picked).unwrap_or(&channels[0]).clone();
    let first = first_name(who);
    let where_to = match &chan.to {
        Route::Chat { .. } => format!("your {} chat", chan.app),
        Route::Mail { .. } => "an email".to_string(),
    };
    let message = nudge_message(
        &first,
        &quote,
        &t.description,
        &opening,
        t.deadline_ts.is_some() || t.deadline_label.is_some(),
        (now - t.created_at) / DAY,
        &where_to,
        &reason,
    );
    // Where it came from, every time: otherwise the reader cannot tell.
    let message = format!("{message}\n\n{}", evidence_line(&opening, t.source_window_title.as_deref(), t.created_at, src_url.as_deref()));
    let chat_id = open_chat(app, storage, &format!("Nudge to {first}"), &message);
    let card = match &chan.to {
        Route::Chat { url, open_app } => crate::actions::propose_unasked(
            &chat_id,
            "message",
            format!("{} · to {who}", chan.app),
            text.clone(),
            json!({ "to": who, "app": chan.app, "url": url, "open_app": open_app, "text": text }),
        ),
        Route::Mail { email, thread, subject } => {
            let subject = match subject {
                Some(sub) if sub.to_lowercase().starts_with("re:") => sub.clone(),
                Some(sub) => format!("Re: {sub}"),
                None => {
                    let x = s(&v, "subject");
                    if x.is_empty() { format!("Following up: {}", t.description) } else { x }
                }
            };
            let thread = thread.clone().map(|(message_id, thread_id)| json!({ "message_id": message_id, "thread_id": thread_id }));
            crate::actions::propose_unasked(
                &chat_id,
                "email",
                format!("Email to {email} · {subject}"),
                format!("To: {email}\nSubject: {subject}\n\n{text}"),
                json!({ "to": [email], "subject": subject, "body": text, "thread": thread }),
            )
        }
    };
    let source_mark = match &chan.to {
        Route::Chat { .. } => chan.app.to_lowercase(),
        Route::Mail { .. } => "gmail".to_string(),
    };
    let quotes: Vec<ReadyQuote> = if quote.is_empty() { Vec::new() } else { vec![ReadyQuote { who: first.clone(), text: quote.clone() }] };
    let title = format!("A nudge to {who}");
    let said = if quote.is_empty() { sentence(&t.description) } else { format!("{first} said “{}”.", quote.trim().trim_end_matches('.')) };
    let why = if reason.is_empty() { format!("{said} Nothing has come yet.") } else { format!("{said} {}", sentence(&reason)) };
    announce(
        app,
        storage,
        &NewReady { kind: "nudge", ref_key: key, title: &title, why: &why, source: &source_mark, contact: Some(who), chat_id: Some(&chat_id), action: Some(&serde_json::to_value(&card).unwrap_or(Value::Null)), quotes: &quotes },
        &format!("Nudge ready for {first}"),
        &format!("For {where_to} · tap to review"),
    );
}

/// What Jelly says above a nudge: where they promised, their own words,
/// how late it is, where the nudge goes and why.
#[allow(clippy::too_many_arguments)]
fn nudge_message(first: &str, quote: &str, description: &str, place: &str, had_time: bool, days: i64, where_to: &str, reason: &str) -> String {
    let said = if quote.trim().is_empty() {
        format!("{place}, {first} promised this: {}.", lower_first(description))
    } else {
        format!("{place}, {first} said “{}”.", quote.trim().trim_end_matches('.'))
    };
    let late = if had_time {
        "It's past the time they gave".to_string()
    } else {
        format!("It's been {} day{}", days.max(1), if days.max(1) == 1 { "" } else { "s" })
    };
    let mut out = format!("{said} {late}, so I drafted a short nudge for {where_to}.");
    if !reason.trim().is_empty() {
        out.push(' ');
        out.push_str(&sentence(reason));
    }
    out
}

/// How a nudge names where the promise was made. Mail only when it was
/// mail; otherwise the chat app, the site, or the app it was read in.
fn where_promised(origin: Option<&str>, promised_in: Option<&str>, site: Option<&str>, app: &str, url: Option<&str>) -> String {
    if origin == Some("call") {
        return "On your call".into();
    }
    if let Some(a) = promised_in {
        return format!("On {a}");
    }
    let from_url = url.and_then(crate::conversations::site_from_url);
    let mailish = |n: &str| ["gmail", "mail", "outlook", "spark", "superhuman", "mimestream"].contains(&n.trim().to_lowercase().as_str());
    if site.is_some_and(mailish) || mailish(app) || from_url.is_some_and(mailish) {
        return "In your email".into();
    }
    let name = site.or(from_url).unwrap_or(app).trim();
    if name.is_empty() { "In a message".into() } else { format!("In {name}") }
}

/// The source of a nudge in one line: where, which conversation, when, and
/// a link to open it when there is one.
fn evidence_line(opening: &str, thread: Option<&str>, at: i64, url: Option<&str>) -> String {
    let place = opening.trim_start_matches("On ").trim_start_matches("In ").trim_start_matches("your ");
    let mut out = format!("Source: {place}");
    if let Some(t) = thread.map(str::trim).filter(|t| !t.is_empty()) {
        out.push_str(&format!(" · “{t}”"));
    }
    out.push_str(&format!(" · {}", day_and_clock(at)));
    if let Some(u) = url.filter(|u| u.starts_with("http")) {
        out.push_str(&format!(" · [Open it]({u})"));
    }
    out
}

/// A quote without the capture's row label in front ("G5: …", from how X
/// lists messages) or the quotation marks around it.
fn clean_quote(q: &str) -> String {
    let t = q.trim().trim_matches(|c| c == '"' || c == '\u{201c}' || c == '\u{201d}').trim();
    let mut chars = t.char_indices();
    let mut cut = 0;
    if let Some((_, c0)) = chars.next() {
        if c0.is_ascii_uppercase() {
            let rest: String = t[1..].chars().take_while(|c| c.is_ascii_digit()).collect();
            if !rest.is_empty() && rest.len() <= 3 && t[1 + rest.len()..].starts_with(':') {
                cut = 1 + rest.len() + 1;
            }
        }
    }
    t[cut..].trim().trim_matches(|c| c == '"' || c == '\u{201c}' || c == '\u{201d}').trim().to_string()
}

fn lower_first(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        Some(f) => format!("{}{}", f.to_lowercase(), c.as_str()).trim_end_matches('.').to_string(),
        None => String::new(),
    }
}

// ---- an invite on top of another meeting ---------------------------------------------------------

const CLASH_SYSTEM: &str = crate::named_prompt!("initiative.clash_system", "You write the reader's reply to THE INVITE, a meeting invite or booking that clashes with another meeting they already have. Thank them, say the time doesn't work (never say what the other meeting is), offer the FREE TIMES TO OFFER, in the order given, and ask which suits them. Under 70 words, their first name at the start, the reader's first name at the end. Never invent a time. Answer JSON: {\"subject\": \"...\", \"body\": \"...\"}");

/// Free half-hours near `start`: working hours (10:00 to 18:30), not
/// before `not_before`, clear of every busy span, an hour apart.
pub fn free_slots(start: i64, not_before: i64, busy: &[(i64, i64)], want: usize) -> Vec<i64> {
    let len = 30 * 60_000;
    let Some(day0) = Local.timestamp_millis_opt(start).single() else { return Vec::new() };
    let mut candidates: Vec<i64> = Vec::new();
    for d in 0..4 {
        let day = day0.date_naive() + chrono::Duration::days(d);
        if matches!(day.weekday(), chrono::Weekday::Sat | chrono::Weekday::Sun) {
            continue;
        }
        for half in 20..37 {
            let (h, m) = (half / 2, (half % 2) * 30);
            if let Some(t) = day.and_hms_opt(h, m, 0).and_then(|n| Local.from_local_datetime(&n).single()) {
                candidates.push(t.timestamp_millis());
            }
        }
    }
    candidates.retain(|&c| c >= not_before && (c - start).abs() >= len && !busy.iter().any(|&(b0, b1)| c < b1 && c + len > b0));
    candidates.sort_by_key(|&c| ((c - start).abs(), c));
    let mut out: Vec<i64> = Vec::new();
    for c in candidates {
        if out.iter().all(|&o| (o - c).abs() >= 60 * 60_000) {
            out.push(c);
        }
        if out.len() == want {
            break;
        }
    }
    out.sort();
    out
}

fn clashes(app: &AppHandle, storage: &Storage) {
    let now = crate::jobs::now_ms();
    for (id, description, contact, start, _created, app_name) in storage.new_upcoming_meetings(now - 2 * DAY, now) {
        let key = format!("clash:{id}");
        if storage.ready_exists(&key) {
            continue;
        }
        let end = start + 30 * 60_000;
        let who = contact.clone().unwrap_or_else(|| description.trim_start_matches("Call with ").to_string());
        let first = first_name(&who).to_lowercase();
        let events = storage.gcal_events_between(start - 4 * DAY, start + 4 * DAY);
        let same_meeting = |e: &crate::storage::GcalEvent| {
            (e.start_ms - start).abs() < 60_000 && (e.title.to_lowercase().contains(&first) || e.attendees.to_lowercase().contains(&first) || e.description.to_lowercase().contains(&first))
        };
        let live = |e: &&crate::storage::GcalEvent| !e.all_day && e.my_response.as_deref() != Some("declined");
        let mut other: Option<(String, i64)> = events
            .iter()
            .filter(live)
            .filter(|e| !same_meeting(e) && e.start_ms < end && e.end_ms > start)
            .map(|e| (e.title.clone(), e.start_ms))
            .next();
        if other.is_none() {
            other = storage
                .meetings_overlapping(start, end, &id)
                .into_iter()
                .filter(|(_, _, c, s)| !((s - start).abs() < 60_000 && c.as_deref().map(first_name).map(|f| f.to_lowercase()) == Some(first.clone())))
                .map(|(_, d, _, s)| (d, s))
                .next();
        }
        let Some((other_title, other_start)) = other else {
            storage.mark_ready_skipped("clash", &key, now);
            continue;
        };
        let mut busy: Vec<(i64, i64)> = events.iter().filter(live).filter(|e| !same_meeting(e)).map(|e| (e.start_ms, e.end_ms)).collect();
        busy.extend(storage.meetings_overlapping(start - 4 * DAY, start + 4 * DAY, &id).into_iter().map(|(_, _, _, s)| (s, s + 30 * 60_000)));
        let slots = free_slots(start, now + 2 * 60 * 60_000, &busy, 3);
        if slots.is_empty() {
            storage.mark_ready_skipped("clash", &key, now);
            continue;
        }
        // Who to answer: the invite's sender (in its thread), else the person.
        let source = storage.task_source_event(&id);
        let mail = source.as_ref().and_then(|(eid, content, _, _)| Some((mail_from(content)?, storage.gmail_ids_for_event(*eid), mail_subject(content))));
        let (email, thread, subject_hint) = match mail {
            Some(((_, email), ids, subject)) => (Some(email), ids, subject),
            None => (email_for(storage, &who, None, start), None, None),
        };
        let offered: Vec<String> = slots.iter().map(|&t| day_and_clock(t)).collect();
        let prompt = format!(
            "{}\nTHE INVITE: {description} on {} (from {app_name})\nTHEY: {who}\nFREE TIMES TO OFFER:\n{}",
            writer(storage),
            day_and_clock(start),
            offered.iter().map(|o| format!("- {o}")).collect::<Vec<_>>().join("\n")
        );
        let Some(v) = ask_json(CLASH_SYSTEM, &prompt) else { return };
        let body = s(&v, "body");
        if body.is_empty() {
            storage.mark_ready_skipped("clash", &key, now);
            continue;
        }
        let subject = match subject_hint {
            Some(sub) if sub.to_lowercase().starts_with("re:") => sub,
            Some(sub) => format!("Re: {sub}"),
            None => { let x = s(&v, "subject"); if x.is_empty() { "About our meeting time".to_string() } else { x } }
        };
        let when = day_and_clock(start);
        let alt = match offered.len() {
            1 => offered[0].clone(),
            _ => format!("{} or {}", offered[..offered.len() - 1].join(", "), offered[offered.len() - 1]),
        };
        let message = format!(
            "{who}'s invite for {when} lands on top of “{other_title}” at {}. I drafted a reply offering {alt}. Nothing goes out until you send it.",
            clock(other_start)
        );
        let chat_id = open_chat(app, storage, &format!("Clash with {}", first_name(&who)), &message);
        let to: Vec<String> = email.into_iter().collect();
        let thread = thread.map(|(message_id, thread_id)| json!({ "message_id": message_id, "thread_id": thread_id }));
        let card = crate::actions::propose_unasked(
            &chat_id,
            "email",
            format!("Email to {} · {subject}", if to.is_empty() { who.clone() } else { to.join(", ") }),
            format!("To: {}\nSubject: {subject}\n\n{body}", to.join(", ")),
            json!({ "to": to, "subject": subject, "body": body, "thread": thread }),
        );
        let title = format!("{}'s invite for {}", who, Local.timestamp_millis_opt(start).single().map(|t| t.format("%A %-I:%M %p").to_string()).unwrap_or_default());
        let why = format!("It clashes with “{other_title}” at {}. Jelly drafted a reply offering {alt}.", clock(other_start));
        announce(
            app,
            storage,
            &NewReady { kind: "clash", ref_key: &key, title: &title, why: &why, source: "calendar", contact: Some(&who), chat_id: Some(&chat_id), action: Some(&serde_json::to_value(&card).unwrap_or(Value::Null)), quotes: &[] },
            &format!("Invite clash: {}", first_name(&who)),
            &format!("{when} overlaps another meeting · tap to review"),
        );
        // One per pass.
        return;
    }
}

// ---- a brief written before a call ----------------------------------------------------------------

/// A brief `meeting_brief.rs` wrote and announced: it joins the list
/// (no second notch notice), and leaves it once its chat is opened.
pub fn brief_written(app: &AppHandle, storage: &Storage, task_id: &str, who: Option<&str>, start: i64, chat_id: &str) {
    let key = format!("brief:{task_id}");
    let when = Local.timestamp_millis_opt(start).single().map(|t| {
        let today = Local::now().date_naive();
        let day = if t.date_naive() == today { "today".to_string() } else if t.date_naive() == today + chrono::Duration::days(1) { "tomorrow".into() } else { t.format("%A").to_string() };
        format!("{day}’s call")
    });
    let title = match who {
        Some(w) => format!("Brief for {} with {w}", when.unwrap_or_else(|| "the call".into())),
        None => "Brief for your next call".to_string(),
    };
    if storage
        .insert_ready(
            &NewReady {
                kind: "brief",
                ref_key: &key,
                title: &title,
                why: "Who they are, what the web says this month, your last talks, and what to raise.",
                source: "meet",
                contact: who,
                chat_id: Some(chat_id),
                action: None,
                quotes: &[],
            },
            crate::jobs::now_ms(),
        )
        .is_some()
    {
        let _ = app.emit("ready-changed", ());
    }
}

// ---- the tick and the commands ------------------------------------------------------------------

/// On the five-minute tick: late promises, clashing invites, and things
/// put off for an hour coming back once.
pub fn tick(app: &AppHandle) {
    let storage = app.state::<Storage>();
    if !enabled(&storage) {
        return;
    }
    let now = crate::jobs::now_ms();
    for item in storage.ready_due_again(now) {
        if let Some(chat) = item.chat_id.as_deref() {
            crate::notify::island_ready(app, &item.title, "Back, as you asked · tap to review", chat, &item.id);
        }
        let _ = app.emit("ready-changed", ());
    }
    repair_names(app, &storage);
    for (chat, action) in storage.redo_nudges_before_channels_once(now) {
        if let Some(a) = action {
            crate::actions::cancel_unasked(app, &a);
        }
        if !chat.is_empty() {
            storage.delete_chat(&chat);
        }
        let _ = app.emit("ready-changed", ());
        let _ = app.emit("chats-changed", ());
    }
    nudges(app, &storage);
    clashes(app, &storage);
}

/// Names a Hindi call wrote in Devanagari, set to the meeting's spelling
/// on the loops and on what Jelly got ready; a draft that had no address
/// gets one if the right name finds it.
fn repair_names(app: &AppHandle, storage: &Storage) {
    let now = crate::jobs::now_ms();
    let changed = storage.repair_call_contact_scripts(now);
    if changed.is_empty() {
        return;
    }
    for (old, new) in &changed {
        storage.ready_rename_contact(old, new, now);
        if let Some(email) = email_for(storage, new, None, now) {
            for (_, mut card) in storage.ready_without_address(new) {
                card["payload"]["to"] = json!([email]);
                if let Some(subject) = card.pointer("/payload/subject").and_then(|v| v.as_str()).map(str::to_string) {
                    card["title"] = json!(format!("Email to {email} · {subject}"));
                }
                let id = card.get("id").and_then(|v| v.as_str()).unwrap_or("").to_string();
                storage.ready_mirror_action(&id, &card, None, now);
                if let Ok(a) = serde_json::from_value::<crate::actions::PendingAction>(card) {
                    crate::actions::replace_unasked(a);
                }
            }
        }
        println!("[initiative] {old} is {new} on their loops now");
    }
    let _ = app.emit("tasks-changed", ());
    let _ = app.emit("ready-changed", ());
    let _ = app.emit("chats-changed", ());
}

#[tauri::command(async)]
pub fn ready_list(storage: tauri::State<Storage>) -> Vec<ReadyItem> {
    storage.ready_waiting(crate::jobs::now_ms())
}

#[tauri::command(async)]
pub fn ready_for_chat(storage: tauri::State<Storage>, chat_id: String) -> Option<ReadyItem> {
    storage.ready_for_chat(&chat_id)
}

/// "Later": back in an hour, in the notch.
#[tauri::command(async)]
pub fn ready_later(app: AppHandle, storage: tauri::State<Storage>, id: String) -> bool {
    let now = crate::jobs::now_ms();
    let ok = storage.set_ready_later(&id, now + 60 * 60_000, now);
    let _ = app.emit("ready-changed", ());
    ok
}

/// "Not needed": gone, its draft with it, and counted against getting this
/// kind ready for this person again.
#[tauri::command(async)]
pub fn ready_dismiss(app: AppHandle, storage: tauri::State<Storage>, id: String) -> bool {
    let now = crate::jobs::now_ms();
    let ok = storage.set_ready_state(&id, "dismissed", now);
    if let Some(action) = storage.ready_action_id(&id) {
        crate::actions::cancel_unasked(&app, &action);
    }
    let _ = app.emit("ready-changed", ());
    ok
}

/// Every named prompt in this file, for the registry test.
#[cfg(test)]
pub(crate) fn named_prompts() -> Vec<String> {
    vec![FOLLOWUP_SYSTEM.to_string(), NUDGE_SYSTEM.to_string(), CLASH_SYSTEM.to_string()]
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_follow_up_goes_to_someone_in_the_call_not_a_name_heard_in_it() {
        let call = vec!["Aarav Nair".to_string()];
        let nobody = |_: &str| false;
        assert_eq!(super::followup_person(Some("Ruhan".into()), &call, nobody), Some("Aarav Nair".into()));
        assert_eq!(super::followup_person(Some("Aarav".into()), &call, nobody), Some("Aarav Nair".into()));
        assert_eq!(super::followup_person(None, &call, nobody), Some("Aarav Nair".into()));
        // Nobody listed: only a person memory already knows.
        assert_eq!(super::followup_person(Some("Ruhan".into()), &[], nobody), None);
        assert_eq!(super::followup_person(Some("Sinead".into()), &[], |n| n == "Sinead"), Some("Sinead".into()));
        // Several people and no name that is one of them: nobody is picked.
        let two = vec!["Aarav Nair".to_string(), "Sinead".to_string()];
        assert_eq!(super::followup_person(Some("Ruhan".into()), &two, nobody), None);
    }

    use super::*;
    use chrono::Timelike;

    #[test]
    fn a_promise_is_late_by_its_own_words() {
        let made = Local.with_ymd_and_hms(2026, 10, 19, 15, 0, 0).unwrap().timestamp_millis();
        let given = made + 3_600_000;
        assert_eq!(due_at(Some(given), Some("tonight"), made), given, "a deadline wins");
        let tonight = due_at(None, Some("tonight"), made);
        assert!(tonight > made && tonight < made + DAY, "\"tonight\" is later that day");
        assert_eq!(due_at(None, None, made), made + NO_DEADLINE_NUDGE_AFTER);
    }

    #[test]
    fn a_nudge_says_where_the_promise_really_was() {
        assert_eq!(where_promised(None, None, None, "Google Chrome", Some("https://x.com/messages/123")), "In X", "the site in the URL, not mail");
        assert_eq!(where_promised(None, Some("X"), None, "Google Chrome", None), "On X");
        assert_eq!(where_promised(None, None, Some("Gmail"), "Google Chrome", None), "In your email");
        assert_eq!(where_promised(None, None, None, "Google Chrome", None), "In Google Chrome", "never email by default");
        assert_eq!(where_promised(Some("call"), None, None, "zoom.us", None), "On your call");
        assert_eq!(clean_quote("G5: \u{201c}updating the sample draft right away\u{201d}"), "updating the sample draft right away");
        assert_eq!(clean_quote("I will send it"), "I will send it");
        let e = evidence_line("On X", Some("Sidney Cook (@sidney_cook_)"), 0, Some("https://x.com/messages/1"));
        assert!(e.starts_with("Source: X · “Sidney Cook (@sidney_cook_)”") && e.contains("[Open it](https://x.com/messages/1)"), "{e}");
    }

    #[test]
    fn chat_apps_are_copied_and_mail_is_sent() {
        assert_eq!(chat_app(Some("X"), "Google Chrome"), Some("X"));
        assert_eq!(chat_app(None, "WhatsApp"), Some("WhatsApp"));
        assert_eq!(chat_app(None, "Gmail"), None);
        assert_eq!(chat_app(None, "Google Meet"), None);
    }

    #[test]
    fn a_synced_mail_gives_its_sender_and_subject() {
        let c = "URL: https://mail.google.com/mail/u/0/#all/abc\nFrom: \"Pranav Sharma\" <pranav@example.com>\nTo: me\nSubject: Invitation: Demo @ Thu 4pm";
        assert_eq!(mail_from(c), Some(("Pranav Sharma".into(), "pranav@example.com".into())));
        assert_eq!(mail_subject(c).as_deref(), Some("Invitation: Demo @ Thu 4pm"));
        assert_eq!(mail_from("From: someone"), None);
    }

    #[test]
    fn free_times_avoid_busy_spans_weekends_and_the_clash() {
        // Thursday 22 Oct 2026, 4 PM; busy 4-5 PM and Friday 10-12.
        let at = |d: u32, h: u32, m: u32| Local.with_ymd_and_hms(2026, 10, d, h, m, 0).unwrap().timestamp_millis();
        let start = at(22, 16, 0);
        let busy = vec![(at(22, 16, 0), at(22, 17, 0)), (at(23, 10, 0), at(23, 12, 0))];
        let slots = free_slots(start, at(22, 9, 0), &busy, 3);
        assert_eq!(slots.len(), 3);
        for s in &slots {
            assert!(!busy.iter().any(|&(a, b)| *s < b && *s + 1_800_000 > a), "free");
            let d = Local.timestamp_millis_opt(*s).unwrap();
            assert!(!matches!(d.weekday(), chrono::Weekday::Sat | chrono::Weekday::Sun));
            assert!(d.hour() >= 10 && (d.hour() < 18 || (d.hour() == 18 && d.minute() == 0)), "{d}");
        }
        assert!(slots.windows(2).all(|w| w[1] - w[0] >= 3_600_000), "an hour apart");
    }

    #[test]
    fn promised_words_find_files() {
        assert_eq!(file_words("Send Sidney the pricing sheet and the case study by Friday"), vec!["sidney", "pricing", "sheet", "case", "study"]);
    }

    #[test]
    fn a_nudge_says_where_they_promised_and_how_late() {
        let m = nudge_message("Sinead", "Let me try and get back.", "Sinead Bhatt to try the app", "On your call", false, 4, "your WhatsApp chat", "you talk on WhatsApp now; nothing about the feedback since the call");
        assert_eq!(m, "On your call, Sinead said “Let me try and get back”. It's been 4 days, so I drafted a short nudge for your WhatsApp chat. You talk on WhatsApp now; nothing about the feedback since the call.");
        let x = nudge_message("Sidney", "I will revert back tonight with the requirements", "", "On X", true, 0, "your X chat", "");
        assert!(x.starts_with("On X, Sidney said “I will revert back tonight with the requirements”. It's past the time they gave, so I drafted"), "{x}");
    }

    #[test]
    fn the_places_they_talk_read_newest_first_with_ids() {
        let chans = vec![
            Channel { id: "c1".into(), app: "WhatsApp".into(), label: "WhatsApp chat \"Sinead\"".into(), last_at: 2, lines: vec!["20 Oct You: kal milte".into()], to: Route::Chat { url: None, open_app: Some("WhatsApp".into()) } },
            Channel { id: "mail".into(), app: "Email".into(), label: "Email with s@example.com".into(), last_at: 0, lines: vec![], to: Route::Mail { email: "s@example.com".into(), thread: None, subject: None } },
        ];
        let t = channels_text(&chans);
        assert!(t.starts_with("[c1] WhatsApp chat \"Sinead\" (last message"));
        assert!(t.contains("[mail] Email with s@example.com (nothing yet)\n  (no messages read)"));
    }

    #[test]
    fn why_lines_read_as_sentences() {
        assert_eq!(sentence("you said you'd send the deck"), "You said you'd send the deck.");
        assert_eq!(lower_first("Send the requirements."), "send the requirements");
    }
}
