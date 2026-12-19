//! Reads the connected Google apps into memory, straight from Google to
//! this Mac (`google_auth.rs`), every few minutes and on "Sync now".
//!
//! How each one complements what Smart Jelly reads off the screen, rather
//! than competing with it:
//!
//! * **Gmail** -- each email becomes a capture event and runs through the
//!   pipeline screen-read mail always used: threads and messages, the mail
//!   list, open loops and their closing, people. While Gmail is connected
//!   it is the source of truth for mail: a Gmail page read off the screen
//!   stays as "what you looked at, when", but is no longer parsed into
//!   messages (`conversations::enqueue_structuring`), so nothing is in
//!   memory twice.
//! * **Calendar** -- every event from 6 months back to 4 months ahead,
//!   searchable, and the source of upcoming meetings, including the ones
//!   booked through Calendly. Screen reading still catches meetings agreed
//!   in a chat that never reached a calendar.
//! * **Contacts** -- cards that add to what is known about a person
//!   (`Storage::gcontact_line`) and give an email address its name.
//! * **Drive** -- Docs, Sheets and Slides edited in the last 6 months, as
//!   searchable text.
//!
//! Nothing here sends anything to Smart Jelly's servers. What the reasoning
//! later does with a synced email is what it does with any capture.

use std::time::Duration;

use tauri::{AppHandle, Emitter, Manager};

use crate::storage::{GcalEvent, GdriveFile, Storage};

const EVERY: Duration = Duration::from_secs(10 * 60);
/// Calendar alone is read this often: a meeting moved or deleted in Google
/// Calendar must leave Today and its brief within minutes.
const CALENDAR_EVERY: Duration = Duration::from_secs(2 * 60);
/// How old an email can be and still open a loop (see `take_mail`).
const ACTIONABLE_MAIL_MS: i64 = 7 * 86_400_000;
const DAY: i64 = 86_400_000;

static SYNCING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Gmail is connected and syncing, so it is the source of truth for mail
/// (see the module doc). Read on every capture, so a flag, not a Keychain
/// read: set at start and by each sync, cleared on disconnect.
static GMAIL_IS_SOURCE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn gmail_is_source() -> bool {
    GMAIL_IS_SOURCE.load(std::sync::atomic::Ordering::Relaxed)
}

/// Starts the background loop. Cheap when nothing is connected.
pub fn start(app: AppHandle) {
    if crate::google_auth::load().is_some_and(|t| t.has("gmail") && !t.refresh_token.is_empty()) {
        GMAIL_IS_SOURCE.store(true, std::sync::atomic::Ordering::Relaxed);
    }
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_secs(20));
        let mut last_full: Option<std::time::Instant> = None;
        loop {
            if crate::features::enabled(&app.state::<Storage>(), "google_apps") {
                if !crate::google_auth::connected() {
                    crate::db_lock::note_timing("[google] sync skipped: no Google sign-in could be read");
                } else if last_full.is_none_or(|t| t.elapsed() >= EVERY) {
                    sync_all(&app);
                    last_full = Some(std::time::Instant::now());
                } else {
                    sync_calendar_now(&app);
                }
            }
            std::thread::sleep(CALENDAR_EVERY);
        }
    });
}

/// One pass over every app that was granted. Returns a line per app.
pub fn sync_all(app: &AppHandle) -> Vec<String> {
    use std::sync::atomic::Ordering;
    if SYNCING.swap(true, Ordering::SeqCst) {
        return vec!["A sync is already running.".into()];
    }
    let storage = app.state::<Storage>();
    let Some(tokens) = crate::google_auth::load_patiently() else {
        SYNCING.store(false, Ordering::SeqCst);
        crate::db_lock::note_timing("[google] sync skipped: no Google sign-in could be read");
        return vec!["Google apps aren't connected.".into()];
    };
    let mut report = Vec::new();
    let mut run = |name: &str, granted: bool, f: &dyn Fn() -> Result<String, String>| {
        if !granted {
            set_status(&storage, name, None, Some("not allowed on Google's screen"));
            return;
        }
        match f() {
            Ok(line) => {
                println!("[google] {name}: {line}");
                // perf.log too: the released app's println goes nowhere
                // (2026-10-25), and the sync state was unreadable from
                // outside while its newest mail sat at 12 October.
                crate::db_lock::note_timing(&format!("[google] {name}: {line}"));
                set_status(&storage, name, Some(&line), None);
                report.push(format!("{name}: {line}"));
            }
            Err(e) => {
                println!("[google] {name} failed: {e}");
                crate::db_lock::note_timing(&format!("[google] {name} failed: {e}"));
                set_status(&storage, name, None, Some(&e));
                report.push(format!("{name}: {e}"));
            }
        }
    };
    // Mail, then calendar, then the rest: an
    // invitation or cancellation email is in before the calendar is read.
    GMAIL_IS_SOURCE.store(tokens.has("gmail"), Ordering::Relaxed);
    run("gmail", tokens.has("gmail"), &|| sync_gmail(app, &storage, &tokens.email));
    run("calendar", tokens.has("calendar"), &|| sync_calendar(&storage));
    run("contacts", tokens.has("contacts"), &|| sync_contacts(&storage));
    run("drive", tokens.has("drive"), &|| sync_drive(&storage));
    storage.set_string_setting("google_last_sync", &crate::jobs::now_ms().to_string());
    SYNCING.store(false, Ordering::SeqCst);
    retire_gone_briefs(app, &storage);
    let _ = app.emit("google-synced", ());
    let _ = app.emit("tasks-changed", ());
    report
}

const SAME_MEETING_SYSTEM: &str = crate::named_prompt!("google_sync.same_meeting_system", "You check meetings Smart Jelly noted from the user's screen (the Google Calendar page or an invitation email) against what the user's Google Calendar holds now. For each NOTED meeting, decide whether one of the CALENDAR events near its time is the same meeting (titles and names can differ: a nickname, a surname, a reworded title, a moved half hour). If none is, the meeting was cancelled or deleted. Answer JSON only: {\"still_on\": [ids of NOTED meetings that are on the calendar]}.");

/// Meetings noted from the screen that the Calendar API no longer has are
/// closed as cancelled. With no calendar event near the time it is clear;
/// with events nearby that match by nothing simple, the model decides from
/// both records (code gathers, the model decides). A failed
/// judgement closes nothing.
fn check_meetings_against_calendar(storage: &Storage, synced_at: i64, window_end: i64) {
    let found = storage.meetings_to_check_against_calendar(synced_at, window_end);
    if found.is_empty() {
        return;
    }
    let mut gone: Vec<String> = found.iter().filter(|(_, near)| near.is_empty()).map(|(t, _)| t.id.clone()).collect();
    let unsure: Vec<&(crate::storage::Task, Vec<GcalEvent>)> = found.iter().filter(|(_, near)| !near.is_empty()).collect();
    if !unsure.is_empty() {
        let prompt = unsure
            .iter()
            .map(|(t, near)| {
                let events = near
                    .iter()
                    .map(|e| format!("  - \"{}\" {} to {}; {}", e.title, crate::episodes::clock_time(e.start_ms), crate::episodes::clock_time(e.end_ms), e.attendee_names().join(", ")))
                    .collect::<Vec<_>>()
                    .join("\n");
                format!(
                    "NOTED {}: \"{}\" at {}{}\nCALENDAR near it:\n{events}",
                    t.id,
                    t.description,
                    t.deadline_ts.map(crate::episodes::clock_time).unwrap_or_default(),
                    t.contact.as_deref().map(|c| format!(", with {c}")).unwrap_or_default()
                )
            })
            .collect::<Vec<_>>()
            .join("\n\n");
        let prompt = crate::scrub::for_model(&prompt);
        match crate::openai::generate_json(SAME_MEETING_SYSTEM, &prompt, "meeting_on_calendar")
            .ok()
            .and_then(|raw| serde_json::from_str::<serde_json::Value>(&raw).ok())
        {
            Some(v) => {
                let still: Vec<&str> = v.get("still_on").and_then(|a| a.as_array()).map(|a| a.iter().filter_map(|x| x.as_str()).collect()).unwrap_or_default();
                gone.extend(unsure.iter().filter(|(t, _)| !still.contains(&t.id.as_str())).map(|(t, _)| t.id.clone()));
            }
            None => crate::db_lock::note_timing("[google] calendar: could not judge which noted meetings are still on the calendar; closed none of those"),
        }
    }
    let closed = storage.close_cancelled_meetings(&gone);
    if !closed.is_empty() {
        crate::db_lock::note_timing(&format!("[google] calendar: {} meeting(s) no longer on Google Calendar, closed", closed.len()));
    }
}

/// Calendar and Gmail, between full syncs: what changes by the minute.
/// Quiet unless something changed.
fn sync_calendar_now(app: &AppHandle) {
    use std::sync::atomic::Ordering;
    if SYNCING.swap(true, Ordering::SeqCst) {
        return;
    }
    let storage = app.state::<Storage>();
    let tokens = crate::google_auth::load_patiently();
    let granted = tokens.as_ref().is_some_and(|t| t.has("calendar"));
    // Mail first: an invitation or a
    // cancellation email lands before the calendar is read.
    if let Some(t) = tokens.as_ref().filter(|t| t.has("gmail")) {
        match sync_gmail(app, &storage, &t.email) {
            Ok(line) => {
                if !line.starts_with("0 new") {
                    crate::db_lock::note_timing(&format!("[google] gmail: {line}"));
                }
                set_status(&storage, "gmail", Some(&line), None);
            }
            Err(e) => {
                crate::db_lock::note_timing(&format!("[google] gmail failed: {e}"));
                set_status(&storage, "gmail", None, Some(&e));
            }
        }
    }
    let result = if granted { Some(sync_calendar(&storage)) } else { None };
    SYNCING.store(false, Ordering::SeqCst);
    match result {
        Some(Ok(line)) => {
            if storage.get_string_setting("google_calendar_last_line", "") != line {
                crate::db_lock::note_timing(&format!("[google] calendar: {line}"));
                storage.set_string_setting("google_calendar_last_line", &line);
            }
            set_status(&storage, "calendar", Some(&line), None);
            retire_gone_briefs(app, &storage);
            let _ = app.emit("tasks-changed", ());
        }
        Some(Err(e)) => {
            crate::db_lock::note_timing(&format!("[google] calendar failed: {e}"));
            set_status(&storage, "calendar", None, Some(&e));
        }
        None => {}
    }
}

/// A brief for a meeting that is no longer on the calendar, or no longer
/// open, leaves "Jelly got these ready".
fn retire_gone_briefs(app: &AppHandle, storage: &Storage) {
    if storage.retire_briefs_for_gone_meetings(crate::jobs::now_ms()) > 0 {
        let _ = app.emit("ready-changed", ());
    }
}

/// An email address for an exactly named person on this Mac.
pub fn email_for_name(storage: &Storage, name: &str) -> Option<String> {
    // An exact match only: a contact or a person of that name, or a
    // candidate `who_is_meant` listed, named back exactly as listed (the
    // model never sees addresses, only "[email]", so a name is how it
    // chooses). Anything else is gathered and decided by the model.
    if let Some(e) = storage.known_email_for_name(name) {
        return Some(e);
    }
    let wanted = name.trim().trim_matches('"');
    people_named(storage, wanted)
        .into_iter()
        .find(|p| p.email.is_some() && p.shown.trim().trim_matches('"').eq_ignore_ascii_case(wanted))
        .and_then(|p| p.email)
}

