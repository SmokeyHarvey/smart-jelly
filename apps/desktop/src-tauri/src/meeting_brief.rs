//! Meetings, told before you ask.
//!
//! On the five-minute tick: the next meeting today (mail bookings and the
//! calendar alike, `Storage::upcoming_meeting_tasks`), each outside person
//! on it looked up on the web (kept a month, `storage_research.rs`), and
//! ONE short message about it in a chat of its own, with a notch notice
//! that opens that chat. The reader answers there ("draft questions") and
//! Ask Jelly carries on with the message as context.
//!
//! Quiet by design: a meeting is
//! told once; nothing before the reader's morning hour unless the meeting
//! is close; one meeting per pass; and it only reads -- it never writes to
//! anyone or acts on anything.

use crate::storage::{Storage, Task};
use chrono::{Local, TimeZone, Timelike};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use tauri::{AppHandle, Emitter, Manager};

/// Pre-meeting notes, the switch in Settings › Features (1 / 0): off for
/// new people since 2026-11-25 (`user_features.rs`).
pub const ENABLED: &str = "meeting_briefs";
/// Meetings already told about: {meeting id: when}.
const TOLD: &str = "meeting_briefs_told";
/// The chat each meeting's brief went out in: a brief written again (new
/// instructions, a new contact) goes to the same chat, so the prep page
/// keeps its "Open the chat" (live 2026-10-22: the rewrite had no chat).
const BRIEF_CHATS: &str = "meeting_brief_chats";
/// Chat pages parsed again once under the person's name.
const DM_REPARSE_VERSION: &str = "dm_page_reparse_version";
/// The version of the prep's writing; a newer one rebuilds upcoming preps once.
const PREP_VERSION: &str = "meeting_prep_version";
/// The version of the brief's writing; a newer one rewrites upcoming briefs once.
const BRIEF_VERSION: &str = "meeting_brief_version";
/// Research kept from before it started from how memory knows the person
/// (person_dossier.rs, 2026-10-16 14:00 IST) is done again once.
const RESEARCH_SINCE_MS: i64 = 1_792_139_400_000;
/// Research older than this is looked up again.
const RESEARCH_FRESH_MS: i64 = 30 * 86_400_000;
/// How far ahead a meeting is told about (the rest of the day, and an
/// early-morning call before the reader's morning hour comes up anyway).
pub(crate) const AHEAD_MS: i64 = 16 * 3_600_000;
/// A meeting this close is told about whatever the hour.
const CLOSE_MS: i64 = 3 * 3_600_000;
/// People looked up per meeting.
const PEOPLE_MAX: usize = 3;

static RUNNING: AtomicBool = AtomicBool::new(false);

/// One pass, on its own thread (a web search takes seconds).
pub fn tick(app: &AppHandle) {
    if app.state::<Storage>().get_int_setting(ENABLED, 1) == 0 || RUNNING.swap(true, Ordering::SeqCst) {
        return;
    }
    let app = app.clone();
    std::thread::spawn(move || {
        if let Err(e) = run(&app) {
            println!("[meeting-brief] {e}");
        }
        RUNNING.store(false, Ordering::SeqCst);
    });
}

