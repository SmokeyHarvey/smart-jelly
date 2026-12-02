//! What the home screen offers: questions
//! worth asking right now, drawn from the whole memory -- the next meeting
//! on the calendar, a reply owed, a document just edited, a promise made --
//! each saying where it came from, and today's calendar for the Today list.
//!
//! Built here rather than in the page so one place decides what is worth
//! a suggestion, with the data the page never loads (calendar, Drive).

use chrono::{Local, TimeZone};

use crate::storage::{GcalEvent, Storage, Task};

/// One suggestion: what to ask, why it is offered, and which app it came
/// from ("calendar", "gmail", "drive", "github", "slack", "whatsapp",
/// "linkedin", "meet", "memory").
#[derive(serde::Serialize, Clone, Debug, PartialEq)]
pub struct Suggestion {
    pub ask: String,
    pub why: String,
    pub source: String,
}

#[derive(serde::Serialize)]
pub struct CalendarItem {
    pub id: String,
    pub title: String,
    pub start_ms: i64,
    pub end_ms: i64,
    pub all_day: bool,
    pub with: Vec<String>,
    pub link: Option<String>,
}

#[derive(serde::Serialize)]
pub struct HomeFeed {
    pub suggestions: Vec<Suggestion>,
    pub calendar_today: Vec<CalendarItem>,
}

/// An app's name, or a site's, as one of the marks the page draws.
pub fn source_key(name: &str) -> &'static str {
    let n = name.to_lowercase();
    match () {
        _ if n.contains("calendar") || n.contains("calendly") => "calendar",
        _ if n.contains("gmail") || n == "mail" || n.contains("outlook") => "gmail",
        _ if n.contains("drive") || n.contains("docs") || n.contains("sheets") || n.contains("slides") => "drive",
        _ if n.contains("github") => "github",
        _ if n.contains("slack") => "slack",
        _ if n.contains("whatsapp") => "whatsapp",
        _ if n.contains("linkedin") => "linkedin",
        _ if n.contains("meet") || n.contains("zoom") || n.contains("teams") => "meet",
        _ => "memory",
    }
}

fn first_name(full: &str) -> String {
    full.split_whitespace().next().unwrap_or(full).to_string()
}

/// "2 hours ago", "yesterday", "3 days ago".
pub fn ago(ms: i64, now: i64) -> String {
    let m = ((now - ms).max(0)) / 60_000;
    match m {
        0..=1 => "just now".into(),
        2..=59 => format!("{m} minutes ago"),
        60..=119 => "an hour ago".into(),
        120..=1439 => format!("{} hours ago", m / 60),
        1440..=2879 => "yesterday".into(),
        _ => format!("{} days ago", m / 1440),
    }
}

fn clock(ms: i64) -> String {
    crate::episodes::clock_time(ms)
}