/// Everyone a name could mean, with the evidence, for the model to decide
/// from: what the Mac holds, plus the people Gmail's own search turns up
/// in From, To and Cc headers (up to ten messages) when connected.
pub fn people_named(storage: &Storage, name: &str) -> Vec<crate::storage::NamedPerson> {
    let mut out = storage.people_named(name);
    let first = name.trim().split_whitespace().next().unwrap_or(name).to_lowercase();
    if first.chars().count() < 3 || !crate::google_auth::connected() {
        return out;
    }
    for p in gmail_people_named(storage, &first) {
        if !out.iter().any(|o| o.email.is_some() && o.email == p.email) {
            out.push(p);
        }
    }
    out
}

/// Gmail's From/To/Cc people for a first name, kept ten minutes.
///
/// Live 2026-10-30: "schedule a meet with Pranav" called the calendar tool
/// three times, and every call read ten messages one after another: 9 to
/// 11 s each, half a minute of a voice conversation spent on the same
/// lookup. Now the ten are read at once, and a retry reuses the answer.
fn gmail_people_named(storage: &Storage, first: &str) -> Vec<crate::storage::NamedPerson> {
    static SEEN: std::sync::Mutex<Vec<(String, std::time::Instant, Vec<crate::storage::NamedPerson>)>> = std::sync::Mutex::new(Vec::new());
    const KEEP: Duration = Duration::from_secs(600);
    if let Some((_, _, found)) = SEEN.lock().unwrap().iter().find(|(n, at, _)| n == first && at.elapsed() < KEEP) {
        return found.clone();
    }
    let base = "https://gmail.googleapis.com/gmail/v1/users/me";
    let Ok(list) = get(storage, &format!("{base}/messages?maxResults=10&q={}", enc(&format!("{first} -in:spam -in:trash")))) else { return Vec::new() };
    let ids: Vec<String> = list
        .get("messages")
        .and_then(|m| m.as_array())
        .into_iter()
        .flatten()
        .filter_map(|m| m.get("id").and_then(|i| i.as_str()).map(str::to_string))
        .collect();
    let metas: Vec<serde_json::Value> = std::thread::scope(|scope| {
        let handles: Vec<_> = ids
            .iter()
            .map(|id| scope.spawn(move || get(storage, &format!("{base}/messages/{}?format=metadata&metadataHeaders=From&metadataHeaders=To&metadataHeaders=Cc&metadataHeaders=Subject", enc(id))).ok()))
            .collect();
        handles.into_iter().filter_map(|h| h.join().ok().flatten()).collect()
    });
    let mut found: Vec<crate::storage::NamedPerson> = Vec::new();
    for v in &metas {
        let headers: Vec<(String, String)> = v
            .pointer("/payload/headers")
            .and_then(|h| h.as_array())
            .into_iter()
            .flatten()
            .filter_map(|h| Some((h.get("name")?.as_str()?.to_string(), h.get("value")?.as_str()?.to_string())))
            .collect();
        let subject = headers.iter().find(|(n, _)| n == "Subject").map(|(_, v)| v.chars().take(60).collect::<String>()).unwrap_or_default();
        for (n, value) in &headers {
            if n == "Subject" {
                continue;
            }
            for part in value.split(',') {
                let Some((shown, addr)) = part.trim().rsplit_once('<') else { continue };
                let addr = addr.trim_end_matches('>').trim().to_lowercase();
                let shown = shown.trim().trim_matches('"');
                if !addr.contains('@') || !shown.to_lowercase().split(|c: char| !c.is_alphanumeric()).any(|w| w == first) {
                    continue;
                }
                if found.iter().any(|p| p.email.as_deref() == Some(addr.as_str())) {
                    continue;
                }
                found.push(crate::storage::NamedPerson { shown: shown.to_string(), email: Some(addr), seen: format!("in Gmail ({n} of \"{subject}\")") });
            }
        }
    }
    let mut seen = SEEN.lock().unwrap();
    seen.retain(|(n, at, _)| n != first && at.elapsed() < KEEP);
    seen.push((first.to_string(), std::time::Instant::now(), found.clone()));
    found
}

/// The one person a name means, decided by a model over everything this
/// Mac holds about who the user is and who carries that name -- or `None`
/// when the evidence does not settle it.
///
/// Live 2026-10-30: the candidates for "Pranav" were a contact saved as
/// "Pranav Brother" (no address), a "Pranav Chang", and a Gmail sender
/// "Pranav Chinchole" writing about a launch, while the profile named
/// the reader's brother. The voice model was handed that
/// list and failed to put it together across five turns. The decision is
/// the same "gather, the model decides" as before; it is now made by a
/// call that reads the profile beside the list, once.
pub fn pick_person(storage: &Storage, name: &str) -> Option<(String, String, String)> {
    let people: Vec<crate::storage::NamedPerson> = people_named(storage, name).into_iter().collect();
    let with_mail: Vec<&crate::storage::NamedPerson> = people.iter().filter(|p| p.email.is_some()).collect();
    if with_mail.is_empty() {
        return None;
    }
    let prompt = pick_prompt(name, &people, &crate::profile::about_block(storage));
    let raw = crate::openai::generate_json(PICK_SYSTEM, &prompt, "who_is_meant").ok()?;
    let (n, why) = parse_pick(&raw)?;
    let chosen = people.get(n.checked_sub(1)?)?;
    let email = chosen.email.clone()?;
    println!("[google] {name:?} taken as {:?}: {why}", chosen.shown);
    Some((chosen.shown.clone(), email, why))
}

const PICK_SYSTEM: &str = crate::named_prompt!("google_sync.pick_system", "You decide which person the user means by a name they used when asking for a meeting or an email. You may get what is known about the user (who their family, colleagues and friends are), then THE NAME THEY USED and EVERYONE UNDER THAT NAME: a numbered list of everyone their computer holds under that name, with where each was seen and whether it has an email address. Entries can be the same person under different names: a contact saved as a relation (\"Sam Brother\") and a sender with the user's surname are one person when the profile says so. Pick a numbered entry that HAS an email address. Pick only when the evidence settles it; when two people with addresses fit equally, answer null. Respond with JSON only: {\"pick\": <number or null>, \"why\": \"<one short reason>\"}");

fn pick_prompt(name: &str, people: &[crate::storage::NamedPerson], about: &str) -> String {
    let mut p = String::new();
    if !about.trim().is_empty() {
        p.push_str(about.trim());
        p.push_str("\n\n");
    }
    p.push_str(&format!("THE NAME THEY USED: {name}\nEVERYONE UNDER THAT NAME:\n"));
    for (i, person) in people.iter().enumerate() {
        let mail = match &person.email {
            Some(e) => match address_note(e) {
                Some(n) => format!("has an email address; {n}"),
                None => "has an email address".to_string(),
            },
            None => "no email address".to_string(),
        };
        p.push_str(&format!("{}. \"{}\": {}; {mail}\n", i + 1, person.shown, person.seen));
    }
    p
}

fn parse_pick(raw: &str) -> Option<(usize, String)> {
    let v: serde_json::Value = serde_json::from_str(raw.get(raw.find('{')?..=raw.rfind('}')?)?).ok()?;
    let n = v.get("pick")?.as_u64()? as usize;
    let why = v.get("why").and_then(|w| w.as_str()).unwrap_or("").trim().to_string();
    Some((n, why))
}

/// What an agent can read through this Mac, one line for its mind:
/// an agent that knows which account is connected works from it, where
/// one that does not searches memory and gives up.
/// `agent`: the agent asking, whose connectors are the ones the person
/// switched on for it (empty: Jelly itself).
pub fn access_for_agent(storage: &Storage, agent: &str) -> String {
    format!("{} {} {} {}\n{}", google_access(storage), crate::coding::access_line(storage), crate::edits::access_line(storage), crate::connectors::access_line(storage, agent), crate::memory_tools::agent_access_line())
}

fn google_access(storage: &Storage) -> String {
    let Some(t) = crate::google_auth::load().filter(|t| !t.refresh_token.is_empty()) else {
        return "Google: not connected on this Mac. Their mail, calendar, contacts and Drive are only in memory, as far as Smart Jelly saw them on screen.".into();
    };
    if !crate::features::enabled(storage, "google_apps") {
        return "Google: not switched on for this person. Their mail, calendar, contacts and Drive are only in memory.".into();
    }
    // The sign-in has expired or was removed: the agent says so and what
    // to do, not that a search "returned an error" (mail was never read and the
    // person was not told why).
    if !storage.get_string_setting("google_trouble", "").is_empty() {
        return format!(
            "Google: was connected as {}, but that access has expired or was removed, so their mail, calendar, contacts and Drive cannot be read right now. Do not try the google tool. When the task needs one of them, tell the person in one line that Google needs connecting again in Settings, Connected apps, and carry on with what you can do without it.",
            t.email
        );
    }
    let apps: Vec<&str> = [("gmail", "Gmail"), ("calendar", "Calendar"), ("contacts", "Contacts"), ("drive", "Drive")]
        .into_iter()
        .filter(|(k, _)| t.has(k))
        .map(|(_, v)| v)
        .collect();
    format!(
        "Google: connected as {} ({}), read live with the google tool. Any other Google account is not connected here; in the browser it may be signed in (authuser).",
        t.email,
        if apps.is_empty() { "no apps allowed".to_string() } else { apps.join(", ") }
    )
}

/// An agent's look into one Google app, run on this Mac: mail is a live
/// Gmail search (Gmail's own syntax, "from:lu.ma after:2026/09/01"); the
/// others read what the sync keeps here.
pub fn for_agent(storage: &Storage, vectors: &crate::vector_store::VectorStore, app: &str, args: &serde_json::Value) -> String {
    let now = crate::jobs::now_ms();
    let s = |k: &str| args.get(k).and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
    match app {
        "mail" => {
            let query = s("query");
            if query.is_empty() {
                return crate::memory_tools::handle(storage, vectors, "mail", &serde_json::json!({ "days": args.get("days").and_then(|d| d.as_i64()).unwrap_or(7) }), now);
            }
            let max = args.get("max").and_then(|m| m.as_u64()).unwrap_or(50) as usize;
            gmail_search(storage, &query, max).unwrap_or_else(|e| format!("Gmail search \"{query}\" did not run: {e}"))
        }
        "calendar" => crate::memory_tools::handle(storage, vectors, "calendar", &serde_json::json!({ "start_date": s("start_date"), "end_date": s("end_date") }), now),
        "contacts" => crate::memory_tools::handle(storage, vectors, "contacts", &serde_json::json!({ "query": s("query") }), now),
        "drive" => crate::memory_tools::handle(storage, vectors, "documents", &serde_json::json!({ "name": s("query") }), now),
        other => format!("No Google app called \"{other}\": mail, calendar, contacts or drive."),
    }
}