fn run(app: &AppHandle) -> Result<(), String> {
    let storage = app.state::<Storage>();
    let now = crate::jobs::now_ms();
    let mut told: HashMap<String, i64> = serde_json::from_str(&storage.get_string_setting(TOLD, "{}")).unwrap_or_default();
    told.retain(|_, at| now - *at < 7 * 86_400_000);
    // Briefs written before they knew the reader (version 3, 2026-10-16)
    // are written again once for meetings still ahead; the chat that
    // already went out is not sent twice.
    if storage.get_int_setting(BRIEF_VERSION, 1) < 11 {
        for (t, _) in storage.upcoming_meeting_tasks() {
            storage.delete_meeting_brief(&t.id);
        }
        // 8 (2026-10-22): written again from prep_research. 11: no offer
        // line without a button, and back in the chat it first went to.
        storage.set_int_setting(BRIEF_VERSION, 11);
    }
    // One call read twice is one meeting, before anything is told about it.
    if crate::mail::merge_duplicate_meetings(&storage) > 0 {
        let _ = app.emit("tasks-changed", ());
    }
    // Meetings researched ahead of time: once booked, and again when news
    // about their people arrives (prep_research.rs), one per tick.
    crate::prep_research::research_ahead(app, &storage, &app.state::<crate::vector_store::VectorStore>(), now);
    // A booking that names nobody and has no call link is read once by the
    // model: a call with people, or an event; who it is with; whether the
    // message moved or cancelled it.
    if judge_bookings(&storage, now) {
        let _ = app.emit("tasks-changed", ());
    }
    // Chat pages read before they were named after the person (2026-10-16)
    // are parsed again once, so the dossier finds them by name.
    if storage.get_int_setting(DM_REPARSE_VERSION, 0) < 1 {
        storage.set_int_setting(DM_REPARSE_VERSION, 1);
        let ids = storage.dm_page_event_ids(now - 14 * 86_400_000);
        for id in &ids {
            storage.enqueue_job(crate::jobs::KIND_STRUCTURE_EVENT, &serde_json::json!({ "event_id": id }), None);
        }
        println!("[meeting-brief] {} chat page capture(s) queued to be parsed again", ids.len());
        // The briefs wait one pass, so they are written with those chats.
        if !ids.is_empty() {
            return Ok(());
        }
    }
    // Preps written before they knew the reader are rebuilt once.
    if storage.get_int_setting(PREP_VERSION, 1) < 6 {
        storage.set_int_setting(PREP_VERSION, 6);
        // A sample of the two latest past calls with other people, written
        // to the log only, to see the preparation is not fitted to one call.
        // Staging only: in a released build it sent a reader's past calls
        // to the model for nothing they would ever see.
        if crate::storage::build_env() == Some("staging") {
            crate::meeting_helper::sample_past_preps(app, 2);
        }
    }
    // A prep written before its meeting's brief is rebuilt with it (the
    // brief's research belongs on the page), once: the rebuild is newer.
    for (t, _) in storage.upcoming_meeting_tasks() {
        if let Some(b) = storage.meeting_brief_kept(&t.id) {
            if storage.meeting_prep_for_task(&t.id).map(|p| p.updated_at < b.created_at).unwrap_or(true) {
                crate::meeting_helper::rebuild_prep_after_brief(app, &t.id);
            }
        }
    }
    let morning = storage.get_int_setting(crate::commands::BRIEFING_HOUR, 8);
    let after_morning = (Local::now().hour() as i64) >= morning;
    let Some(task) = storage
        .upcoming_meeting_tasks()
        .into_iter()
        .map(|(t, _)| t)
        .find(|t| {
            let Some(start) = t.deadline_ts else { return false };
            // The brief kept for the meeting is the record of it: one told
            // before briefs were kept (a chat only) is written again for
            // its prep page, without a second chat.
            start >= now - 5 * 60_000 && start <= now + AHEAD_MS && (after_morning || start - now <= CLOSE_MS) && storage.meeting_brief_kept(&t.id).is_none()
        })
    else {
        return Ok(());
    };
    let start = task.deadline_ts.unwrap_or(now);
    // Research first (prep_research.rs): who exactly, their company, why
    // the meeting, from memory and the web. A person it identified becomes
    // the meeting's person when the booking named nobody but a team.
    let vectors = app.state::<crate::vector_store::VectorStore>();
    let found_research = crate::prep_research::research(&storage, &vectors, &task, now);
    if let Some(r) = &found_research {
        let only_a_team = task.contact.as_deref().map_or(true, |c| task.description.to_lowercase().contains(&c.trim().to_lowercase()));
        if let (true, Some((name, email))) = (only_a_team, r.people.first()) {
            storage.set_task_contact_and_kind(&task.id, name, "meeting");
            if let Some(e) = email {
                let key = storage.find_person_by_name(name).unwrap_or_else(|| format!("name:{}", name.to_lowercase()));
                storage.add_person_identity(&key, "email", e, "research", now);
            }
        }
    }
    let task = storage.meeting_task(&task.id).unwrap_or(task);
    let people = attendees(&storage, &task);
    // Who each of them is, from all of memory, first: the research and
    // the message both start from it (person_dossier.rs).
    let mut found: Vec<(Attendee, crate::person_dossier::Dossier, Option<String>)> = Vec::new();
    for p in people.into_iter().take(PEOPLE_MAX) {
        let d = crate::person_dossier::build(&storage, &task, &p, now);
        let r = research(&storage, &p, &d, &task, now);
        found.push((p, d, r));
    }
    let message = compose(&storage, &task, start, &found, found_research.as_ref())?;
    // Told once, whatever happens next.
    let had_chat = told.contains_key(&task.id);
    told.insert(task.id.clone(), now);
    storage.set_string_setting(TOLD, &serde_json::to_string(&told).unwrap_or_else(|_| "{}".into()));
    deliver(app, &storage, &task, start, &message, had_chat);
    // Its prep (Meetings), written now with the research in it, so "Open
    // prep" is ready rather than built when the view opens.
    crate::meeting_helper::rebuild_prep_after_brief(app, &task.id);
    println!("[meeting-brief] told about \"{}\" ({} people looked up)", task.description.chars().take(60).collect::<String>(), found.iter().filter(|(_, _, r)| r.is_some()).count());
    Ok(())
}

#[derive(Clone, Debug, PartialEq)]
pub struct Attendee {
    pub name: String,
    pub email: Option<String>,
}

/// The people on a meeting other than the reader: the calendar's attendee
/// list (name and email), else the person the booking named.
/// v2: the email thread behind the booking is read too (2026-10-22).
const BOOKINGS_JUDGED: &str = "meeting_bookings_judged_v4";