/// The suggestions, best first, at most four, one per kind of thing.
/// `google`: which Google apps are connected ("calendar", "gmail"), for
/// the general questions about them when nothing more specific is due.
pub fn suggestions(next_meeting: Option<&GcalEvent>, tasks: &[Task], recent_doc: Option<(&str, i64)>, google: &[&str], now: i64) -> Vec<Suggestion> {
    let mut out: Vec<Suggestion> = Vec::new();
    // The next meeting with someone, today or tomorrow.
    if let Some(e) = next_meeting {
        let who = e.attendee_names().first().map(|n| first_name(n));
        let day = |ms: i64| Local.timestamp_millis_opt(ms).single().map(|t| t.date_naive());
        let days_away = match (day(e.start_ms), day(now)) {
            (Some(a), Some(b)) => (a - b).num_days(),
            _ => 0,
        };
        let when = match days_away {
            0 => clock(e.start_ms),
            1 => format!("tomorrow {}", clock(e.start_ms)),
            _ => format!(
                "{} {}",
                Local.timestamp_millis_opt(e.start_ms).single().map(|t| t.format("%A").to_string()).unwrap_or_default(),
                clock(e.start_ms)
            ),
        };
        let booked = if format!("{} {}", e.description, e.organizer).to_lowercase().contains("calendly") { " · booked through Calendly" } else { "" };
        out.push(Suggestion {
            ask: match who {
                Some(w) => format!("Prep me for {when} with {w}"),
                None => format!("Prep me for {}", e.title),
            },
            why: format!("Google Calendar{booked}"),
            source: "calendar".into(),
        });
    }
    let open: Vec<&Task> = tasks.iter().filter(|t| t.status == "open").collect();
    // A reply owed, the most recent first.
    if let Some(t) = open.iter().filter(|t| t.kind == "reply" || t.also_needs_reply).max_by_key(|t| t.created_at) {
        let app = t.source_site.clone().unwrap_or_else(|| t.source_app_name.clone());
        let ask = match t.contact.as_deref() {
            Some(c) => format!("Help me reply to {}", first_name(c)),
            None => "Who is waiting on my reply?".to_string(),
        };
        out.push(Suggestion { ask, why: format!("{app} · {}", ago(t.created_at, now)), source: source_key(&app).into() });
    }
    // A document edited in the last two days.
    if let Some((name, at)) = recent_doc {
        out.push(Suggestion { ask: format!("Summarise “{name}”"), why: format!("Google Drive · edited {}", ago(at, now)), source: "drive".into() });
    }
    // A promise to someone, overdue first.
    let promise = open
        .iter()
        .filter(|t| t.kind != "reply" && t.contact.is_some() && !t.id.starts_with("gcal:"))
        .min_by_key(|t| (t.deadline_ts.map(|d| d > now).unwrap_or(true), t.deadline_ts.unwrap_or(i64::MAX)));
    if let Some(t) = promise {
        let c = first_name(t.contact.as_deref().unwrap_or(""));
        let app = t.source_site.clone().unwrap_or_else(|| t.source_app_name.clone());
        let late = t.deadline_ts.is_some_and(|d| d <= now);
        out.push(Suggestion {
            ask: format!("What did I promise {c}?"),
            why: format!("{app} · {}", if late { "overdue".to_string() } else { ago(t.created_at, now) }),
            source: source_key(&app).into(),
        });
    }
    // The connected Google apps, asked about in general when nothing more
    // specific came from them.
    if google.contains(&"gmail") && !out.iter().any(|x| x.source == "gmail") {
        out.push(Suggestion { ask: "What needs my attention in my mail?".into(), why: "Gmail".into(), source: "gmail".into() });
    }
    if google.contains(&"calendar") && !out.iter().any(|x| x.source == "calendar") {
        out.push(Suggestion { ask: "What's on my calendar this week?".into(), why: "Google Calendar".into(), source: "calendar".into() });
    }
    if out.len() < 4 {
        out.push(Suggestion { ask: "What should I focus on today?".into(), why: "Everything Smart Jelly knows about your day".into(), source: "memory".into() });
    }
    if out.len() < 4 {
        out.push(Suggestion { ask: "What did I work on yesterday?".into(), why: "Episodic Memory".into(), source: "memory".into() });
    }
    out.dedup_by(|a, b| a.ask == b.ask);
    out.truncate(4);
    out
}

fn day_bounds(now: i64) -> (i64, i64) {
    let d = Local.timestamp_millis_opt(now).single().map(|t| t.date_naive()).unwrap_or_default();
    let start = crate::tasks::at_time_ms(d, 0, 0).unwrap_or(now);
    let end = crate::tasks::at_time_ms(d + chrono::Duration::days(1), 0, 0).unwrap_or(now + 86_400_000);
    (start, end)
}

/// Off the main thread: it reads the Keychain (which Google apps are
/// connected) and several tables, and a command on the main thread that
/// waits freezes the whole window.
#[tauri::command]
pub async fn home_feed(app: tauri::AppHandle) -> HomeFeed {
    tauri::async_runtime::spawn_blocking(move || {
        use tauri::Manager;
        build_feed(&app.state::<Storage>())
    })
    .await
    .unwrap_or(HomeFeed { suggestions: Vec::new(), calendar_today: Vec::new() })
}

