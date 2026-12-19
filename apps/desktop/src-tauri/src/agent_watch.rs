//! Agents speak up when something happens. Each agent follows the people its own jobs
//! worked on (the Worker keeps that list, `agent_events.ts`); this Mac,
//! which reads the person's chats, mail and calendar, tells the agent when
//! one of them writes back, or the day before a call with one of them. The
//! agent judges it like any offer and posts in its chat; the notch shows
//! it when the agent asks and nothing more important is going on.
//!
//! Only the matched person's new message goes up, and only to the agent
//! that worked with them.

use std::collections::HashMap;
use std::sync::Mutex;

use serde::Deserialize;
use tauri::{AppHandle, Manager};

use crate::storage::Storage;

#[derive(Debug, Clone, Deserialize, serde::Serialize)]
pub struct Followed {
    pub name: String,
    pub site: String,
    #[serde(default)]
    pub profile: Option<String>,
    pub did: String,
    pub at: String,
}

#[derive(Debug, Clone, Deserialize, serde::Serialize)]
pub struct EventSettings {
    pub reply: bool,
    pub meeting: bool,
    pub routine: bool,
    /// New clips are cut without asking. Off: the agent asks first.
    #[serde(default)]
    pub clips: bool,
}

#[derive(Debug, Clone, Deserialize, serde::Serialize)]
pub struct Follows {
    pub people: Vec<Followed>,
    pub settings: EventSettings,
    /// This agent is the one that hears about new clips: the Watching
    /// sheet shows the New clips arrive switch only where it does something.
    #[serde(default)]
    pub clips_here: bool,
}

/// Every agent's follows, as last fetched: (agent id, follows).
static FOLLOWS: Mutex<Vec<(String, Follows)>> = Mutex::new(Vec::new());
static FETCHED_AT: Mutex<i64> = Mutex::new(0);
/// The last time each (agent, person) was told about, so a burst of
/// messages is one event.
static TOLD: Mutex<Option<HashMap<String, i64>>> = Mutex::new(None);

const REFRESH_MS: i64 = 15 * 60_000;
const BURST_MS: i64 = 10 * 60_000;

fn base() -> String {
    format!("{}/v1/agents", crate::backend::proxy_base_public())
}

fn client() -> reqwest::Client {
    reqwest::Client::builder().timeout(std::time::Duration::from_secs(60)).build().unwrap_or_default()
}

/// One agent's follows from the Worker.
pub async fn fetch(id: &str) -> Option<Follows> {
    let token = crate::backend::session_token()?;
    let res = client().get(format!("{}/{id}/follows", base())).bearer_auth(token).send().await.ok()?;
    if !res.status().is_success() {
        return None;
    }
    res.json::<Follows>().await.ok()
}

/// Every agent's follows, fetched again when older than `REFRESH_MS`.
pub fn refresh(app: &AppHandle) {
    // No account: the follows are kept on this computer, so read at once
    // (local_routines.rs).
    if crate::own_ai::server_off() {
        *FOLLOWS.lock().unwrap() = crate::local_routines::all_follows(&app.state::<Storage>());
        return;
    }
    let now = crate::jobs::now_ms();
    {
        let mut at = FETCHED_AT.lock().unwrap();
        if now - *at < REFRESH_MS {
            return;
        }
        *at = now;
    }
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let Ok(agents) = crate::agents::agents_list(app.clone()).await else { return };
        let mut all = Vec::new();
        for a in agents {
            if let Some(f) = fetch(&a.id).await {
                all.push((a.id.clone(), f));
            }
        }
        let people: usize = all.iter().map(|(_, f)| f.people.len()).sum();
        println!("[agent-watch] {} agent(s) follow {people} people", all.len());
        *FOLLOWS.lock().unwrap() = all;
    });
}

/// Which agents follow this person (by name, the way Jelly matches people
/// everywhere), with the name the agent knows them by.
fn followers_of(name: &str, want: impl Fn(&EventSettings) -> bool) -> Vec<(String, String)> {
    followed_like(name, want).into_iter().map(|(id, p)| (id, p.name)).collect()
}