const BOOKING_KIND_SYSTEM: &str = crate::named_prompt!("meeting_brief.booking_kind_system", "You read one booking from the user's mail and say what it is. Respond with a single JSON object: {\"kind\": \"call\" when it is a call or meeting the user attends with specific people (one to one or a small group: a chat, a demo, an interview, a founder call), \"event\" when it is an event, gathering, meetup, hackathon, webinar, conference, launch or party; \"with\": the PERSON the user will meet, by name, as the messages give it (when the booking says 'the founder' or 'the team', use the name of the person who wrote or signed the messages in the thread, if any), else the team or company, never the user, null when nobody is named; \"email\": that person's email address when the messages show it, else null; \"status\": \"on\", \"moved\" when the text says it was moved or postponed and gives no new time, or \"cancelled\"}. Decide from the meaning of the text, in any language. Never invent a name.");

/// Upcoming meetings that name nobody and carry no call link, read once
/// each.
/// An event stops being a meeting (no prep); a call learns who it is with
/// (the brief looks them up); a moved or cancelled one loses its time.
fn judge_bookings(storage: &Storage, now: i64) -> bool {
    let mut judged: Vec<String> = serde_json::from_str(&storage.get_string_setting(BOOKINGS_JUDGED, "[]")).unwrap_or_default();
    let pending: Vec<Task> = storage
        .upcoming_meeting_tasks()
        .into_iter()
        // No person yet: no contact, or only the team or company the title
        // already names ("Acme Team").
        .filter(|(t, code)| {
            let only_the_title = t.contact.as_deref().map_or(true, |c| t.description.to_lowercase().contains(&c.trim().to_lowercase()));
            code.is_none() && only_the_title && t.kind == "meeting" && t.deadline_ts.is_some_and(|d| d >= now) && !judged.contains(&t.id)
        })
        .map(|(t, _)| t)
        .take(3)
        .collect();
    let mut changed = false;
    for t in pending {
        // The thread with the same title: the conversation behind the
        // booking, where the person wrote and signed.
        let title = t.description.trim_start_matches("Meeting:").trim();
        let fragment: String = title.chars().take(60).collect();
        let own = storage.get_string_setting("user_name", "");
        let thread: Vec<String> = storage
            .thread_messages_titled(&fragment, 12)
            .into_iter()
            .map(|(_, sender, direction, text, ts)| {
                let at = Local.timestamp_millis_opt(ts).single().map(|d| d.format("%-d %b").to_string()).unwrap_or_default();
                let who = if direction == "outgoing" { own.clone() } else { sender.unwrap_or_default() };
                format!("[{at}] {who}: {}", text.chars().take(400).collect::<String>())
            })
            .collect();
        // The same thread as read off the screen (Gmail in a browser is
        // kept as captures): what the window showed, signatures included.
        let screens: Vec<String> = storage
            .captures_titled(&fragment, 3)
            .into_iter()
            .map(|(title, content, ts)| {
                let at = Local.timestamp_millis_opt(ts).single().map(|d| d.format("%-d %b").to_string()).unwrap_or_default();
                format!("[{at}] window \"{}\":\n{}", title.chars().take(120).collect::<String>(), content.chars().take(2_500).collect::<String>())
            })
            .collect();
        let text: String = format!(
            "Title: {}\n\nFrom the booking:\n{}\n\nThe email thread with this title ({} messages, newest first):\n{}\n\nThe same thread as it was read on screen ({} captures, newest first):\n{}",
            t.description,
            t.source_snippet,
            thread.len(),
            if thread.is_empty() { "(none)".to_string() } else { thread.join("\n") },
            screens.len(),
            if screens.is_empty() { "(none)".to_string() } else { screens.join("\n\n") }
        )
        .chars()
        .take(10_000)
        .collect();
        let Ok(raw) = crate::openai::generate_json(&format!("{BOOKING_KIND_SYSTEM}\n\n{}", crate::deliberation::NO_DASHES), &text, "booking_kind") else { continue };
        let v: serde_json::Value = serde_json::from_str(&raw).unwrap_or_default();
        judged.push(t.id.clone());
        let what: String = t.description.chars().take(40).collect();
        let kind = v.get("kind").and_then(|k| k.as_str()).unwrap_or("call");
        let status = v.get("status").and_then(|k| k.as_str()).unwrap_or("on");
        let with = v.get("with").and_then(|w| w.as_str()).map(str::trim).filter(|w| !w.is_empty() && !w.eq_ignore_ascii_case("null"));
        if status == "cancelled" {
            storage.update_task_status(&t.id, "dismissed");
            println!("[meeting-brief] {what:?} read as cancelled: dismissed");
            changed = true;
            continue;
        }
        if status == "moved" {
            storage.set_task_deadline(&t.id, Some("moved, new date not given"), None);
            println!("[meeting-brief] {what:?} read as moved with no new time: date cleared");
            changed = true;
        }
        if kind == "event" {
            storage.set_task_kind(&t.id, "event");
            println!("[meeting-brief] {what:?} read as an event, not a call: no prep");
            changed = true;
        } else if let Some(w) = with {
            storage.set_task_contact_and_kind(&t.id, w, "meeting");
            if let Some(e) = v.get("email").and_then(|e| e.as_str()).map(str::trim).filter(|e| e.contains('@')) {
                let key = storage.find_person_by_name(w).unwrap_or_else(|| format!("name:{}", w.to_lowercase()));
                storage.add_person_identity(&key, "email", &e.to_lowercase(), "mail", now);
            }
            // The brief and its prep are written again with the person:
            // looked up on the web, their thread as where you connected.
            storage.delete_meeting_brief(&t.id);
            println!("[meeting-brief] {what:?} read as a call with someone named ({} message(s), {} screen capture(s) of its thread)", thread.len(), screens.len());
            changed = true;
        }
    }
    judged.retain(|id| storage.get_task(id).is_some());
    storage.set_string_setting(BOOKINGS_JUDGED, &serde_json::to_string(&judged).unwrap_or_else(|_| "[]".into()));
    changed
}