/// A one-time code `site` mailed to the person since `since_ms`, from their
/// connected Gmail (an agent signing in to a site waited
/// on a code that sat in the connected inbox). It goes back to the agent's
/// browser only, typed straight into the page: never logged here, never in
/// a prompt. None when no such mail has come yet.
pub fn mail_code(storage: &Storage, site: &str, since_ms: i64) -> Option<String> {
    if !crate::google_auth::connected() {
        return None;
    }
    let host = site.trim().trim_start_matches("www.").to_lowercase();
    let stem = host.split('.').next().unwrap_or("").to_string();
    if stem.chars().count() < 2 {
        return None;
    }
    let base = "https://gmail.googleapis.com/gmail/v1/users/me";
    let list = get(storage, &format!("{base}/messages?maxResults=10&q={}", enc("newer_than:1d -in:spam -in:trash"))).ok()?;
    let me = crate::google_auth::load().map(|t| t.email).unwrap_or_default();
    for m in list.get("messages").and_then(|m| m.as_array()).into_iter().flatten() {
        let Some(id) = m.get("id").and_then(|i| i.as_str()) else { continue };
        let Ok(v) = get(storage, &format!("{base}/messages/{}?format=full", enc(id))) else { continue };
        let Some(mail) = mail_from_api(&v, &me) else { continue };
        // Newest first: older than the sign-in means nothing newer came.
        if mail.ts < since_ms - 60_000 {
            break;
        }
        let from_site = mail.from_email.rsplit_once('@').is_some_and(|(_, d)| d.to_lowercase().contains(&stem)) || mail.from_name.to_lowercase().contains(&stem) || mail.subject.to_lowercase().contains(&stem);
        if !from_site || mail.sent_by_me || crate::guard::is_never_read_event(Some(&mail.subject), &mail.body) {
            continue;
        }
        let body: String = mail.body.chars().take(3_000).collect();
        if let Some(code) = code_in(&format!("{}\n{}", mail.subject, body)) {
            return Some(code);
        }
    }
    None
}

/// The one-time code in a sign-in mail: a run of 4 to 8 digits next to
/// words that call it a code, six digits first.
pub fn code_in(text: &str) -> Option<String> {
    static DIGITS: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let re = DIGITS.get_or_init(|| regex::Regex::new(r"(?:^|[^0-9])([0-9]{4,8})(?:[^0-9]|$)").expect("code pattern"));
    let mut best: Option<(u8, String)> = None;
    for c in re.captures_iter(text) {
        let Some(m) = c.get(1) else { continue };
        let (mut start, mut end) = (m.start().saturating_sub(80), (m.end() + 80).min(text.len()));
        while !text.is_char_boundary(start) {
            start -= 1;
        }
        while !text.is_char_boundary(end) {
            end += 1;
        }
        let near = text[start..end].to_lowercase();
        if !["code", "otp", "verif", "sign in", "sign-in", "log in", "login", "passcode", "one-time", "one time"].iter().any(|w| near.contains(w)) {
            continue;
        }
        let rank = match m.as_str().len() {
            6 => 0,
            8 | 7 => 1,
            _ => 2,
        };
        if best.as_ref().is_none_or(|(r, _)| rank < *r) {
            best = Some((rank, m.as_str().to_string()));
        }
    }
    best.map(|(_, c)| c)
}

/// What Gmail's own search finds for `query`, any date, newest first, up
/// to `max` mails, each read in full (quoted replies cut). For an Ask
/// Jelly question about something particular in the mail: the stored
/// recent mail only went back a week and its list showed each mail's
/// first line, so "what did Pranav say about the launch?" was refused
/// with a "Launch plan review" thread in Gmail (live 2026-10-28).
/// Banking, crypto and key mail is left out, as everywhere.
pub fn gmail_read(storage: &Storage, query: &str, max: usize) -> Result<Vec<Mail>, String> {
    if !crate::google_auth::connected() {
        return Err("Google isn't connected on this Mac".into());
    }
    let base = "https://gmail.googleapis.com/gmail/v1/users/me";
    let q = format!("{} -in:spam -in:trash", query.trim());
    let v = get(storage, &format!("{base}/messages?maxResults={}&q={}", max.clamp(1, 20), enc(&q)))?;
    let ids: Vec<String> = v.get("messages").and_then(|m| m.as_array()).into_iter().flatten().filter_map(|m| m.get("id")?.as_str().map(str::to_string)).collect();
    let me = crate::google_auth::load().map(|t| t.email).unwrap_or_default();
    let me = me.as_str();
    let mut mails: Vec<Mail> = std::thread::scope(|sc| {
        let handles: Vec<_> = ids
            .iter()
            .map(|id| sc.spawn(move || get(storage, &format!("{base}/messages/{}?format=full", enc(id))).ok().and_then(|v| mail_from_api(&v, me))))
            .collect();
        handles.into_iter().filter_map(|h| h.join().ok().flatten()).collect()
    });
    mails.retain(|m| !crate::guard::is_never_read_event(Some(&m.subject), &m.body));
    mails.sort_by(|a, b| b.ts.cmp(&a.ts));
    Ok(mails)
}

/// Mails from `gmail_read` as a prompt block: who wrote to whom, when,
/// the subject and what the mail says.
pub fn mails_block(mails: &[Mail], per_mail_chars: usize) -> String {
    mails
        .iter()
        .map(|m| {
            let from = if m.sent_by_me { "the user".to_string() } else if m.from_name.is_empty() { m.from_email.clone() } else { m.from_name.clone() };
            let body: String = m.body.trim().chars().take(per_mail_chars).collect();
            format!("- {} · from {from} · to {} · {}\n{}", crate::episodes::clock_date(m.ts), m.to.trim(), m.subject, body)
        })
        .collect::<Vec<_>>()
        .join("\n\n")
}

/// A mail read through Gmail's API as an answer's source: "Gmail ·
/// <subject>", opening its thread. Built like `drive_source`.
pub fn mail_source(m: &Mail, account: &str) -> crate::storage::Event {
    let hash = m.id.bytes().fold(1_469_598_103_934_665_603u64, |h, b| (h ^ b as u64).wrapping_mul(1_099_511_628_211));
    crate::storage::Event {
        id: -((hash >> 2) as i64) - 1,
        ts_utc: m.ts,
        app_name: "Gmail".to_string(),
        bundle_id: None,
        window_title: Some(m.subject.clone()),
        source_type: "google".to_string(),
        content: gmail_thread_url(account, if m.thread_id.is_empty() { &m.id } else { &m.thread_id }),
        char_count: 0,
        redaction_count: 0,
        salience_score: None,
        recapture_count: 0,
        site: None,
    }
}

/// A live Gmail search: up to `max` messages, newest first, each as date ·
/// sender (name and domain) · subject: snippet. Banking, crypto and key
/// mail is left out, as everywhere, and counted.
pub fn gmail_search(storage: &Storage, query: &str, max: usize) -> Result<String, String> {
    if !crate::google_auth::connected() {
        return Err("Google isn't connected on this Mac".into());
    }
    let max = max.clamp(1, 200);
    let base = "https://gmail.googleapis.com/gmail/v1/users/me";
    let q = format!("{query} -in:spam -in:trash");
    let mut ids: Vec<String> = Vec::new();
    let mut page: Option<String> = None;
    let mut estimate = 0u64;
    for _ in 0..4 {
        let want = (max - ids.len()).min(100);
        let url = match &page {
            Some(p) => format!("{base}/messages?maxResults={want}&q={}&pageToken={}", enc(&q), enc(p)),
            None => format!("{base}/messages?maxResults={want}&q={}", enc(&q)),
        };
        let v = get(storage, &url)?;
        estimate = estimate.max(v.get("resultSizeEstimate").and_then(|n| n.as_u64()).unwrap_or(0));
        ids.extend(v.get("messages").and_then(|m| m.as_array()).into_iter().flatten().filter_map(|m| m.get("id")?.as_str().map(str::to_string)));
        page = v.get("nextPageToken").and_then(|p| p.as_str()).map(str::to_string);
        if page.is_none() || ids.len() >= max {
            break;
        }
    }
    let more = page.is_some();
    // Eight at a time: a hundred one by one took most of a minute.
    let mut rows: Vec<(i64, String, String, String)> = Vec::new();
    for chunk in ids.chunks(8) {
        let got: Vec<Option<(i64, String, String, String)>> = std::thread::scope(|sc| {
            let handles: Vec<_> = chunk
                .iter()
                .map(|id| {
                    sc.spawn(move || {
                        let v = get(storage, &format!("{base}/messages/{}?format=metadata&metadataHeaders=From&metadataHeaders=Subject", enc(id))).ok()?;
                        let header = |name: &str| -> String {
                            v.pointer("/payload/headers")
                                .and_then(|h| h.as_array())
                                .into_iter()
                                .flatten()
                                .find(|h| h.get("name").and_then(|n| n.as_str()).is_some_and(|n| n.eq_ignore_ascii_case(name)))
                                .and_then(|h| h.get("value")?.as_str())
                                .unwrap_or("")
                                .to_string()
                        };
                        let ts = v.get("internalDate").and_then(|d| d.as_str()).and_then(|d| d.parse::<i64>().ok()).unwrap_or(0);
                        let snippet = v.get("snippet").and_then(|s| s.as_str()).unwrap_or("").replace("&#39;", "'").replace("&quot;", "\"").replace("&amp;", "&").replace("&lt;", "<").replace("&gt;", ">");
                        Some((ts, header("From"), header("Subject"), snippet))
                    })
                })
                .collect();
            handles.into_iter().map(|h| h.join().ok().flatten()).collect()
        });
        rows.extend(got.into_iter().flatten());
    }
    let mut left_out = 0;
    let mut lines: Vec<String> = Vec::new();
    rows.sort_by(|a, b| b.0.cmp(&a.0));
    for (ts, from, subject, snippet) in rows {
        if crate::guard::is_never_read_event(Some(&subject), &format!("{subject}\n{snippet}")) {
            left_out += 1;
            continue;
        }
        // The sender as a name and a domain: enough to tell who sent it
        // and to search again (from:lu.ma), without a full address.
        let (name, addr) = split_address(&from);
        let domain = addr.rsplit_once('@').map(|(_, d)| d.to_string()).unwrap_or_default();
        let who = match (name.is_empty(), domain.is_empty()) {
            (false, false) => format!("{name} ({domain})"),
            (false, true) => name,
            (true, false) => domain,
            (true, true) => "unknown sender".into(),
        };
        let snippet: String = snippet.chars().take(140).collect();
        lines.push(format!("- {} · {who} · {}: {snippet}", crate::episodes::clock_date(ts), if subject.is_empty() { "(no subject)" } else { subject.as_str() }));
    }
    let account = crate::google_auth::load().map(|t| t.email).unwrap_or_default();
    let mut head = format!("Gmail search \"{query}\" in {account}: {} message(s), newest first", lines.len());
    if left_out > 0 {
        head.push_str(&format!("; {left_out} left out (never read: banking, crypto, keys)"));
    }
    if more {
        head.push_str(&format!("; about {estimate} match in all, so narrow the search (a date range, a subject) for the rest"));
    }
    if lines.is_empty() {
        return Ok(format!("{head}. Nothing matched: try the sender's domain (from:lu.ma), a subject word, or a wider date range."));
    }
    Ok(format!("{head}:\n{}", lines.join("\n")))
}

/// The user's family names, from the Mac account's full name (`id -F`,
/// "Nishant Chinchole" -> ["Chinchole"]), read once.
fn family_names() -> &'static [String] {
    static NAMES: std::sync::OnceLock<Vec<String>> = std::sync::OnceLock::new();
    NAMES.get_or_init(|| {
        let full = std::process::Command::new("id").arg("-F").output().ok().and_then(|o| String::from_utf8(o.stdout).ok()).unwrap_or_default();
        family_names_of(&full)
    })
}

fn family_names_of(full: &str) -> Vec<String> {
    full.split_whitespace().skip(1).map(|w| w.trim_matches(|c: char| !c.is_alphanumeric()).to_string()).filter(|w| w.chars().count() >= 3).collect()
}

/// What an address says that the model cannot see for itself: addresses
/// reach it as "[email]", so an address made of a first name and the user's family name lost
/// the one clue that the contact is the user's relative, and the
/// answer refused for want of an address (live 2026-10-25). A fact found here, not a decision; the model still decides.
pub fn address_note(email: &str) -> Option<String> {
    address_note_with(email, family_names())
}