/// The same, with what the agent did with them. A near name is only a
/// candidate: `on_message` has the model read whether it is them.
fn followed_like(name: &str, want: impl Fn(&EventSettings) -> bool) -> Vec<(String, Followed)> {
    FOLLOWS
        .lock()
        .unwrap()
        .iter()
        .filter(|(_, f)| want(&f.settings))
        .filter_map(|(id, f)| f.people.iter().find(|p| crate::resolution::same_person(&p.name, name)).map(|p| (id.clone(), p.clone())))
        .collect()
}

/// The model's answer, read: tell the agent only on a plain yes.
pub(crate) fn parse_tell(raw: &str) -> bool {
    serde_json::from_str::<serde_json::Value>(raw.trim()).ok().and_then(|v| v.get("tell").and_then(|t| t.as_bool())).unwrap_or(false)
}

/// What the model reads to decide: who the agent is and what it is for, the
/// listed one and what the agent did with them, and the message. Pure.
pub(crate) fn reply_facts(agent: &str, brief: &str, f: &Followed, app: &str, sender: &str, text: &str) -> String {
    let clip = |s: &str, n: usize| s.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(n).collect::<String>();
    format!(
        "THE AGENT: {}\nWHAT THE AGENT IS FOR: {}\nON ITS LIST: \"{}\" (from its work on {}; it {} them, {})\nTHE MESSAGE: seen in {}, sender shown as \"{}\": \"{}\"",
        clip(agent, 80),
        if brief.trim().is_empty() { "not said".to_string() } else { clip(brief, 600) },
        clip(&f.name, 80),
        clip(&f.site, 60),
        clip(&f.did, 30),
        f.at.chars().take(10).collect::<String>(),
        clip(app, 40),
        clip(sender, 80),
        clip(text, 600),
    )
}

fn first_tell(key: &str, now: i64, within: i64) -> bool {
    let mut told = TOLD.lock().unwrap();
    let map = told.get_or_insert_with(HashMap::new);
    if map.get(key).is_some_and(|at| now - at < within) {
        return false;
    }
    map.insert(key.to_string(), now);
    true
}

fn clock(ms: i64) -> String {
    use chrono::{Local, TimeZone};
    Local.timestamp_millis_opt(ms).single().map(|t| t.format("%H:%M").to_string()).unwrap_or_default()
}

fn post(id: String, event: serde_json::Value) {
    // No account: the agent reads the news in its chat on this computer.
    if crate::own_ai::server_off() {
        crate::local_routines::on_event(id, event);
        return;
    }
    tauri::async_runtime::spawn(async move {
        let Some(token) = crate::backend::session_token() else { return };
        match client().post(format!("{}/{id}/event", base())).bearer_auth(token).json(&serde_json::json!({ "event": event })).send().await {
            Ok(res) => {
                let body = res.text().await.unwrap_or_default();
                println!("[agent-watch] event for agent {}: {}", &id[..8.min(id.len())], body.chars().take(160).collect::<String>());
            }
            Err(e) => println!("[agent-watch] event not sent: {e}"),
        }
    });
}

/// An event whose answer matters to the sender (new clips: said, or to
/// be brought again later). None when the Worker could not be reached.
pub async fn post_heard(id: &str, event: serde_json::Value) -> Option<serde_json::Value> {
    // No account: the agent on this computer hears it (local_routines.rs),
    // and the answer says the same: said, or bring it again later.
    if crate::own_ai::server_off() {
        let app = crate::agents::app()?.clone();
        let heard = crate::local_routines::clips_heard(&app, id, &event);
        return Some(serde_json::json!({ "posted": heard.posted, "later": heard.later }));
    }
    let token = crate::backend::session_token()?;
    let res = client().post(format!("{}/{id}/event", base())).bearer_auth(token).json(&serde_json::json!({ "event": event })).send().await.ok()?;
    if !res.status().is_success() {
        return None;
    }
    res.json::<serde_json::Value>().await.ok()
}