pub fn attendees(storage: &Storage, task: &Task) -> Vec<Attendee> {
    let own = storage.get_string_setting("user_name", "").trim().to_lowercase();
    let mut out: Vec<Attendee> = Vec::new();
    if let Some(event) = task.id.strip_prefix("gcal:").and_then(|id| storage.gcal_event(id)) {
        out = parse_attendees(&event.attendees);
    }
    if out.is_empty() {
        if let Some(c) = task.contact.as_deref().map(str::trim).filter(|c| !c.is_empty()) {
            out.push(Attendee { name: c.to_string(), email: None });
        }
    }
    out.retain(|a| own.is_empty() || a.name.to_lowercase() != own);
    // A booking (Calendly's "New Event" mail) names the invitee's email:
    // research with it finds the right person (the lookup could not tell which
    // person of that name was meant while the mail had their address).
    for a in out.iter_mut().filter(|a| a.email.is_none()) {
        a.email = invitee_email(storage, &a.name).or_else(|| storage.calendly_bookings_for(&a.name).into_iter().find_map(|b| b.email));
    }
    out
}

/// The email a booking mail gives for an invitee: "Invitee: <name>"
/// followed by "Invitee Email: <address>".
pub fn invitee_email(storage: &Storage, name: &str) -> Option<String> {
    let name = name.trim();
    if name.len() < 3 {
        return None;
    }
    storage.search_events(name, 30).into_iter().find_map(|e| email_after_invitee(&e.content, name))
}

pub fn email_after_invitee(text: &str, name: &str) -> Option<String> {
    let lower = text.to_lowercase();
    let want = format!("invitee: {}", name.to_lowercase());
    let at = lower.find(&want)?;
    let rest = &lower[at + want.len()..];
    let tag = rest.find("invitee email:")?;
    if tag > 40 {
        return None;
    }
    rest[tag + "invitee email:".len()..]
        .split_whitespace()
        .next()
        .map(|w| w.trim_matches(|c: char| !(c.is_alphanumeric() || c == '@' || c == '.' || c == '_' || c == '-' || c == '+')).to_string())
        .filter(|w| w.contains('@') && w.contains('.'))
}

/// The reader themselves, for a meeting's brief and prep: a brief
/// ties the other person's work to the reader's own, so it needs both
/// sides. Who they are and what they are
/// building, what they told Jelly, their open loops (all of them) and
/// their last three days. The other people are `person_dossier.rs`.
/// Lines of memory that mention a person, each with the words around the
/// name, when and in which app.
pub fn appearances(storage: &Storage, name: &str, max: usize) -> Vec<String> {
    let lower = name.to_lowercase();
    storage
        .search_events(name, 16)
        .into_iter()
        .filter_map(|e| {
            let text = e.content.replace('\n', " ");
            let i = text.to_lowercase().find(&lower)?;
            let from = text[..i].char_indices().rev().nth(120).map(|(j, _)| j).unwrap_or(0);
            let snippet: String = text[from..].chars().take(320).collect();
            let at = Local.timestamp_millis_opt(e.ts_utc).single().map(|t| t.format("%-d %b").to_string()).unwrap_or_default();
            Some(format!("- ({at}, {}) ...{}...", e.app_name, snippet.trim()))
        })
        .take(max)
        .collect()
}