fn address_note_with(email: &str, family: &[String]) -> Option<String> {
    let local: String = email.split('@').next()?.chars().filter(|c| c.is_alphanumeric()).collect::<String>().to_lowercase();
    family
        .iter()
        .find(|f| local.contains(&f.to_lowercase()))
        .map(|f| format!("the address carries the user's family name \"{f}\""))
}

/// A contacts line with its hidden address explained, when it says
/// something (see `address_note`).
pub fn with_address_note(line: &str) -> String {
    let note = line.split(|c: char| c.is_whitespace() || c == '<' || c == '>' || c == ',').find(|w| w.contains('@')).and_then(address_note);
    match note {
        Some(n) => format!("{line} ({n})"),
        None => line.to_string(),
    }
}

/// The candidates as a line for the model, which decides: the user's
/// profile and the conversation say who "Pranav" is; the tool does not.
pub fn who_is_meant(storage: &Storage, name: &str) -> String {
    let people = people_named(storage, name);
    if people.is_empty() {
        return format!("No one named {name:?} with an email address is known from the user's contacts, memory or mail. Ask the user for the address, then propose again with it.");
    }
    let lines: Vec<String> = people
        .iter()
        .map(|p| match &p.email {
            Some(e) => match address_note(e) {
                Some(n) => format!("- \"{}\" <{e}>: {}; {n}", p.shown, p.seen),
                None => format!("- \"{}\" <{e}>: {}", p.shown, p.seen),
            },
            None => format!("- \"{}\": {} (no email address)", p.shown, p.seen),
        })
        .collect();
    format!(
        "Who is meant by {name:?}? What this Mac holds:\n{}\nDecide from what you know about the user (their profile, who their people are, this conversation): entries can be the same person under different names (a contact saved as a relation, a sender whose address carries the user's surname). Propose again with the chosen person's name exactly as quoted above (addresses are hidden from you; the name is enough). Ask the user only when the evidence does not settle it, and then name the choices.",
        lines.join("\n")
    )
}

/// One line for the answering model on what Google holds here, when the
/// account is connected ("is my email connected?" was
/// answered "I can't tell from here"). Empty when it is not.
pub fn summary_for_model(storage: &Storage) -> String {
    let Some(t) = crate::google_auth::load().filter(|t| !t.refresh_token.is_empty()) else { return String::new() };
    if !crate::features::enabled(storage, "google_apps") {
        return String::new();
    }
    let c = storage.google_counts();
    let n = |k: &str| c.get(k).and_then(|v| v.as_i64()).unwrap_or(0);
    let newest = storage.newest_gmail_ts().map(crate::episodes::clock_date).unwrap_or_else(|| "none yet".into());
    let last = storage
        .get_string_setting("google_last_sync", "")
        .parse::<i64>()
        .ok()
        .map(|at| {
            let m = (crate::jobs::now_ms() as i64 - at).max(0) / 60_000;
            if m < 1 { "under a minute ago".to_string() } else { format!("{m} min ago") }
        })
        .unwrap_or_else(|| "not yet".into());
    format!(
        "GOOGLE APPS: connected as {} (read into this Mac's memory every 10 minutes; last read {last}). Gmail {} emails here, newest {newest}; Google Calendar {} events; Contacts {}; Drive {} documents. Questions about the user's mail, calendar, contacts or documents are answered from these, through the mail, calendar, contacts and documents tools.\n\n",
        t.email,
        n("gmail"),
        n("calendar"),
        n("contacts"),
        n("drive")
    )
}

fn set_status(storage: &Storage, app: &str, ok: Option<&str>, err: Option<&str>) {
    let mut all: serde_json::Value = serde_json::from_str(&storage.get_string_setting("google_status", "{}")).unwrap_or_else(|_| serde_json::json!({}));
    all[app] = serde_json::json!({ "at": crate::jobs::now_ms(), "ok": ok, "error": err });
    storage.set_string_setting("google_status", &all.to_string());
}

// ---- HTTP ------------------------------------------------------------------------

fn get(storage: &Storage, url: &str) -> Result<serde_json::Value, String> {
    let res = get_raw(storage, url)?;
    serde_json::from_str(&res).map_err(|e| format!("Google sent something unreadable: {e}"))
}

/// Whether Google said "slow down" rather than "no": rate and quota limits
/// (403 with a quota reason, 429) and its own hiccups (5xx) are retried.
pub fn retryable(status: u16, body: &str) -> bool {
    status == 429
        || status >= 500
        || (status == 403 && ["rateLimitExceeded", "userRateLimitExceeded", "Quota exceeded", "quotaExceeded"].iter().any(|k| body.contains(k)))
}

/// One GET, retried with growing waits (2, 4, 8, 16, 32 s) while Google
/// asks to slow down. The first Gmail sync reads hundreds of messages and
/// met the per-user per-minute limit (live 2026-10-09).
pub(crate) fn get_raw(storage: &Storage, url: &str) -> Result<String, String> {
    let mut wait = Duration::from_secs(2);
    let mut refreshed = false;
    for attempt in 0..6 {
        let token = crate::google_auth::access_token(storage)?;
        let (status, body) = crate::rt::block_on(async {
            let res = reqwest::Client::new()
                .get(url)
                .bearer_auth(&token)
                .timeout(Duration::from_secs(45))
                .send()
                .await
                .map_err(|e| format!("couldn't reach Google: {e}"))?;
            let status = res.status().as_u16();
            let body = res.text().await.map_err(|e| e.to_string())?;
            Ok::<_, String>((status, body))
        })?;
        if (200..300).contains(&status) {
            return Ok(body);
        }
        // A 401 is a dead token, not a slow Google: one refresh, one more try.
        if status == 401 && !refreshed {
            refreshed = true;
            println!("[google] 401 from Google; refreshing the access token and trying again");
            crate::google_auth::refresh_now(storage)?;
            continue;
        }
        if attempt < 5 && retryable(status, &body) {
            println!("[google] {status} from Google, waiting {}s and trying again", wait.as_secs());
            std::thread::sleep(wait);
            wait *= 2;
            continue;
        }
        let why = serde_json::from_str::<serde_json::Value>(&body)
            .ok()
            .and_then(|v| v.pointer("/error/message").and_then(|m| m.as_str()).map(str::to_string))
            .unwrap_or_else(|| body.chars().take(160).collect());
        return Err(format!("Google said {status}: {why}"));
    }
    Err("Google kept asking to slow down; the next sync carries on.".into())
}

/// A file's bytes (a Drive download, for an email attachment), with the
/// same retries as reads.
pub(crate) fn get_bytes(storage: &Storage, url: &str) -> Result<Vec<u8>, String> {
    let mut wait = Duration::from_secs(2);
    let mut refreshed = false;
    for attempt in 0..4 {
        let token = crate::google_auth::access_token(storage)?;
        let (status, body) = crate::rt::block_on(async {
            let res = reqwest::Client::new()
                .get(url)
                .bearer_auth(&token)
                .timeout(Duration::from_secs(90))
                .send()
                .await
                .map_err(|e| format!("couldn't reach Google: {e}"))?;
            let status = res.status().as_u16();
            let body = res.bytes().await.map_err(|e| e.to_string())?.to_vec();
            Ok::<_, String>((status, body))
        })?;
        if (200..300).contains(&status) {
            return Ok(body);
        }
        // A 401 is a dead token, not a slow Google: one refresh, one more try.
        if status == 401 && !refreshed {
            refreshed = true;
            println!("[google] 401 from Google; refreshing the access token and trying again");
            crate::google_auth::refresh_now(storage)?;
            continue;
        }
        let text = String::from_utf8_lossy(&body).to_string();
        if attempt < 3 && retryable(status, &text) {
            std::thread::sleep(wait);
            wait *= 2;
            continue;
        }
        let why = serde_json::from_str::<serde_json::Value>(&text)
            .ok()
            .and_then(|v| v.pointer("/error/message").and_then(|m| m.as_str()).map(str::to_string))
            .unwrap_or_else(|| text.chars().take(160).collect());
        return Err(format!("Google said {status}: {why}"));
    }
    Err("Google kept asking to slow down. Try again in a minute.".into())
}

/// One POST of a body that is not JSON (a whole email with its
/// attachments, to Gmail's upload endpoint), JSON back.
pub(crate) fn send_bytes(storage: &Storage, url: &str, content_type: &str, body: Vec<u8>) -> Result<serde_json::Value, String> {
    let mut wait = Duration::from_secs(2);
    let mut refreshed = false;
    for attempt in 0..4 {
        let token = crate::google_auth::access_token(storage)?;
        let (status, text) = crate::rt::block_on(async {
            let res = reqwest::Client::new()
                .post(url)
                .bearer_auth(&token)
                .header("content-type", content_type)
                .body(body.clone())
                .timeout(Duration::from_secs(120))
                .send()
                .await
                .map_err(|e| format!("couldn't reach Google: {e}"))?;
            let status = res.status().as_u16();
            let text = res.text().await.map_err(|e| e.to_string())?;
            Ok::<_, String>((status, text))
        })?;
        if (200..300).contains(&status) {
            return Ok(serde_json::from_str(&text).unwrap_or(serde_json::json!({})));
        }
        if status == 401 && !refreshed {
            refreshed = true;
            println!("[google] 401 from Google; refreshing the access token and trying again");
            crate::google_auth::refresh_now(storage)?;
            continue;
        }
        if attempt < 3 && retryable(status, &text) {
            std::thread::sleep(wait);
            wait *= 2;
            continue;
        }
        let why = serde_json::from_str::<serde_json::Value>(&text)
            .ok()
            .and_then(|v| v.pointer("/error/message").and_then(|m| m.as_str()).map(str::to_string))
            .unwrap_or_else(|| text.chars().take(200).collect());
        return Err(format!("Google said {status}: {why}"));
    }
    Err("Google kept asking to slow down. Try again in a minute.".into())
}

/// One write to a Google API (JSON in, JSON out), with the same retries
/// as reads. For the actions the reader confirms (`actions.rs`).
pub fn send_json(storage: &Storage, method: &str, url: &str, body: &serde_json::Value) -> Result<serde_json::Value, String> {
    let mut wait = Duration::from_secs(2);
    let mut refreshed = false;
    for attempt in 0..4 {
        let token = crate::google_auth::access_token(storage)?;
        let (status, text) = crate::rt::block_on(async {
            let client = reqwest::Client::new();
            let req = match method {
                "PATCH" => client.patch(url),
                "PUT" => client.put(url),
                "DELETE" => client.delete(url),
                _ => client.post(url),
            };
            // A DELETE carries no body (Calendar's answers 204 with none).
            let req = if method == "DELETE" { req } else { req.header("content-type", "application/json").body(body.to_string()) };
            let res = req
                .bearer_auth(&token)
                .timeout(Duration::from_secs(45))
                .send()
                .await
                .map_err(|e| format!("couldn't reach Google: {e}"))?;
            let status = res.status().as_u16();
            let text = res.text().await.map_err(|e| e.to_string())?;
            Ok::<_, String>((status, text))
        })?;
        if (200..300).contains(&status) {
            return Ok(serde_json::from_str(&text).unwrap_or(serde_json::json!({})));
        }
        if status == 401 && !refreshed {
            refreshed = true;
            println!("[google] 401 from Google; refreshing the access token and trying again");
            crate::google_auth::refresh_now(storage)?;
            continue;
        }
        if attempt < 3 && retryable(status, &text) {
            std::thread::sleep(wait);
            wait *= 2;
            continue;
        }
        let why = serde_json::from_str::<serde_json::Value>(&text)
            .ok()
            .and_then(|v| v.pointer("/error/message").and_then(|m| m.as_str()).map(str::to_string))
            .unwrap_or_else(|| text.chars().take(200).collect());
        return Err(format!("Google said {status}: {why}"));
    }
    Err("Google kept asking to slow down. Try again in a minute.".into())
}