/// A new incoming message (`conversations.rs`, per sender): an agent that
/// worked with this person hears about it. Groups are left out; a reply
/// in mail counts.
pub fn on_message(app_label: &str, sender: &str, text: &str, group: bool) {
    if group || sender.trim().is_empty() || text.trim().chars().count() < 2 {
        return;
    }
    let now = crate::jobs::now_ms();
    let candidates = followed_like(sender, |s| s.reply);
    if candidates.is_empty() {
        return;
    }
    // Off this thread: the model reads each candidate (never on the capture path).
    let (app_label, sender, text) = (app_label.to_string(), sender.to_string(), text.trim().chars().take(600).collect::<String>());
    std::thread::spawn(move || {
        let agents = crate::agents::last_agents().unwrap_or_default();
        for (id, f) in candidates {
            let person = f.name.clone();
            if !first_tell(&format!("reply:{id}:{}", person.to_lowercase()), now, BURST_MS) {
                continue;
            }
            let (name, brief) = agents.iter().find(|a| a.id == id).map(|a| (a.name.clone(), a.brief.clone())).unwrap_or_default();
            let facts = crate::scrub::for_model(&reply_facts(&name, &brief, &f, &app_label, &sender, &text));
            // Told only on the model's yes: a near name is not the person,
            // and a message that has nothing to do with the agent's work
            // is not its news. No answer is a no.
            match crate::deliberation::classify_agent_reply(&facts) {
                Ok(raw) if parse_tell(&raw) => post(id, serde_json::json!({ "kind": "reply", "person": person, "app": app_label, "when": clock(now), "text": text })),
                Ok(raw) => println!("[agent-watch] not told ({}): {}", &id[..8.min(id.len())], raw.chars().take(140).collect::<String>().replace('\n', " ")),
                Err(e) => println!("[agent-watch] not told, could not judge: {}", e.0.chars().take(120).collect::<String>()),
            }
        }
    });
}

/// The day before a call with someone an agent worked on:
/// once per meeting and agent. From the five-minute tick.
pub fn meetings_tick(app: &AppHandle) {
    refresh(app);
    if FOLLOWS.lock().unwrap().is_empty() {
        return;
    }
    let storage = app.state::<Storage>();
    let now = crate::jobs::now_ms();
    for (t, _) in storage.upcoming_meeting_tasks() {
        let Some(at) = t.deadline_ts.filter(|d| *d > now && *d - now <= 24 * 60 * 60_000) else { continue };
        let mut people: Vec<String> = storage.meeting_prep_for_task(&t.id).map(|p| p.participants).unwrap_or_default();
        if let Some(c) = &t.contact {
            people.push(c.clone());
        }
        for who in people {
            for (id, person) in followers_of(&who, |s| s.meeting) {
                let key = format!("agent_meeting_event:{id}:{}", t.id);
                if storage.get_string_setting(&key, "").is_empty() {
                    storage.set_string_setting(&key, "1");
                    let when = when_label(at, now);
                    let app_name = if t.source_app_name.is_empty() { "Calendar".to_string() } else { t.source_app_name.clone() };
                    post(id, serde_json::json!({ "kind": "meeting", "person": person, "app": app_name, "when": when, "title": t.description }));
                }
            }
        }
    }
}

/// "today at 16:00" / "tomorrow at 11:00".
fn when_label(at: i64, now: i64) -> String {
    use chrono::{Local, TimeZone};
    let (Some(a), Some(n)) = (Local.timestamp_millis_opt(at).single(), Local.timestamp_millis_opt(now).single()) else { return String::new() };
    let day = if a.date_naive() == n.date_naive() { "today" } else { "tomorrow" };
    format!("{day} at {}", a.format("%H:%M"))
}

/// The Watching sheet: what one agent follows, and its switches.
#[tauri::command]
pub async fn agent_follows(app: AppHandle, id: String) -> Result<Follows, String> {
    // No account: the people its jobs here reached, kept on this computer.
    if crate::own_ai::server_off() {
        let mut f = crate::local_routines::follows(&app.state::<Storage>(), &id);
        f.clips_here = crate::clips_watch::here(&app, &id).await;
        return Ok(f);
    }
    let mut f = fetch(&id).await.ok_or_else(|| "Smart Jelly couldn't reach its server just now. Try again in a moment.".to_string())?;
    f.clips_here = crate::clips_watch::here(&app, &id).await;
    Ok(f)
}

