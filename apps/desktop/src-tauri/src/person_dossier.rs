//! Who someone is, from everything memory holds, before a meeting with
//! them. A call can be arranged in one app and booked in another, so
//! matching a name separately in each place never joins a person's
//! booking email, their accounts and their chats into one person.
//!
//! One pass, generic for anyone: the ways to recognise them (the booking's
//! email, an X handle, a LinkedIn profile, kept in `person_identities` so
//! the next meeting starts from them), every one-to-one chat with them in
//! any app, the screens that mention them, past meetings with them, and
//! WHERE THE MEETING WAS ARRANGED: the chat the call link was shared in,
//! the chat the reader sent a booking link in, or the last chat with them.
//! Never a mailbox list or a web page.

use crate::meeting_brief::Attendee;
use crate::storage::{ConversationRef, LineRef, Storage, Task};
use chrono::{Local, TimeZone};

/// Booking pages a reader sends so someone can pick a time.
const BOOKING_HOSTS: &[&str] = &[
    "calendly.com/", "cal.com/", "savvycal.com/", "zcal.co/", "tidycal.com/", "meetings.hubspot.com/", "calendar.app.google/", "koalendar.com/",
];

pub struct Dossier {
    pub name: String,
    pub key: String,
    pub email_domain: Option<String>,
    pub x_handle: Option<String>,
    pub linkedin: Option<String>,
    pub on_x: bool,
    pub chats: Vec<(ConversationRef, Vec<LineRef>)>,
    pub screens: Vec<String>,
    pub past_meetings: Vec<String>,
    /// What they wrote when booking on Calendly (calendly.rs), newest first.
    pub booked: Vec<crate::storage::CalendlyBooking>,
    pub origin: Option<Origin>,
}

/// Where the meeting was arranged, with the lines around it.
pub struct Origin {
    pub how: &'static str,
    pub app: String,
    pub title: String,
    pub lines: Vec<LineRef>,
}

fn day(ms: i64) -> String {
    Local.timestamp_millis_opt(ms).single().map(|t| t.format("%-d %b %-I:%M %p").to_string()).unwrap_or_default()
}

fn clip(t: &str, n: usize) -> String {
    t.chars().take(n).collect()
}

fn is_chat(c: &ConversationRef) -> bool {
    !c.is_group && !crate::storage::is_mail_or_page_conversation(&c.app_name, &c.title)
}

pub fn build(storage: &Storage, task: &Task, who: &Attendee, now: i64) -> Dossier {
    let name = who.name.trim().to_string();
    let key = storage.find_person_by_name(&name).unwrap_or_else(|| format!("name:{}", name.to_lowercase()));
    if let Some(e) = who.email.as_deref() {
        storage.add_person_identity(&key, "email", e, "booking", now);
    }
    let known = storage.person_identities(&key);
    let booked: Vec<crate::storage::CalendlyBooking> = storage.calendly_bookings_for(&name).into_iter().take(2).collect();
    let email = who
        .email
        .clone()
        .or_else(|| known.iter().find(|(k, _, _)| k == "email").map(|(_, v, _)| v.clone()))
        .or_else(|| booked.iter().find_map(|b| b.email.clone()));

    // What the screens say about them: the words around the name, and an
    // X handle or LinkedIn profile written next to it.
    let lower = name.to_lowercase();
    let events = storage.search_events(&name, 24);
    let mut x_handle = known.iter().find(|(k, _, _)| k == "x").map(|(_, v, _)| v.clone());
    let mut linkedin = known.iter().find(|(k, _, _)| k == "linkedin").map(|(_, v, _)| v.clone());
    let mut on_x = x_handle.is_some();
    for e in &events {
        let text = &e.content;
        let is_x = text
            .lines()
            .next()
            .and_then(|l| l.strip_prefix("URL: "))
            .map(|u| {
                let page = u.split_once("://").map_or(u, |(_, rest)| rest).trim_start_matches("www.");
                page.starts_with("x.com/") || page.starts_with("twitter.com/")
            })
            .unwrap_or(false);
        let Some(at) = text.to_lowercase().find(&lower) else { continue };
        on_x |= is_x;
        if x_handle.is_none() && is_x {
            x_handle = handle_after(&text[at..], name.len());
        }
        if linkedin.is_none() {
            linkedin = linkedin_near(text, at);
        }
    }
    if let Some(h) = &x_handle {
        storage.add_person_identity(&key, "x", h, "screen", now);
    }
    if let Some(l) = &linkedin {
        storage.add_person_identity(&key, "linkedin", l, "screen", now);
    }
    let screens = crate::meeting_brief::appearances(storage, &name, 6);

    // Every one-to-one chat with them, in any app.
    let chats: Vec<(ConversationRef, Vec<LineRef>)> = storage
        .conversations_titled(&name)
        .into_iter()
        .filter(is_chat)
        .take(3)
        .map(|c| {
            let lines = storage.conversation_lines(&c.id, 14);
            (c, lines)
        })
        .collect();

    let past_meetings: Vec<String> = storage
        .list_meeting_notes(60)
        .into_iter()
        .filter(|n| n.participants.iter().any(|p| crate::resolution::same_person(p, &name)))
        .filter_map(|n| n.summary.clone().filter(|s| !s.trim().is_empty()).map(|s| format!("- {}: {}", day(n.started_at), clip(&s, 300))))
        .take(2)
        .collect();

    let origin = find_origin(storage, task, &name, &chats);
    Dossier {
        name,
        key,
        email_domain: crate::meeting_brief::company_domain(email.as_deref()),
        x_handle,
        linkedin,
        on_x,
        chats,
        screens,
        past_meetings,
        booked,
        origin,
    }
}