pub fn enc(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

fn rfc3339(ms: i64) -> String {
    chrono::DateTime::<chrono::Utc>::from_timestamp_millis(ms).map(|t| t.to_rfc3339_opts(chrono::SecondsFormat::Secs, true)).unwrap_or_default()
}

fn parse_time(v: &serde_json::Value) -> Option<(i64, bool)> {
    if let Some(dt) = v.get("dateTime").and_then(|d| d.as_str()) {
        return chrono::DateTime::parse_from_rfc3339(dt).ok().map(|t| (t.timestamp_millis(), false));
    }
    let d = v.get("date").and_then(|d| d.as_str())?;
    let day = chrono::NaiveDate::parse_from_str(d, "%Y-%m-%d").ok()?;
    crate::tasks::at_time_ms(day, 0, 0).map(|ms| (ms, true))
}

// ---- calendar ----------------------------------------------------------------------

/// One event from the Calendar API, as kept. `None` for a cancelled one.
pub fn gcal_from_api(calendar_id: &str, v: &serde_json::Value) -> Option<GcalEvent> {
    if v.get("status").and_then(|s| s.as_str()) == Some("cancelled") {
        return None;
    }
    let (start_ms, all_day) = parse_time(v.get("start")?)?;
    let (end_ms, _) = parse_time(v.get("end")?).unwrap_or((start_ms + 30 * 60_000, all_day));
    let s = |k: &str| v.get(k).and_then(|x| x.as_str()).unwrap_or("").to_string();
    let mut my_response = None;
    let attendees: Vec<String> = v
        .get("attendees")
        .and_then(|a| a.as_array())
        .map(|a| {
            a.iter()
                .map(|p| {
                    let email = p.get("email").and_then(|x| x.as_str()).unwrap_or("");
                    let name = p.get("displayName").and_then(|x| x.as_str()).unwrap_or("");
                    let resp = p.get("responseStatus").and_then(|x| x.as_str()).unwrap_or("");
                    let me = p.get("self").and_then(|x| x.as_bool()).unwrap_or(false);
                    if me {
                        my_response = Some(resp.to_string());
                    }
                    let shown = if name.is_empty() { email.split('@').next().unwrap_or(email).to_string() } else { name.to_string() };
                    format!("{shown} <{email}> ({resp}){}", if me { " (self)" } else { "" })
                })
                .collect()
        })
        .unwrap_or_default();
    let organizer = v
        .pointer("/organizer/displayName")
        .or_else(|| v.pointer("/organizer/email"))
        .and_then(|x| x.as_str())
        .unwrap_or("")
        .to_string();
    let meet_link = v
        .get("hangoutLink")
        .and_then(|x| x.as_str())
        .map(str::to_string)
        .or_else(|| {
            v.pointer("/conferenceData/entryPoints").and_then(|e| e.as_array()).and_then(|e| {
                e.iter().find(|p| p.get("entryPointType").and_then(|t| t.as_str()) == Some("video")).and_then(|p| p.get("uri")?.as_str().map(str::to_string))
            })
        })
        .or_else(|| {
            // A Zoom or Meet link pasted into the location or description.
            let hay = format!("{} {}", s("location"), s("description"));
            hay.split_whitespace()
                .find(|w| w.contains("zoom.us/j/") || w.contains("meet.google.com/") || w.contains("teams.microsoft.com/l/meetup"))
                .map(|w| w.trim_matches(|c: char| c == '"' || c == '<' || c == '>' || c == ')' || c == '(').to_string())
        });
    let description = strip_html(&s("description"));
    Some(GcalEvent {
        id: format!("{calendar_id}|{}", s("id")),
        calendar_id: calendar_id.to_string(),
        title: if s("summary").trim().is_empty() { "(No title)".into() } else { s("summary") },
        description,
        location: s("location"),
        start_ms,
        end_ms,
        all_day,
        attendees: attendees.join("\n"),
        organizer,
        meet_link,
        html_link: v.get("htmlLink").and_then(|x| x.as_str()).map(str::to_string),
        my_response,
    })
}

fn sync_calendar(storage: &Storage) -> Result<String, String> {
    let now = crate::jobs::now_ms();
    // The first sync reaches back six months; later ones refresh a window
    // around today, where events move and get cancelled.
    let first = storage.get_string_setting("google_calendar_backfilled", "").is_empty();
    let (from, to) = if first { (now - 180 * DAY, now + 120 * DAY) } else { (now - 14 * DAY, now + 120 * DAY) };
    let list = get(storage, "https://www.googleapis.com/calendar/v3/users/me/calendarList?minAccessRole=reader&maxResults=100")?;
    let calendars: Vec<(String, String)> = list
        .get("items")
        .and_then(|i| i.as_array())
        .map(|a| {
            a.iter()
                .filter(|c| c.get("selected").and_then(|s| s.as_bool()).unwrap_or(c.get("primary").is_some()))
                .filter(|c| {
                    // Holidays and birthdays calendars are Google's, not the reader's day.
                    let id = c.get("id").and_then(|x| x.as_str()).unwrap_or("");
                    !id.contains("#holiday@") && !id.contains("#contacts@") && !id.contains("#weeknum@")
                })
                .filter_map(|c| Some((c.get("id")?.as_str()?.to_string(), c.get("summary").and_then(|x| x.as_str()).unwrap_or("").to_string())))
                .collect()
        })
        .unwrap_or_default();
    let mut total = 0usize;
    let mut upcoming = 0usize;
    for (cal_id, _) in &calendars {
        let mut kept: Vec<String> = Vec::new();
        let mut page: Option<String> = None;
        for _ in 0..20 {
            let mut url = format!(
                "https://www.googleapis.com/calendar/v3/calendars/{}/events?singleEvents=true&orderBy=startTime&maxResults=250&timeMin={}&timeMax={}",
                enc(cal_id),
                enc(&rfc3339(from)),
                enc(&rfc3339(to))
            );
            if let Some(p) = &page {
                url.push_str(&format!("&pageToken={}", enc(p)));
            }
            let v = get(storage, &url)?;
            for item in v.get("items").and_then(|i| i.as_array()).into_iter().flatten() {
                if let Some(e) = gcal_from_api(cal_id, item) {
                    if e.start_ms > now {
                        upcoming += 1;
                    }
                    kept.push(e.id.clone());
                    storage.upsert_gcal_event(&e);
                    total += 1;
                }
            }
            page = v.get("nextPageToken").and_then(|p| p.as_str()).map(str::to_string);
            if page.is_none() {
                break;
            }
        }
        storage.prune_gcal_window(cal_id, from, to, &kept);
    }
    // The API is the truth for meetings that came from the calendar: a copy
    // read off the Calendar page or an invitation email that Google no
    // longer has was cancelled.
    // (Every read above succeeded: a failed one returned early.)
    if !calendars.is_empty() {
        check_meetings_against_calendar(storage, now, to);
    }
    if first {
        storage.set_string_setting("google_calendar_backfilled", "1");
    }
    Ok(format!("{total} events from {} calendar(s), {upcoming} coming up", calendars.len()))
}

// ---- contacts ----------------------------------------------------------------------

fn sync_contacts(storage: &Storage) -> Result<String, String> {
    let mut n = 0usize;
    let mut other_skipped = false;
    for (base, other) in [
        ("https://people.googleapis.com/v1/people/me/connections?personFields=names,emailAddresses,phoneNumbers,organizations,birthdays&pageSize=1000", false),
        ("https://people.googleapis.com/v1/otherContacts?readMask=names,emailAddresses&pageSize=1000", true),
    ] {
        let mut page: Option<String> = None;
        for _ in 0..10 {
            let url = match &page {
                Some(p) => format!("{base}&pageToken={}", enc(p)),
                None => base.to_string(),
            };
            let v = match get(storage, &url) {
                Ok(v) => v,
                // "Other contacts" needs its own scope; without it the main list still counts.
                Err(e) if other => {
                    // perf.log too: the released app's println goes nowhere,
                    // and 166 contacts went missing from the count unexplained
                    // (2026-10-27). Google's error text names no person.
                    println!("[google] other contacts skipped: {e}");
                    crate::db_lock::note_timing(&format!("[google] other contacts skipped: {}", e.chars().take(160).collect::<String>()));
                    other_skipped = true;
                    break;
                }
                Err(e) => return Err(e),
            };
            let key = if other { "otherContacts" } else { "connections" };
            for p in v.get(key).and_then(|c| c.as_array()).into_iter().flatten() {
                let resource = p.get("resourceName").and_then(|r| r.as_str()).unwrap_or("");
                let name = p.pointer("/names/0/displayName").and_then(|x| x.as_str()).unwrap_or("").trim().to_string();
                let list = |field: &str, key: &str| -> String {
                    p.get(field)
                        .and_then(|a| a.as_array())
                        .map(|a| a.iter().filter_map(|x| x.get(key)?.as_str().map(|s| s.trim().to_lowercase())).collect::<Vec<_>>().join("\n"))
                        .unwrap_or_default()
                };
                let emails = list("emailAddresses", "value");
                if resource.is_empty() || (name.is_empty() && emails.is_empty()) {
                    continue;
                }
                let phones = p
                    .get("phoneNumbers")
                    .and_then(|a| a.as_array())
                    .map(|a| a.iter().filter_map(|x| x.get("value")?.as_str().map(str::to_string)).collect::<Vec<_>>().join("\n"))
                    .unwrap_or_default();
                let org = p.pointer("/organizations/0/name").and_then(|x| x.as_str()).unwrap_or("");
                let title = p.pointer("/organizations/0/title").and_then(|x| x.as_str()).unwrap_or("");
                let birthday = p
                    .pointer("/birthdays/0/date")
                    .and_then(|d| {
                        let m = d.get("month")?.as_u64()? as u32;
                        let day = d.get("day")?.as_u64()? as u32;
                        Some(crate::remembered_dates::format_value(m, day))
                    })
                    .unwrap_or_default();
                storage.upsert_gcontact(resource, &name, &emails, &phones, org, title, &birthday, other);
                n += 1;
            }
            page = v.get("nextPageToken").and_then(|p| p.as_str()).map(str::to_string);
            if page.is_none() {
                break;
            }
        }
    }
    Ok(if other_skipped { format!("{n} contacts (other contacts skipped this time)") } else { format!("{n} contacts") })
}

// ---- gmail ---------------------------------------------------------------------------

/// The parts of one email Smart Jelly keeps.
#[derive(Debug, Default, PartialEq)]
pub struct Mail {
    pub id: String,
    pub thread_id: String,
    pub subject: String,
    pub from_name: String,
    pub from_email: String,
    pub to: String,
    pub ts: i64,
    pub sent_by_me: bool,
    pub labels: Vec<String>,
    pub body: String,
}

/// "Jay Gardner <jay@x.com>" -> ("Jay Gardner", "jay@x.com").
pub fn split_address(raw: &str) -> (String, String) {
    let raw = raw.trim();
    if let (Some(a), Some(b)) = (raw.rfind('<'), raw.rfind('>')) {
        if a < b {
            let name = raw[..a].trim().trim_matches('"').trim().to_string();
            return (name, raw[a + 1..b].trim().to_lowercase());
        }
    }
    (String::new(), raw.trim_matches('"').to_lowercase())
}

/// Tags out, entities decoded, blank runs collapsed: enough to read an
/// HTML-only email as text.
pub fn strip_html(html: &str) -> String {
    if !html.contains('<') && !html.contains("&") {
        return html.to_string();
    }
    let mut out = String::with_capacity(html.len());
    let mut in_tag = false;
    let mut tag = String::new();
    let mut skip = false;
    for c in html.chars() {
        match c {
            '<' => {
                in_tag = true;
                tag.clear();
            }
            '>' if in_tag => {
                in_tag = false;
                let t = tag.trim_start_matches('/').split_whitespace().next().unwrap_or("").to_lowercase();
                if t == "style" || t == "script" || t == "head" {
                    skip = !tag.starts_with('/');
                }
                if matches!(t.as_str(), "br" | "p" | "div" | "tr" | "li" | "h1" | "h2" | "h3" | "table") {
                    out.push('\n');
                }
            }
            _ if in_tag => tag.push(c),
            _ if skip => {}
            _ => out.push(c),
        }
    }
    let decoded = out
        .replace("&nbsp;", " ")
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&#x27;", "'");
    let mut lines: Vec<&str> = Vec::new();
    for l in decoded.lines().map(str::trim) {
        if l.is_empty() && lines.last().is_some_and(|p| p.is_empty()) {
            continue;
        }
        lines.push(l);
    }
    lines.join("\n").trim().to_string()
}

/// The new words of an email: what comes before the quoted earlier
/// message ("On Tue, Jay wrote:", "> ..."), which the thread already holds.
pub fn without_quoted(text: &str) -> String {
    let mut out: Vec<&str> = Vec::new();
    for line in text.lines() {
        let t = line.trim();
        if t.starts_with('>') {
            continue;
        }
        let lower = t.to_lowercase();
        if (lower.starts_with("on ") && lower.ends_with("wrote:"))
            || lower.starts_with("-----original message-----")
            || lower.starts_with("________________________________")
            || (lower.starts_with("from:") && out.len() > 2)
        {
            break;
        }
        out.push(line);
    }
    out.join("\n").trim().to_string()
}

fn body_of(part: &serde_json::Value, want: &str) -> Option<String> {
    let mime = part.get("mimeType").and_then(|m| m.as_str()).unwrap_or("");
    if mime == want {
        if let Some(data) = part.pointer("/body/data").and_then(|d| d.as_str()) {
            return crate::google_auth::b64_decode(data).map(|b| String::from_utf8_lossy(&b).into_owned());
        }
    }
    part.get("parts").and_then(|p| p.as_array())?.iter().find_map(|p| body_of(p, want))
}

/// One message from `users.messages.get?format=full`.
pub fn mail_from_api(v: &serde_json::Value, my_email: &str) -> Option<Mail> {
    let header = |name: &str| -> String {
        v.pointer("/payload/headers")
            .and_then(|h| h.as_array())
            .and_then(|h| h.iter().find(|x| x.get("name").and_then(|n| n.as_str()).is_some_and(|n| n.eq_ignore_ascii_case(name))))
            .and_then(|x| x.get("value").and_then(|s| s.as_str()))
            .unwrap_or("")
            .to_string()
    };
    let labels: Vec<String> = v.get("labelIds").and_then(|l| l.as_array()).map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect()).unwrap_or_default();
    let (from_name, from_email) = split_address(&header("From"));
    let sent_by_me = labels.iter().any(|l| l == "SENT") || (!my_email.is_empty() && from_email.eq_ignore_ascii_case(my_email));
    let payload = v.get("payload")?;
    let text = body_of(payload, "text/plain")
        .filter(|t| !t.trim().is_empty())
        .or_else(|| body_of(payload, "text/html").map(|h| strip_html(&h)))
        .unwrap_or_else(|| v.get("snippet").and_then(|s| s.as_str()).unwrap_or("").to_string());
    let body: String = without_quoted(&text.replace("\r\n", "\n")).chars().take(6_000).collect();
    Some(Mail {
        id: v.get("id")?.as_str()?.to_string(),
        thread_id: v.get("threadId").and_then(|t| t.as_str()).unwrap_or("").to_string(),
        subject: {
            let s = header("Subject");
            if s.trim().is_empty() { "(no subject)".into() } else { s.trim().to_string() }
        },
        from_name,
        from_email,
        to: header("To"),
        ts: v.get("internalDate").and_then(|d| d.as_str()).and_then(|d| d.parse().ok()).unwrap_or_else(crate::jobs::now_ms),
        sent_by_me,
        labels,
        body,
    })
}