pub fn reader_context(storage: &Storage, now: i64) -> String {
    let clip = |t: &str, n: usize| -> String { t.chars().take(n).collect() };
    let mut out = String::new();
    let about = format!(
        "{}{}{}",
        crate::profile::about_block(storage),
        crate::profile::told_block(storage),
        crate::profile::standing_instructions_block(storage)
    );
    if !about.trim().is_empty() {
        out.push_str(&clip(&about, 3_500));
        out.push('\n');
    }
    let mut open: Vec<Task> = storage.list_tasks().into_iter().filter(|t| t.status == "open").collect();
    open.sort_by_key(|t| (t.deadline_ts.unwrap_or(i64::MAX), -t.created_at));
    if !open.is_empty() {
        out.push_str("THEIR OPEN LOOPS (everything they owe or wait on, soonest first):\n");
        for t in open.iter().take(12) {
            out.push_str(&format!("- {}{}\n", clip(&t.description, 160), t.contact.as_deref().map(|c| format!(" ({c})")).unwrap_or_default()));
        }
        out.push('\n');
    }
    let since = now - 3 * 86_400_000;
    let days: Vec<String> = storage
        .list_episodes(150)
        .into_iter()
        .filter(|e| e.started_at >= since)
        .take(25)
        .map(|e| {
            let at = Local.timestamp_millis_opt(e.started_at).single().map(|t| t.format("%a %-I:%M %p").to_string()).unwrap_or_default();
            format!("- ({at}) {}: {}", e.title, clip(&e.summary.unwrap_or_default(), 180))
        })
        .collect();
    if !days.is_empty() {
        out.push_str("THEIR LAST THREE DAYS (work sessions, newest first):\n");
        out.push_str(&days.join("\n"));
        out.push_str("\n\n");
    }
    out
}

/// "Name <email> (status)" lines, less the reader, rooms and those who said no.
pub fn parse_attendees(lines: &str) -> Vec<Attendee> {
    lines
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.contains("(self)") && !l.contains("resource.calendar.google.com") && !l.contains("(declined)"))
        .filter_map(|l| {
            let name = l.split(" <").next().unwrap_or(l).split(" (").next().unwrap_or(l).trim().to_string();
            let email = l.split('<').nth(1).and_then(|r| r.split('>').next()).map(|e| e.trim().to_lowercase()).filter(|e| e.contains('@'));
            let name = if name.is_empty() || name.contains('@') { email.clone().unwrap_or_default().split('@').next().unwrap_or("").to_string() } else { name };
            (!name.is_empty()).then_some(Attendee { name, email })
        })
        .collect()
}

/// The company domain an email names, when it is not a mailbox provider.
pub fn company_domain(email: Option<&str>) -> Option<String> {
    let d = email?.split('@').nth(1)?.to_lowercase();
    const PROVIDERS: &[&str] = &["gmail.com", "googlemail.com", "yahoo.com", "outlook.com", "hotmail.com", "live.com", "icloud.com", "me.com", "proton.me", "protonmail.com", "aol.com"];
    (!PROVIDERS.contains(&d.as_str())).then_some(d)
}

/// What memory already holds about someone, short.
fn memory_on(storage: &Storage, name: &str) -> String {
    let mut out = String::new();
    if let Some(pid) = storage.find_person_by_name(name) {
        out.push_str(&storage.people_context_for(&pid).unwrap_or_default());
        if let Some(card) = storage.gcontact_line(&storage.person_display_name(&pid).unwrap_or_else(|| name.to_string())) {
            out.push('\n');
            out.push_str(&card);
        }
    }
    out.chars().take(900).collect()
}

/// The web on one person, from the kept copy when it is fresh.
fn research(storage: &Storage, p: &Attendee, d: &crate::person_dossier::Dossier, task: &Task, now: i64) -> Option<String> {
    let key = p.email.clone().unwrap_or_else(|| format!("name:{}", p.name.to_lowercase()));
    if let Some(kept) = storage.person_research(&key).filter(|r| now - r.researched_at < RESEARCH_FRESH_MS && r.researched_at >= RESEARCH_SINCE_MS) {
        return Some(with_sources(&kept.summary, &kept.sources));
    }
    let instructions = "You find out who a person is before a meeting with them, from the public web. Start from how the user's memory knows them: when an X handle or a LinkedIn profile is given, open that profile first (its bio usually names their role and company); when a company domain is given, check that site and search the name with the company. That is how you know it is the right person. Report only what the pages say, short lines: who they are (role, company), what the company does (stage, size, customers if stated), anything notable from the last 12 months (launches, funding, posts, talks), and two or three things worth raising with them. Give each fact as the page states it. If several people share this name and nothing given tells which one this is, say so plainly and do not guess.";
    let memory = memory_on(storage, &p.name);
    let input = format!(
        "Meeting: {}\nWhat the user's own memory already says about them (use it to find the right person; do not repeat it): {}\n\nHOW THE USER'S MEMORY KNOWS THEM:\n{}",
        task.description,
        if memory.is_empty() { "nothing yet" } else { memory.as_str() },
        crate::person_dossier::render(d).chars().take(3_500).collect::<String>(),
    );
    // What to search for: the name, with the company their address names
    // (not a mail provider's), so a common name finds the right person.
    let company = p
        .email
        .as_deref()
        .and_then(|e| e.rsplit_once('@'))
        .map(|(_, d)| d.to_lowercase())
        .filter(|d| !["gmail.com", "googlemail.com", "outlook.com", "hotmail.com", "yahoo.com", "icloud.com", "me.com", "live.com", "proton.me", "protonmail.com"].contains(&d.as_str()))
        .unwrap_or_default();
    let query = format!("\"{}\" {company}", p.name).trim().to_string();
    match crate::meeting_assist::web_search_with_query("meeting_research", "medium", instructions, &input, Some(&query)) {
        Ok((text, sources)) if !text.trim().is_empty() => {
            let text: String = text.trim().chars().take(2_500).collect();
            storage.save_person_research(&key, &p.name, p.email.as_deref(), &text, &sources, now);
            Some(with_sources(&text, &sources))
        }
        Ok(_) => None,
        Err(e) => {
            println!("[meeting-brief] web search for {}: {e}", p.name);
            None
        }
    }
}