/// Where the meeting was arranged: the chat the call link was shared in,
/// the chat the reader sent a booking link in (before the booking came),
/// or the last chat with them before it.
fn find_origin(storage: &Storage, task: &Task, name: &str, chats: &[(ConversationRef, Vec<LineRef>)]) -> Option<Origin> {
    let text = format!("{} {}", task.description, task.source_snippet);
    if let Some(code) = crate::storage::meeting_code_in_task(&text) {
        if let Some(t) = storage.meeting_thread_for_code(&code).filter(|t| !t.is_group) {
            return Some(Origin {
                how: "where the call link was shared",
                app: t.app_name.clone(),
                title: t.contact.clone(),
                lines: storage.conversation_lines(&t.conversation_id, 16),
            });
        }
    }
    let booked_at = task.created_at;
    for host in BOOKING_HOSTS {
        let sent = storage.messages_containing(host, booked_at - 14 * 86_400_000, booked_at + 3_600_000, 20);
        if let Some(l) = sent.into_iter().find(|l| {
            l.direction == "outgoing" && crate::resolution::same_person(&l.title, name) && !crate::storage::is_mail_or_page_conversation(&l.app_name, &l.title)
        }) {
            return Some(Origin { how: "where you sent your booking link", app: l.app_name.clone(), title: l.title.clone(), lines: storage.conversation_lines(&l.conversation_id, 16) });
        }
    }
    chats
        .iter()
        .find(|(c, _)| c.last_message_at <= booked_at + 3_600_000)
        .or_else(|| chats.first())
        .map(|(c, lines)| Origin { how: "your last chat with them", app: c.app_name.clone(), title: c.title.clone(), lines: lines.clone() })
}

/// "@handle" written just after a name on an X page ("Name @handle").
pub fn handle_after(text: &str, name_len: usize) -> Option<String> {
    let rest: String = text.chars().skip(name_len.min(text.len())).take(60).collect();
    let i = rest.find('@')?;
    let h: String = rest[i + 1..].chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '_').collect();
    // Only the name's own handle: nothing but space or X's "Verified
    // account" between them, so the next post's author is never taken.
    let between = rest[..i].replace("Verified account", "");
    (h.len() >= 2 && h.len() <= 15 && between.trim().is_empty()).then(|| h.to_lowercase())
}

/// A LinkedIn profile address near the name.
fn linkedin_near(text: &str, at: usize) -> Option<String> {
    let from = text[..at].char_indices().rev().nth(300).map(|(j, _)| j).unwrap_or(0);
    let window: String = text[from..].chars().take(700).collect();
    let i = window.find("linkedin.com/in/")?;
    let slug: String = window[i + "linkedin.com/in/".len()..].chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_').collect();
    (slug.len() >= 3).then(|| format!("linkedin.com/in/{slug}"))
}