/// Promotions, social updates, spam and the bin are not the reader's mail.
pub fn worth_keeping(m: &Mail) -> bool {
    !m.labels.iter().any(|l| matches!(l.as_str(), "SPAM" | "TRASH" | "CATEGORY_PROMOTIONS" | "CATEGORY_SOCIAL" | "CATEGORY_FORUMS"))
        && !m.body.trim().is_empty()
}

fn sync_gmail(app: &AppHandle, storage: &Storage, my_email: &str) -> Result<String, String> {
    let base = "https://gmail.googleapis.com/gmail/v1/users/me";
    // Gmail's current place, read first, so mail that arrives while this
    // sync runs is picked up by the next one.
    let start_history: Option<String> = get(storage, &format!("{base}/profile"))
        .ok()
        .and_then(|p| p.get("historyId").and_then(|h| h.as_str().map(str::to_string).or_else(|| h.as_u64().map(|n| n.to_string()))));
    // New messages since the last sync, by Gmail's own history; the first
    // sync (or one after the history ran out) reads the last 30 days.
    let mut ids: Vec<String> = Vec::new();
    let history = storage.get_string_setting("google_gmail_history_id", "");
    let mut fell_back = history.is_empty();
    if !history.is_empty() {
        let mut page: Option<String> = None;
        for _ in 0..10 {
            let mut url = format!("{base}/history?startHistoryId={}&historyTypes=messageAdded&maxResults=500", enc(&history));
            if let Some(p) = &page {
                url.push_str(&format!("&pageToken={}", enc(p)));
            }
            match get(storage, &url) {
                Ok(v) => {
                    for h in v.get("history").and_then(|h| h.as_array()).into_iter().flatten() {
                        for m in h.get("messagesAdded").and_then(|m| m.as_array()).into_iter().flatten() {
                            if let Some(id) = m.pointer("/message/id").and_then(|i| i.as_str()) {
                                ids.push(id.to_string());
                            }
                        }
                    }
                    page = v.get("nextPageToken").and_then(|p| p.as_str()).map(str::to_string);
                    if page.is_none() {
                        break;
                    }
                }
                Err(e) if e.contains("404") => {
                    fell_back = true;
                    break;
                }
                Err(e) => return Err(e),
            }
        }
    }
    // Nothing new by Gmail's history while the newest mail here is days
    // old (live 2026-10-25: "the latest mail I can see is from 12
    // October" with mail arriving daily): the last three days are read
    // again directly, one list call, in case the place was wrong.
    let stale = !fell_back && ids.is_empty() && storage.newest_gmail_ts().is_some_and(|t| crate::jobs::now_ms() - t > 2 * DAY);
    if stale {
        println!("[google] gmail: nothing new by history but the newest mail here is over two days old; reading the last three days again");
        fell_back = true;
    }
    if fell_back {
        let days = if history.is_empty() { 30 } else { 3 };
        let mut page: Option<String> = None;
        for _ in 0..6 {
            let mut url = format!("{base}/messages?maxResults=100&q={}", enc(&format!("newer_than:{days}d -in:spam -in:trash -category:promotions -category:social")));
            if let Some(p) = &page {
                url.push_str(&format!("&pageToken={}", enc(p)));
            }
            let v = get(storage, &url)?;
            for m in v.get("messages").and_then(|m| m.as_array()).into_iter().flatten() {
                if let Some(id) = m.get("id").and_then(|i| i.as_str()) {
                    ids.push(id.to_string());
                }
            }
            page = v.get("nextPageToken").and_then(|p| p.as_str()).map(str::to_string);
            if page.is_none() {
                break;
            }
        }
    }
    {
        let mut seen = std::collections::HashSet::new();
        ids.retain(|id| seen.insert(id.clone()));
    }
    let mut taken = 0usize;
    let mut skipped = 0usize;
    // Each email is kept the moment it is read, so a sync cut short keeps
    // what it read and the next one carries on from there. Paced to about
    // six a second, well inside Gmail's per-user limit.
    let pending: Vec<&String> = ids.iter().filter(|id| !storage.gmail_seen(id)).collect();
    let total = pending.len();
    let mut cut_short: Option<String> = None;
    for id in pending {
        std::thread::sleep(Duration::from_millis(160));
        match get(storage, &format!("{base}/messages/{}?format=full", enc(id))) {
            Ok(v) => match mail_from_api(&v, my_email) {
                Some(m) if worth_keeping(&m) => {
                    if take_mail(app, storage, &m) {
                        taken += 1;
                    } else {
                        skipped += 1;
                    }
                }
                Some(m) => {
                    storage.mark_gmail_seen(&m.id, &m.thread_id, None, m.ts);
                    skipped += 1;
                }
                None => {}
            },
            Err(e) if e.contains("404") => continue,
            Err(e) => {
                cut_short = Some(e);
                break;
            }
        }
    }
    // Gmail's place is only moved on once every message before it is in.
    if cut_short.is_none() {
        if let Some(h) = start_history {
            storage.set_string_setting("google_gmail_history_id", &h);
        }
    }
    match cut_short {
        None => Ok(format!(
            "{taken} new email(s) taken, {skipped} left out (promotions, social, empty); newest here {}",
            storage.newest_gmail_ts().map(crate::episodes::clock_date).unwrap_or_else(|| "none".into())
        )),
        Some(e) if taken + skipped > 0 => Ok(format!("{taken} email(s) taken so far of {total}; the rest on the next sync ({e})")),
        Some(e) => Err(e),
    }
}

/// One email into memory, through the same pipeline as mail read off the
/// screen: a capture event, then the conversation structuring job with
/// the message already parsed (sender, direction, its real time).
fn take_mail(app: &AppHandle, storage: &Storage, m: &Mail) -> bool {
    // Banking, crypto and secret-key mail is never read, here as anywhere.
    if crate::guard::is_never_read_event(Some(&m.subject), &m.body) {
        storage.mark_gmail_seen(&m.id, &m.thread_id, None, m.ts);
        return false;
    }
    let sender = if m.sent_by_me {
        None
    } else if !m.from_name.is_empty() {
        Some(m.from_name.clone())
    } else {
        storage.gcontact_name_for_email(&m.from_email).or_else(|| Some(m.from_email.clone()))
    };
    let body = crate::scrub::scrub(&m.body);
    let content = format!(
        "URL: https://mail.google.com/mail/u/0/#all/{}\nFrom: {}{}\nTo: {}\nSubject: {}\n\n{}",
        m.thread_id,
        if m.from_name.is_empty() { String::new() } else { format!("{} ", m.from_name) },
        if m.from_email.is_empty() { String::new() } else { format!("<{}>", m.from_email) },
        m.to,
        m.subject,
        body.text
    );
    let content = crate::scrub::scrub(&content);
    let hash = crate::storage::index_hash(&format!("gmail:{}", m.id));
    let event_id = match storage.insert_event(
        "Gmail",
        None,
        Some(&format!("{} - Gmail", m.subject)),
        "google",
        &content.text,
        &hash,
        content.text.chars().count() as i64,
        content.redaction_count as i64,
        crate::retrieval::simhash(&content.text),
        0.5,
    ) {
        crate::storage::EventWrite::Inserted(id) => id,
        crate::storage::EventWrite::Recaptured(id) => id,
    };
    storage.set_event_time(event_id, m.ts);
    storage.mark_gmail_seen(&m.id, &m.thread_id, Some(event_id), m.ts);
    let message = crate::conversations::ParsedMessage {
        sender,
        direction: if m.sent_by_me { "outgoing" } else { "incoming" }.to_string(),
        text: body.text.clone(),
        replying_to_me: false,
        thread: None,
        ts_utc: Some(m.ts),
        reply_to_text: None,
    };
    // Only the last week can open loops. The first sync reads 30 days, and
    // a request from three weeks ago is almost always long since handled:
    // older mail is memory (searchable, for "what did Dana send in
    // September?"), never a fresh "reply to" in Open Loops.
    if crate::jobs::now_ms() - m.ts <= ACTIONABLE_MAIL_MS {
        storage.enqueue_job(
            crate::jobs::KIND_STRUCTURE_EVENT,
            &serde_json::json!({ "event_id": event_id, "messages": [message], "thread_title": m.subject }),
            None,
        );
    } else {
        storage.mark_event_structured(event_id);
    }
    storage.enqueue_job(crate::jobs::KIND_EMBED_EVENT, &serde_json::json!({ "event_id": event_id }), None);
    let _ = app;
    true
}