/// The research with the pages it came from, so the message can say where.
fn with_sources(text: &str, sources: &[(String, String)]) -> String {
    if sources.is_empty() {
        return text.to_string();
    }
    format!("{text}\nSources: {}", sources.iter().take(5).map(|(_, u)| u.as_str()).collect::<Vec<_>>().join(" ; "))
}

/// "today at 3:30 PM" / "tomorrow at 9:00 AM".
pub fn when(start: i64) -> String {
    let Some(at) = Local.timestamp_millis_opt(start).single() else { return String::new() };
    let today = Local::now().date_naive();
    let day = if at.date_naive() == today { "today" } else if at.date_naive() == today.succ_opt().unwrap_or(today) { "tomorrow" } else { "" };
    let clock = at.format("%-I:%M %p").to_string();
    if day.is_empty() { format!("on {} at {clock}", at.format("%a %-d %b")) } else { format!("{day} at {clock}") }
}

/// The call link the meeting carries, if any.
fn link_of(task: &Task) -> Option<String> {
    let text = format!("{} {}", task.description, task.source_snippet);
    text.split_whitespace()
        .find(|w| w.starts_with("https://meet.google.com/") || w.starts_with("https://zoom.us/") || w.contains(".zoom.us/j/") || w.starts_with("https://teams.microsoft.com/"))
        .map(|w| w.trim_end_matches([',', '.', ')']).to_string())
        .or_else(|| crate::storage::meeting_code_in_task(&text).map(|c| format!("meet.google.com/{c}")))
}

const BRIEF_SYSTEM: &str = crate::named_prompt!("meeting_brief.brief_system", "You are Jelly, the user's personal AI on their computer. Unasked, you write ONE short message about a meeting they have, the way a sharp chief of staff who knows the user's work would. In this order: (1) who and when, e.g. 'You have a call with <name> today at <time> (<app>).' (2) Who they are, in one or two lines, from the research and how memory knows them (say it plainly when the research matches their handle, email domain or company; if it could not tell which person this is, say so). (3) Where you two connected and what they said they want, from WHERE YOU CONNECTED, quoting their own words when short. (4) What their company does and what the call is likely about, from the research and their own messages. Join it to the user's work ONLY through a concrete link the material shows (the user uses, evaluates or asked about their product; the thread names a topic the user works on); never bring up the user's unrelated projects, fundraising, pitch or other products when the meeting gives no link to them. (5) One line of advice fitted to the user's own stance (something they said or decided), only when the material shows it. (6) What to have ready, when their memory holds it (a deck, a link, a doc they worked on lately). Do not end with an offer to make something (a prep sheet, questions, a draft): this message sits on the meeting's prep page, which already holds the prep, and offers come with their own buttons there. When WHERE YOU CONNECTED says not found, say in one line that you could not find where they talked and ask where, instead of guessing why the call is happening. Refer to other people by name, never by he or she. Plain text, short lines, no headings, under 170 words. Never invent a fact, a title, a company or a stance.");