/// The dossier as a prompt block.
pub fn render(d: &Dossier) -> String {
    let mut out = format!("PERSON: {}\n", d.name);
    let mut ids: Vec<String> = Vec::new();
    if let Some(dom) = &d.email_domain {
        ids.push(format!("email at {dom} (their company's site is most likely {dom})"));
    }
    if let Some(h) = &d.x_handle {
        ids.push(format!("X @{h} (profile x.com/{h})"));
    } else if d.on_x {
        ids.push("on X (handle not seen)".to_string());
    }
    if let Some(l) = &d.linkedin {
        ids.push(format!("LinkedIn {l}"));
    }
    if !ids.is_empty() {
        out.push_str(&format!("KNOWN AS: {}\n", ids.join("; ")));
    }
    match &d.origin {
        Some(o) => {
            out.push_str(&format!("WHERE YOU CONNECTED ({}: {} on {}):\n", o.how, o.title, o.app));
            for l in o.lines.iter().rev().take(14).rev() {
                let who = if l.direction == "outgoing" { "You".to_string() } else { l.sender.clone().unwrap_or_else(|| d.name.clone()) };
                out.push_str(&format!("- ({}) {who}: {}\n", day(l.ts_utc), clip(&l.text, 260)));
            }
        }
        None if !d.booked.is_empty() => out.push_str("WHERE YOU CONNECTED: they booked through your Calendly (what they wrote is below); no chat with them is in memory.\n"),
        None => out.push_str("WHERE YOU CONNECTED: not found. No chat with them is in memory (it may have happened on a phone, or on a page Smart Jelly did not read).\n"),
    }
    for b in &d.booked {
        out.push_str(&format!("BOOKED ON CALENDLY ({}, {})", b.event_name, day(b.start_ts)));
        if b.answers.is_empty() {
            out.push_str(": no booking questions answered\n");
        } else {
            out.push_str(", WHAT THEY WROTE WHEN BOOKING:\n");
            for (q, a) in &b.answers {
                out.push_str(&format!("- {}: {}\n", clip(q, 120), clip(a, 400)));
            }
        }
    }
    for (c, lines) in d.chats.iter().filter(|(c, _)| d.origin.as_ref().map(|o| o.title != c.title || o.app != c.app_name).unwrap_or(true)) {
        out.push_str(&format!("OTHER CHAT WITH THEM ({}):\n", c.app_name));
        for l in lines.iter().rev().take(6).rev() {
            let who = if l.direction == "outgoing" { "You" } else { "Them" };
            out.push_str(&format!("- ({}) {who}: {}\n", day(l.ts_utc), clip(&l.text, 200)));
        }
    }
    if !d.screens.is_empty() {
        out.push_str(&format!("WHERE THEY APPEAR ON SCREENS YOU READ:\n{}\n", d.screens.join("\n")));
    }
    if !d.past_meetings.is_empty() {
        out.push_str(&format!("PAST MEETINGS WITH THEM:\n{}\n", d.past_meetings.join("\n")));
    }
    out
}

/// The newest exchange in the place the meeting was arranged, for "Last
/// time": only from a chat with them, never a mailbox or a page.
pub fn last_exchange(d: &Dossier) -> Option<String> {
    let o = d.origin.as_ref()?;
    let l = o.lines.iter().rev().find(|l| l.text.split_whitespace().count() >= 3 && !l.text.contains("meet.google.com"))?;
    let who = if l.direction == "outgoing" { "you" } else { d.name.split_whitespace().next().unwrap_or(&d.name) };
    Some(format!("{} on {}: {who} said \"{}\"", day(l.ts_utc), o.app, clip(&l.text, 160)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_handle_is_read_next_to_the_name() {
        assert_eq!(handle_after("Pranav Sharma @pranav_s · 2h", "Pranav Sharma".len()).as_deref(), Some("pranav_s"));
        assert_eq!(handle_after("Pranav Sharma liked your reply @someone", "Pranav Sharma".len()), None);
        assert_eq!(handle_after("Pranav Sharma Verified account\n@pranav_s", "Pranav Sharma".len()).as_deref(), Some("pranav_s"));
        assert_eq!(handle_after("Pranav Sharma\nliked your post\nRahul @rahul", "Pranav Sharma".len()), None);
    }

    #[test]
    fn a_linkedin_profile_near_the_name_is_kept() {
        let t = "Pranav Sharma, founder. linkedin.com/in/pranav-sharma-12 more";
        assert_eq!(linkedin_near(t, 0).as_deref(), Some("linkedin.com/in/pranav-sharma-12"));
    }

    #[test]
    fn a_mailbox_or_page_is_never_a_chat_with_someone() {
        use crate::storage::{is_dm_page, is_mail_or_page_conversation};
        assert!(is_mail_or_page_conversation("Google Chrome", "Inbox (95) - me@example.com - Example Mail"));
        assert!(is_mail_or_page_conversation("Google Chrome", "Notifications / X"));
        assert!(!is_mail_or_page_conversation("WhatsApp", "Team - Pune"));
        assert!(!is_mail_or_page_conversation("Google Chrome", "Pranav Sharma"));
        assert!(is_dm_page("https://x.com/i/chat/123-456"));
        assert!(is_dm_page("https://www.linkedin.com/messaging/thread/9/"));
        assert!(!is_dm_page("https://x.com/home"));
    }

    #[test]
    fn an_x_chat_is_named_after_the_person_not_the_tab() {
        use crate::storage::{is_mail_or_page_conversation, is_site_tab_title};
        assert!(is_site_tab_title("(2) X") && is_site_tab_title("Chat") && is_site_tab_title("X"));
        assert!(!is_site_tab_title("Pranav Sharma"));
        assert!(is_mail_or_page_conversation("Google Chrome", "Chat"));
        let page = "URL: https://x.com/i/chat/1-2\nChat\nuser avatar Pranav Sharma Verified account\nPranav Sharma\nHey!";
        assert_eq!(crate::conversations::dm_page_person(page).as_deref(), Some("Pranav Sharma"));
        assert_eq!(crate::conversations::dm_page_person("Chat\nHome"), None);
    }
}