// ---- drive -----------------------------------------------------------------------------

const DOC_MIMES: &[(&str, &str)] = &[
    ("application/vnd.google-apps.document", "text/plain"),
    ("application/vnd.google-apps.spreadsheet", "text/csv"),
    ("application/vnd.google-apps.presentation", "text/plain"),
];
const DRIVE_TEXT_MAX: usize = 40_000;

fn sync_drive(storage: &Storage) -> Result<String, String> {
    let since = crate::jobs::now_ms() - 180 * DAY;
    let mimes = DOC_MIMES.iter().map(|(m, _)| format!("mimeType='{m}'")).collect::<Vec<_>>().join(" or ");
    let q = format!("trashed=false and ({mimes}) and modifiedTime > '{}'", rfc3339(since));
    let mut page: Option<String> = None;
    let mut read = 0usize;
    let mut seen = 0usize;
    for _ in 0..5 {
        let mut url = format!(
            "https://www.googleapis.com/drive/v3/files?pageSize=100&orderBy=modifiedTime%20desc&q={}&fields={}",
            enc(&q),
            enc("nextPageToken,files(id,name,mimeType,modifiedTime,owners(displayName),webViewLink)")
        );
        if let Some(p) = &page {
            url.push_str(&format!("&pageToken={}", enc(p)));
        }
        let v = get(storage, &url)?;
        for f in v.get("files").and_then(|f| f.as_array()).into_iter().flatten() {
            seen += 1;
            let id = f.get("id").and_then(|x| x.as_str()).unwrap_or("").to_string();
            let mime = f.get("mimeType").and_then(|x| x.as_str()).unwrap_or("").to_string();
            let modified_ms = f
                .get("modifiedTime")
                .and_then(|x| x.as_str())
                .and_then(|t| chrono::DateTime::parse_from_rfc3339(t).ok())
                .map(|t| t.timestamp_millis())
                .unwrap_or(0);
            // Unchanged and already read: skipped. Unchanged but its text
            // never came (an export that failed once, during the 401s of
            // 25 Oct) is asked for again, or "summarise the investor pitch"
            // has nothing to read for good.
            let has_text = || storage.gdrive_file(&id).is_some_and(|f| !f.text.trim().is_empty());
            if id.is_empty() || (storage.gdrive_modified_ms(&id) == Some(modified_ms) && has_text()) {
                continue;
            }
            let Some((_, export)) = DOC_MIMES.iter().find(|(m, _)| *m == mime) else { continue };
            let text = get_raw(storage, &format!("https://www.googleapis.com/drive/v3/files/{}/export?mimeType={}", enc(&id), enc(export)))
                .map(|t| crate::scrub::scrub(&t).text.chars().take(DRIVE_TEXT_MAX).collect::<String>())
                .unwrap_or_else(|e| {
                    crate::db_lock::note_timing(&format!("[google] drive: could not read a file's text ({})", e.chars().take(120).collect::<String>()));
                    String::new()
                });
            let owners = f
                .get("owners")
                .and_then(|o| o.as_array())
                .map(|o| o.iter().filter_map(|x| x.get("displayName")?.as_str().map(str::to_string)).collect::<Vec<_>>().join(", "))
                .unwrap_or_default();
            storage.upsert_gdrive_file(&GdriveFile {
                id,
                name: f.get("name").and_then(|x| x.as_str()).unwrap_or("Untitled").to_string(),
                mime,
                modified_ms,
                owners,
                link: f.get("webViewLink").and_then(|x| x.as_str()).map(str::to_string),
                text,
            });
            read += 1;
        }
        page = v.get("nextPageToken").and_then(|p| p.as_str()).map(str::to_string);
        if page.is_none() {
            break;
        }
    }
    Ok(format!("{seen} documents edited in the last 6 months, {read} read anew"))
}

/// The Drive files a question could mean, gathered by the words of the
/// plan's query in their names, best match first and then newest, each
/// with what it says and its link. The model decides which one the user
/// means. No match: the recent list, and no files (memory is then read).
pub fn drive_read_for(storage: &Storage, query: Option<&str>) -> (String, Vec<GdriveFile>) {
    let (_, all) = storage.gdrive_list(None, None, 300);
    let words: Vec<String> = query
        .unwrap_or("")
        .to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| w.len() > 2)
        .map(str::to_string)
        .collect();
    let mut scored: Vec<(usize, &GdriveFile)> = all
        .iter()
        .map(|f| {
            let name = f.name.to_lowercase();
            (words.iter().filter(|w| name.contains(w.as_str())).count(), f)
        })
        .filter(|(n, _)| *n > 0)
        .collect();
    scored.sort_by(|a, b| b.0.cmp(&a.0).then(b.1.modified_ms.cmp(&a.1.modified_ms)));
    let picked: Vec<GdriveFile> = scored.into_iter().take(3).filter_map(|(_, f)| storage.gdrive_file(&f.id)).collect();
    if picked.is_empty() {
        if all.is_empty() {
            return ("No Google Docs, Sheets or Slides edited in the last six months.".to_string(), Vec::new());
        }
        let names: Vec<String> = all
            .iter()
            .take(20)
            .map(|f| format!("- {} ({}, last edited {})", f.name, f.kind_label(), crate::episodes::clock_date(f.modified_ms)))
            .collect();
        return (format!("No file's name matches; the most recently edited:\n{}", names.join("\n")), Vec::new());
    }
    let parts: Vec<String> = picked
        .iter()
        .map(|f| {
            let text: String = f.text.chars().take(6_000).collect();
            format!(
                "{}: \"{}\" (last edited {}{}){}\n{}",
                f.kind_label(),
                f.name,
                crate::episodes::clock_date(f.modified_ms),
                if f.owners.is_empty() { String::new() } else { format!(", owned by {}", f.owners) },
                f.link.as_deref().map(|l| format!("\nLink: {l}")).unwrap_or_default(),
                if text.trim().is_empty() { "(Its text could not be read from Google.)".to_string() } else { text }
            )
        })
        .collect();
    (
        format!(
            "The files in the user's Google Drive whose names fit the question, with what each says. Decide which one is meant (versions of one file: the most recently edited, unless the user says otherwise), answer from it, and name it.\n\n{}",
            parts.join("\n\n")
        ),
        picked,
    )
}

/// Gmail sources open their thread in the account they came from, so an
/// answer from Google apps can be checked at its source.
pub fn link_gmail_sources(storage: &Storage, sources: &mut [crate::storage::AnswerSource]) {
    if !sources.iter().any(|s| s.app == "Gmail" && s.url.is_none() && s.event_id > 0) {
        return;
    }
    let account = crate::google_auth::load().map(|t| t.email).unwrap_or_default();
    for s in sources.iter_mut().filter(|s| s.app == "Gmail" && s.url.is_none() && s.event_id > 0) {
        if let Some(thread) = storage.gmail_thread_for_event(s.event_id) {
            s.url = Some(gmail_thread_url(&account, &thread));
        }
    }
}

pub fn gmail_thread_url(account: &str, thread_id: &str) -> String {
    if account.is_empty() {
        format!("https://mail.google.com/mail/u/0/#all/{thread_id}")
    } else {
        format!("https://mail.google.com/mail/u/?authuser={}#all/{thread_id}", enc(account))
    }
}

/// A Drive file as an answer's source: "Based on Google Drive · <name>".
pub fn drive_source(f: &GdriveFile) -> crate::storage::Event {
    let hash = f.id.bytes().fold(1_469_598_103_934_665_603u64, |h, b| (h ^ b as u64).wrapping_mul(1_099_511_628_211));
    crate::storage::Event {
        // Below zero: never a real capture's id, never 0 (an attachment).
        id: -((hash >> 2) as i64) - 1,
        ts_utc: f.modified_ms,
        app_name: "Google Drive".to_string(),
        bundle_id: None,
        window_title: Some(f.name.clone()),
        source_type: "google".to_string(),
        // Its link, for the "Based on" chip to open (`AnswerSource::url`).
        content: f.link.clone().unwrap_or_default(),
        char_count: 0,
        redaction_count: 0,
        salience_score: None,
        recapture_count: 0,
        site: None,
    }
}

// ---- commands ------------------------------------------------------------------------

/// What the Settings card shows.
#[derive(serde::Serialize)]
pub struct GoogleStatus {
    /// This build has a Google client to connect with.
    pub available: bool,
    pub connected: bool,
    pub email: String,
    /// Per app: granted, what the last sync did, or why it failed.
    pub apps: serde_json::Value,
    pub counts: serde_json::Value,
    pub last_sync: Option<i64>,
    pub syncing: bool,
    /// Access removed or expired on Google's side.
    pub trouble: Option<String>,
    /// No client is built in and Google apps are on: the person adds their
    /// own Google desktop client in Settings (the open build may ship
    /// without one).
    pub own_client: bool,
    /// The client ID they added (not secret); empty when none.
    pub own_client_id: String,
}

/// Off the main thread: it reads the Keychain.
#[tauri::command]
pub async fn google_status(app: AppHandle) -> GoogleStatus {
    tauri::async_runtime::spawn_blocking(move || status_of(&app.state::<Storage>())).await.unwrap_or_else(|_| GoogleStatus {
        available: false,
        connected: false,
        email: String::new(),
        apps: serde_json::json!({}),
        counts: serde_json::json!({}),
        last_sync: None,
        syncing: false,
        trouble: None,
        own_client: false,
        own_client_id: String::new(),
    })
}

fn status_of(storage: &Storage) -> GoogleStatus {
    let tokens = crate::google_auth::load();
    let status: serde_json::Value = serde_json::from_str(&storage.get_string_setting("google_status", "{}")).unwrap_or_default();
    let mut apps = serde_json::json!({});
    for app in ["gmail", "calendar", "contacts", "drive"] {
        apps[app] = serde_json::json!({
            "granted": tokens.as_ref().is_some_and(|t| t.has(app)),
            "ok": status.pointer(&format!("/{app}/ok")).cloned().unwrap_or_default(),
            "error": status.pointer(&format!("/{app}/error")).cloned().unwrap_or_default(),
            "at": status.pointer(&format!("/{app}/at")).cloned().unwrap_or_default(),
        });
    }
    GoogleStatus {
        // This build has a client, and the admin's switch is on for them.
        available: crate::google_auth::client(storage).is_some() && crate::features::enabled(storage, "google_apps"),
        connected: tokens.as_ref().is_some_and(|t| !t.refresh_token.is_empty()),
        email: tokens.map(|t| t.email).unwrap_or_default(),
        apps,
        counts: storage.google_counts(),
        last_sync: storage.get_string_setting("google_last_sync", "").parse().ok(),
        syncing: SYNCING.load(std::sync::atomic::Ordering::SeqCst),
        trouble: Some(storage.get_string_setting("google_trouble", "")).filter(|t| !t.is_empty()),
        own_client: !crate::google_auth::built_in() && crate::features::enabled(storage, "google_apps"),
        own_client_id: if crate::google_auth::built_in() { String::new() } else { storage.get_string_setting(crate::google_auth::OWN_CLIENT_ID, "") },
    }
}