fn compose(storage: &Storage, task: &Task, start: i64, found: &[(Attendee, crate::person_dossier::Dossier, Option<String>)], research: Option<&crate::prep_research::MeetingResearch>) -> Result<String, String> {
    let mut prompt = format!("READER: {}\nMEETING: {}\nWHEN: {}\n", storage.get_string_setting("user_name", ""), task.description, when(start));
    let researched = research.filter(|r| !r.text.trim().is_empty());
    if let Some(r) = researched {
        prompt.push_str(&format!("\nRESEARCH (what Jelly found out before writing, every fact with its source; this leads):\n{}\n", r.text));
        // Only who the reader is: what of their work matters is in RESEARCH.
        prompt.push_str(&format!("\nWHO THE READER IS:\n{}\n", reader_context(storage, crate::jobs::now_ms()).chars().take(1_200).collect::<String>()));
    } else {
        prompt.push_str(&format!("\n{}\n", reader_context(storage, crate::jobs::now_ms())));
    }
    if let Some(l) = link_of(task) {
        prompt.push_str(&format!("LINK: {l}\n"));
    }
    for (p, d, r) in found {
        prompt.push_str(&format!("\n{}", crate::person_dossier::render(d)));
        let memory = memory_on(storage, &p.name);
        if !memory.is_empty() {
            prompt.push_str(&format!("WHAT MEMORY SAYS:\n{memory}\n"));
        }
        // Their card (person_card.rs): he or she only from evidence or the
        // reader's word, where the two talk, the reader's notes about them.
        let card = crate::person_card::text_for(storage, &p.name);
        if !card.is_empty() {
            prompt.push_str(&format!("{card}(Say he or she only as THEIR CARD's pronoun says; otherwise use their name.)\n"));
        }
        prompt.push_str(&format!("WEB RESEARCH:\n{}\n", r.as_deref().unwrap_or("(none found)")));
    }
    if !task.source_snippet.trim().is_empty() {
        prompt.push_str(&format!("\nWHERE THE MEETING CAME FROM:\n{}\n", task.source_snippet.chars().take(600).collect::<String>()));
    }
    crate::openai::generate_text(BRIEF_SYSTEM, &prompt, "meeting_brief").map(|t| t.trim().to_string()).map_err(|e| format!("could not write the message: {e:?}"))
}

/// A chat of its own with the message, and a notch notice that opens it.
/// The brief on the meeting's prep page (with a number on Meetings until it
/// is opened), a chat to follow it up in, and a notch notice that opens the
/// prep.
fn deliver(app: &AppHandle, storage: &Storage, task: &Task, start: i64, message: &str, had_chat: bool) {
    let now = crate::jobs::now_ms();
    let who = task.contact.clone().filter(|c| !c.trim().is_empty());
    let (chat, fresh) = brief_chat(storage, task, start, message, had_chat, now);
    println!("[meeting-brief] brief written into {} chat {chat}", if fresh { "a new" } else { "its existing" });
    let _ = app.emit("chats-changed", ());
    storage.save_meeting_brief(&task.id, message, Some(&chat), now);
    let _ = app.emit("meeting-briefs-changed", ());
    // On the Home card "Jelly got these ready" too, until it is read: once,
    // when the chat is new.
    if fresh {
        crate::initiative::brief_written(app, storage, &task.id, who.as_deref(), start, &chat);
    }
    let headline = match &who {
        Some(w) => format!("Your call with {w} {}", when(start)),
        None => format!("{} {}", task.description.chars().take(50).collect::<String>(), when(start)),
    };
    crate::notify::island_prep(app, &headline, "Who they are and what to raise. Tap to read.", &task.id);
}

/// The chat a brief goes to, with the message added; `true` when it is a
/// new chat. A brief written again goes to the chat the first one went
/// to: by record, else by the titles a brief's chat is given (before
/// 2026-10-22 there was no record), and a new chat only when none is left.
fn brief_chat(storage: &Storage, task: &Task, start: i64, message: &str, had_chat: bool, now: i64) -> (String, bool) {
    let who = task.contact.clone().filter(|c| !c.trim().is_empty());
    let title_for = |who: Option<&String>| -> String {
        match who {
            Some(w) => format!("{} with {w}", Local.timestamp_millis_opt(start).single().map(|t| t.format("%-I:%M %p").to_string()).unwrap_or_default()),
            None => task.description.chars().take(60).collect::<String>().trim().to_string(),
        }
    };
    let mut chats: HashMap<String, String> = serde_json::from_str(&storage.get_string_setting(BRIEF_CHATS, "{}")).unwrap_or_default();
    let earlier = had_chat
        .then(|| {
            chats
                .get(&task.id)
                .cloned()
                .filter(|c| storage.session_has_turns(c))
                .or_else(|| storage.newest_session_titled(&title_for(None)))
                .or_else(|| who.as_ref().and_then(|w| storage.newest_session_titled(&title_for(Some(w)))))
        })
        .flatten();
    let fresh = earlier.is_none();
    let chat = earlier.unwrap_or_else(|| {
        let chat = storage.open_session("Smart Jelly", "chat", now);
        storage.close_session(&chat, now);
        storage.update_session_title(&chat, &title_for(who.as_ref()));
        chat
    });
    storage.insert_session_turn(&chat, "jelly", message);
    chats.retain(|_, c| storage.session_has_turns(c));
    chats.insert(task.id.clone(), chat.clone());
    storage.set_string_setting(BRIEF_CHATS, &serde_json::to_string(&chats).unwrap_or_else(|_| "{}".into()));
    (chat, fresh)
}

/// The brief kept for a meeting, for its prep page.
#[tauri::command(async)]
pub fn meeting_brief_for(storage: tauri::State<Storage>, task_id: String) -> Option<crate::storage::MeetingBrief> {
    storage.meeting_brief_kept(&task_id)
}