/// The diary for the next two days, for the menu bar inbox's Meetings
/// (it once listed only loops about a call and never the calendar, so it
/// stayed blank). Timed events not declined, soonest first.
#[tauri::command]
pub async fn diary_ahead(app: tauri::AppHandle) -> Vec<CalendarItem> {
    tauri::async_runtime::spawn_blocking(move || {
        use tauri::Manager;
        diary(&app.state::<Storage>(), crate::jobs::now_ms())
    })
    .await
    .unwrap_or_default()
}

fn diary(storage: &Storage, now: i64) -> Vec<CalendarItem> {
    let mut out: Vec<CalendarItem> = storage
        .gcal_events_between(now - 10 * 60_000, now + 48 * 3_600_000)
        .into_iter()
        // Still to come, or running now.
        .filter(|e| !e.all_day && e.end_ms > now && e.my_response.as_deref() != Some("declined"))
        .map(|e| CalendarItem { with: e.attendee_names(), id: e.id.clone(), title: e.title.clone(), start_ms: e.start_ms, end_ms: e.end_ms, all_day: e.all_day, link: e.meet_link.clone() })
        .collect();
    out.sort_by_key(|e| e.start_ms);
    out
}

fn build_feed(storage: &Storage) -> HomeFeed {
    let now = crate::jobs::now_ms();
    let (start, end) = day_bounds(now);
    let next = storage
        .gcal_events_between(now - 10 * 60_000, now + 7 * 86_400_000)
        .into_iter()
        .filter(|e| !e.all_day && e.start_ms >= now - 10 * 60_000 && e.my_response.as_deref() != Some("declined") && !e.attendee_names().is_empty())
        .min_by_key(|e| e.start_ms);
    let doc = storage.gdrive_recent(now - 14 * 86_400_000, 1).into_iter().next();
    let google: Vec<&str> = crate::google_auth::load()
        .filter(|t| !t.refresh_token.is_empty())
        .map(|t| ["calendar", "gmail"].into_iter().filter(|a| t.has(a)).collect())
        .unwrap_or_default();
    let tasks = storage.list_tasks();
    let calendar_today = storage
        .gcal_events_between(start, end)
        .into_iter()
        .filter(|e| e.my_response.as_deref() != Some("declined"))
        .map(|e| CalendarItem { with: e.attendee_names(), id: e.id.clone(), title: e.title.clone(), start_ms: e.start_ms, end_ms: e.end_ms, all_day: e.all_day, link: e.meet_link.clone() })
        .collect();
    HomeFeed {
        suggestions: suggestions(next.as_ref(), &tasks, doc.as_ref().map(|d| (d.name.as_str(), d.modified_ms)), &google, now),
        calendar_today,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn suggestions_come_from_every_kind_of_memory_and_say_where() {
        let now = 1_791_500_000_000;
        let meeting = GcalEvent {
            title: "Jay <> Sam".into(),
            start_ms: now + 2 * 3_600_000,
            attendees: "Jay Rao <jay@example.com> (accepted)".into(),
            description: "Booked via Calendly".into(),
            ..Default::default()
        };
        let s = suggestions(Some(&meeting), &[], Some(("Q4 plan", now - 3_600_000)), &[], now);
        assert!(s[0].ask.starts_with("Prep me for ") && s[0].ask.ends_with("with Jay"), "{:?}", s[0]);
        assert_eq!(s[0].why, "Google Calendar · booked through Calendly");
        assert_eq!(s[0].source, "calendar");
        assert_eq!(s[1].ask, "Summarise “Q4 plan”");
        assert_eq!(s[1].source, "drive");
        assert_eq!(s.len(), 4, "filled to four");
        assert_eq!(source_key("Gmail"), "gmail");
        assert_eq!(source_key("Google Chrome"), "memory");
        assert_eq!(ago(now - 2 * 3_600_000, now), "2 hours ago");
        // Connected apps fill in when nothing specific came from them.
        let g = suggestions(None, &[], None, &["gmail", "calendar"], now);
        assert_eq!(g[0].ask, "What needs my attention in my mail?");
        assert_eq!(g[1].ask, "What's on my calendar this week?");
    }
}