/// Keeps the person's own Google desktop client, for a build with none
/// built in. Off the main thread: it writes the Keychain.
#[tauri::command]
pub async fn set_google_client(app: AppHandle, id: String, secret: String) -> Result<GoogleStatus, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let storage = app.state::<Storage>();
        if crate::google_auth::built_in() {
            return Err("This version of Smart Jelly already has a Google client.".to_string());
        }
        crate::google_auth::set_own_client(&storage, &id, &secret)?;
        Ok(status_of(&storage))
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Opens Google's consent screen for every app, waits, then syncs.
#[tauri::command]
pub async fn connect_google(app: AppHandle) -> Result<String, String> {
    if !crate::features::enabled(&app.state::<Storage>(), "google_apps") {
        return Err("Google apps aren't available yet.".into());
    }
    let a = app.clone();
    let tokens = tauri::async_runtime::spawn_blocking(move || {
        use tauri_plugin_opener::OpenerExt;
        let storage = a.state::<Storage>();
        crate::google_auth::connect_blocking(&storage, |url| a.opener().open_url(url, None::<&str>).map_err(|e| format!("could not open your browser: {e}")))
    })
    .await
    .map_err(|e| e.to_string())??;
    app.state::<Storage>().set_string_setting("google_trouble", "");
    let a = app.clone();
    std::thread::spawn(move || {
        sync_all(&a);
    });
    Ok(tokens.email)
}

#[tauri::command]
pub async fn sync_google_now(app: AppHandle) -> Result<Vec<String>, String> {
    tauri::async_runtime::spawn_blocking(move || sync_all(&app)).await.map_err(|e| e.to_string())
}

/// Disconnects: Google is told to revoke access. `forget`: also removes
/// everything the Google apps put in memory, on this Mac.
#[tauri::command]
pub async fn disconnect_google(app: AppHandle, forget: bool) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        crate::google_auth::disconnect();
        GMAIL_IS_SOURCE.store(false, std::sync::atomic::Ordering::Relaxed);
        let storage = app.state::<Storage>();
        for key in ["google_status", "google_last_sync", "google_gmail_history_id", "google_calendar_backfilled", "google_trouble"] {
            storage.set_string_setting(key, "");
        }
        if forget {
            let ids = storage.forget_google_data();
            let vectors = app.state::<crate::vector_store::VectorStore>();
            crate::rt::block_on(async {
                vectors.delete_ids(&ids).await;
                vectors.delete_questions_of_kind("gcal").await;
                vectors.delete_questions_of_kind("gdoc").await;
            });
            println!("[google] forgot {} email(s) and every calendar event, document and contact", ids.len());
        }
        let _ = app.emit("google-synced", ());
        let _ = app.emit("tasks-changed", ());
    })
    .await
    .map_err(|e| e.to_string())
}

/// Every named prompt in this file, for the registry test.
#[cfg(test)]
pub(crate) fn named_prompts() -> Vec<String> {
    vec![SAME_MEETING_SYSTEM.to_string(), PICK_SYSTEM.to_string()]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_pick_prompt_lists_everyone_and_the_profile() {
        let people = vec![
            crate::storage::NamedPerson { shown: "Pranav Brother".into(), email: None, seen: "a contact".into() },
            crate::storage::NamedPerson { shown: "Pranav Chinchole".into(), email: Some("pc@example.com".into()), seen: "in Gmail (From of \"Launch Plan Update\")".into() },
        ];
        let p = pick_prompt("Pranav", &people, "WHO: His brothers are Pranav and Rowan.");
        assert!(p.contains("His brothers are Pranav"), "{p}");
        assert!(p.contains("1. \"Pranav Brother\": a contact; no email address"), "{p}");
        assert!(p.contains("2. \"Pranav Chinchole\""), "{p}");
        assert!(!p.contains("pc@example.com"), "addresses stay out of the prompt: {p}");
    }

    #[test]
    fn a_pick_is_read_and_a_null_is_no_pick() {
        assert_eq!(parse_pick("{\"pick\": 2, \"why\": \"brother, same surname\"}"), Some((2, "brother, same surname".to_string())));
        assert_eq!(parse_pick("{\"pick\": null, \"why\": \"two fit\"}"), None);
    }

    #[test]
    fn a_drive_question_reads_the_files_it_could_mean_with_their_text() {
        let storage = Storage::in_memory_for_tests();
        let file = |id: &str, name: &str, mime: &str, modified_ms: i64, text: &str| GdriveFile {
            id: id.into(),
            name: name.into(),
            mime: mime.into(),
            modified_ms,
            owners: String::new(),
            link: Some(format!("https://docs.google.com/presentation/d/{id}/edit")),
            text: text.into(),
        };
        storage.upsert_gdrive_file(&file("old", "Smart Jelly, Investor Pitch", "application/vnd.google-apps.presentation", 1_000, "First version of the pitch"));
        storage.upsert_gdrive_file(&file("new", "Smart Jelly, Investor Pitch, October 2026", "application/vnd.google-apps.presentation", 2_000, "Second version of the pitch"));
        storage.upsert_gdrive_file(&file("x", "Grocery list", "application/vnd.google-apps.document", 3_000, "milk"));
        let (text, files) = drive_read_for(&storage, Some("investor pitch deck"));
        assert_eq!(files.iter().map(|f| f.id.as_str()).collect::<Vec<_>>(), ["new", "old"], "both versions, newest first, nothing else");
        assert!(text.contains("Second version of the pitch") && text.contains("/presentation/d/new/edit"), "{text}");
        let source = drive_source(&files[0]);
        assert!(source.id < 0 && source.app_name == "Google Drive");
        let chip = crate::storage::AnswerSource::from_events(&[source], 4);
        assert_eq!(chip[0].url.as_deref(), Some("https://docs.google.com/presentation/d/new/edit"), "the chip opens the file");
        assert!(gmail_thread_url("a@b.com", "18f2").ends_with("authuser=a%40b.com#all/18f2"), "{}", gmail_thread_url("a@b.com", "18f2"));
        let (_, none) = drive_read_for(&storage, Some("tax return"));
        assert!(none.is_empty(), "no name fits: no files, so memory is read");
    }

    #[test]
    fn a_sign_in_mail_gives_its_code() {
        assert_eq!(code_in("Your Luma sign-in code\n\nEnter 482913 to sign in. Expires in 10 minutes."), Some("482913".into()));
        assert_eq!(code_in("Order #2026 shipped on 28 Oct"), None, "a number with no code nearby is not a code");
        assert_eq!(code_in("Verification code: 7731 · Ref 20261028 · ID 448812"), Some("448812".into()), "six digits win near the word code");
        assert_eq!(code_in("Ihr Code für die Anmeldung: 905512 — gültig für 10 Minuten"), Some("905512".into()));
    }

    #[test]
    fn a_hidden_address_still_says_it_carries_the_family_name() {
        let family = family_names_of("Nishant Chinchole");
        assert_eq!(family, vec!["Chinchole".to_string()]);
        let note = address_note_with("pranavchinchole123@example.com", &family).expect("surname in the address");
        assert!(note.contains("Chinchole"), "{note}");
        assert!(address_note_with("pranav.kota@example.com", &family).is_none());
        assert!(address_note_with("Pranav.CHINCHOLE@example.com", &family).is_some(), "case and dots do not hide it");
        assert!(family_names_of("Nishant").is_empty(), "a first name alone has no family name");
    }

    #[test]
    fn a_calendar_event_keeps_who_when_and_the_call_link() {
        let v = serde_json::json!({
            "id": "abc", "status": "confirmed", "summary": "Jay <> Nishant",
            "start": {"dateTime": "2026-10-08T22:30:00+05:30"}, "end": {"dateTime": "2026-10-08T23:00:00+05:30"},
            "attendees": [
                {"email": "jay@x.com", "displayName": "Jay Gardner", "responseStatus": "accepted"},
                {"email": "nishant@smartjelly.ai", "self": true, "responseStatus": "accepted"}
            ],
            "organizer": {"email": "nishant@smartjelly.ai"},
            "description": "Event Name: 30 Minute Meeting<br>Booked via Calendly",
            "hangoutLink": "https://meet.google.com/abc-defg-hij"
        });
        let e = gcal_from_api("primary", &v).unwrap();
        assert_eq!(e.id, "primary|abc");
        assert_eq!(e.attendee_names(), vec!["Jay Gardner"]);
        assert_eq!(e.my_response.as_deref(), Some("accepted"));
        assert_eq!(e.meet_link.as_deref(), Some("https://meet.google.com/abc-defg-hij"));
        assert!(e.description.contains("Booked via Calendly") && !e.description.contains("<br>"));
        assert!(e.text().contains("With Jay Gardner"));
        assert!(gcal_from_api("primary", &serde_json::json!({"status": "cancelled", "start": {"date": "2026-10-08"}, "end": {"date": "2026-10-09"}})).is_none());
        let all_day = gcal_from_api("primary", &serde_json::json!({"id": "d", "summary": "Offsite", "start": {"date": "2026-10-08"}, "end": {"date": "2026-10-09"}})).unwrap();
        assert!(all_day.all_day);
    }

    #[test]
    fn an_email_is_read_as_its_own_new_words() {
        let body = "Sounds good, see you at 10:30.\n\nOn Tue, 7 Oct 2026, Nishant <n@x.com> wrote:\n> Can we meet tomorrow?";
        let v = serde_json::json!({
            "id": "m1", "threadId": "t1", "internalDate": "1791479381000", "labelIds": ["INBOX", "CATEGORY_PERSONAL"],
            "payload": {
                "headers": [{"name": "From", "value": "\"Jay Gardner\" <Jay@X.com>"}, {"name": "Subject", "value": "Re: Meeting"}, {"name": "To", "value": "n@x.com"}],
                "mimeType": "multipart/alternative",
                "parts": [{"mimeType": "text/plain", "body": {"data": crate::google_auth::b64url_encode(body.as_bytes())}}]
            }
        });
        let m = mail_from_api(&v, "n@x.com").unwrap();
        assert_eq!((m.from_name.as_str(), m.from_email.as_str()), ("Jay Gardner", "jay@x.com"));
        assert_eq!(m.body, "Sounds good, see you at 10:30.");
        assert_eq!(m.ts, 1791479381000);
        assert!(!m.sent_by_me);
        assert!(worth_keeping(&m));
        let promo = Mail { labels: vec!["CATEGORY_PROMOTIONS".into()], body: "50% off".into(), ..Default::default() };
        assert!(!worth_keeping(&promo));
    }

    #[test]
    fn html_only_mail_reads_as_text() {
        let t = strip_html("<html><head><style>p{}</style></head><body><p>Hi&nbsp;Jay,</p><div>Booked for <b>10:30</b> &amp; confirmed.</div></body></html>");
        assert_eq!(t, "Hi Jay,\n\nBooked for 10:30 & confirmed.");
        assert_eq!(split_address("jay@x.com"), (String::new(), "jay@x.com".into()));
    }
}