/// The number on Meetings: briefs for meetings still ahead, not yet opened.
#[tauri::command(async)]
pub fn meeting_briefs_unseen(storage: tauri::State<Storage>) -> i64 {
    let ids: Vec<String> = storage.upcoming_meeting_tasks().into_iter().map(|(t, _)| t.id).collect();
    storage.unseen_meeting_briefs(&ids)
}

/// The prep page was opened: its brief is read.
#[tauri::command(async)]
pub fn mark_meeting_brief_seen(app: AppHandle, storage: tauri::State<Storage>, task_id: String) {
    if storage.mark_meeting_brief_seen(&task_id, crate::jobs::now_ms()) {
        let _ = app.emit("meeting-briefs-changed", ());
    }
}

/// The notch notice: the main window, on that meeting's prep.
#[tauri::command]
pub fn open_meeting_prep_in_main(app: AppHandle, task_id: String) {
    crate::commands::reveal_main_view(&app, "meetings");
    let _ = app.emit("open-meeting-prep", task_id);
}

/// Every named prompt in this file, for the registry test.
#[cfg(test)]
pub(crate) fn named_prompts() -> Vec<String> {
    vec![BOOKING_KIND_SYSTEM.to_string(), BRIEF_SYSTEM.to_string()]
}

#[cfg(test)]
mod tests {
    /// Live 2026-10-22: a brief written again (new instructions) had no
    /// chat, so its prep page lost "Open the chat". It goes back to the
    /// chat the first one went to, found by its title when there is no
    /// record, and only a meeting never told gets a new chat.
    #[test]
    fn a_brief_written_again_goes_to_the_chat_the_first_one_went_to() {
        let s = Storage::in_memory_for_tests();
        let now = 1_790_000_000_000i64;
        let id = s.insert_task_at("Meeting: Chat with the Founder", None, None, "Gmail", None, "booking", Some(now + 7_200_000), None, "high", None, None, None);
        let task = id;
        // The first brief, from before the record existed: a chat titled
        // after the meeting.
        let old = s.open_session("Smart Jelly", "chat", now - 86_400_000);
        s.update_session_title(&old, "Meeting: Chat with the Founder");
        s.insert_session_turn(&old, "jelly", "first brief");
        let (chat, fresh) = brief_chat(&s, &task, now + 7_200_000, "second brief", true, now);
        assert_eq!(chat, old);
        assert!(!fresh);
        // Next time it is found by record, whatever the title says now.
        s.update_session_title(&old, "Renamed by the reader");
        let (again, _) = brief_chat(&s, &task, now + 7_200_000, "third brief", true, now);
        assert_eq!(again, old);
        // Never told: a chat of its own.
        let other = s.insert_task_at("Meeting: Something else", None, None, "Gmail", None, "booking", Some(now + 7_200_000), None, "high", None, None, None);
        let (new_chat, fresh) = brief_chat(&s, &other, now + 7_200_000, "brief", false, now);
        assert!(fresh && new_chat != old);
        assert!(!BRIEF_SYSTEM.contains("prep sheet?"), "no offer without a button");
    }

    use super::*;

    #[test]
    fn attendees_are_the_others_with_their_email() {
        let lines = "Nishant Chinchole <nishant@smartjelly.ai> (self)\nPranav Sharma <pranav@example.com> (accepted)\nRoom 4 <c_123@resource.calendar.google.com> (accepted)\nPriya <priya@example.com> (declined)\n <raj@acme.io> (needsAction)";
        assert_eq!(
            parse_attendees(lines),
            vec![
                Attendee { name: "Pranav Sharma".into(), email: Some("pranav@example.com".into()) },
                Attendee { name: "raj".into(), email: Some("raj@acme.io".into()) },
            ]
        );
    }

    #[test]
    fn a_company_domain_is_not_a_mailbox_provider() {
        assert_eq!(company_domain(Some("pranav@example.com")).as_deref(), Some("example.com"));
        assert_eq!(company_domain(Some("someone@gmail.com")), None);
        assert_eq!(company_domain(None), None);
    }

    #[test]
    fn a_booking_mail_gives_the_invitee_email() {
        let mail = "New Event: Pranav Sharma - 03:30pm Fri, 16 Oct 2026 - 30 Minute Meeting - Hi Nishant Chinchole, A new event has been scheduled. Event Type: 30 Minute Meeting Invitee: Pranav Sharma Invitee Email: pranav@example.com Event Date/Time: 03:30pm";
        assert_eq!(email_after_invitee(mail, "Pranav Sharma").as_deref(), Some("pranav@example.com"));
        assert_eq!(email_after_invitee(mail, "Rahul Mehta"), None);
        assert_eq!(email_after_invitee("Invitee: Pranav Sharma and much more text that runs on far past where the email tag would be expected Invitee Email: x@y.co", "Pranav Sharma"), None);
    }
}