#[tauri::command]
pub async fn agent_set_follows(app: AppHandle, id: String, reply: Option<bool>, meeting: Option<bool>, routine: Option<bool>, clips: Option<bool>) -> Result<Follows, String> {
    if crate::own_ai::server_off() {
        let mut f = crate::local_routines::set_follows(&app.state::<Storage>(), &id, reply, meeting, routine, clips);
        refresh(&app);
        f.clips_here = crate::clips_watch::here(&app, &id).await;
        return Ok(f);
    }
    let token = crate::backend::session_token().ok_or(crate::own_ai::or_account("Sign in first."))?;
    let res = client()
        .put(format!("{}/{id}/follows", base()))
        .bearer_auth(token)
        .json(&serde_json::json!({ "reply": reply, "meeting": meeting, "routine": routine, "clips": clips }))
        .send()
        .await
        .map_err(crate::agents::net_err)?;
    if !res.status().is_success() {
        return Err("Something went wrong on our side. Try again in a moment.".into());
    }
    let mut f = res.json::<Follows>().await.map_err(|_| "Something went wrong on our side. Try again in a moment.".to_string())?;
    f.clips_here = crate::clips_watch::here(&app, &id).await;
    // The new switches apply to the next message at once.
    if let Some(slot) = FOLLOWS.lock().unwrap().iter_mut().find(|(a, _)| *a == id) {
        slot.1 = f.clone();
    }
    Ok(f)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn set(people: &[&str]) {
        *FOLLOWS.lock().unwrap() = vec![(
            "agent-1".into(),
            Follows {
                people: people.iter().map(|n| Followed { name: n.to_string(), site: "linkedin.com".into(), profile: None, did: "sent".into(), at: "2026-10-21T12:30:00Z".into() }).collect(),
                settings: EventSettings { reply: true, meeting: true, routine: true, clips: false },
                clips_here: false,
            },
        )];
    }

    /// A wallet's "Bitcoin / bc1q..." line on a chat page once reached an
    /// agent as "Bitcoin replied", by a near name alone.
    #[test]
    fn the_agent_is_told_only_on_a_plain_yes_and_the_model_sees_what_it_is_for() {
        assert!(parse_tell(r#"{"tell": true, "why": "They answered the invite."}"#));
        assert!(!parse_tell(r#"{"tell": false, "why": "An event name, and a bare wallet address."}"#));
        assert!(!parse_tell("no json") && !parse_tell(r#"{"tell":"yes"}"#));
        let f = Followed { name: "Bitcoin $100k Celebration".into(), site: "lu.ma".into(), profile: None, did: "done".into(), at: "2026-10-28T10:00:00Z".into() };
        let facts = reply_facts("App Growth", "Help them grow the app through communities.", &f, "WhatsApp", "Bitcoin", "bc1qp9x...nvj77");
        for part in ["WHAT THE AGENT IS FOR: Help them grow the app", "\"Bitcoin $100k Celebration\" (from its work on lu.ma; it done them, 2026-10-28)", "sender shown as \"Bitcoin\": \"bc1qp9x...nvj77\""] {
            assert!(facts.contains(part), "{facts}");
        }
    }

    #[test]
    fn a_followed_person_is_found_by_the_name_jelly_sees() {
        set(&["Sidney Mathur", "Vir Shah"]);
        assert_eq!(followers_of("Sidney Mathur", |s| s.reply), vec![("agent-1".to_string(), "Sidney Mathur".to_string())]);
        assert!(followers_of("Priya Nair", |s| s.reply).is_empty());
        assert!(followers_of("Sidney Mathur", |_| false).is_empty(), "switched off");
    }

    #[test]
    fn a_burst_is_told_once() {
        let now = 1_000_000;
        assert!(first_tell("reply:a:x", now, BURST_MS));
        assert!(!first_tell("reply:a:x", now + 60_000, BURST_MS));
        assert!(first_tell("reply:a:x", now + BURST_MS + 1, BURST_MS));
    }
}
