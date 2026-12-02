//! What onboarding asks, and where each answer goes.
//!
//! Three things are collected, each skippable:
//!
//! - **About you.** What to call the reader, what they do, what their
//!   days are mostly like, what they want help with, and anything else.
//!   These become `about_me` lines -- the store `profile::told_block`
//!   puts in front of Ask Jelly, the voice agent and the meeting helper
//!   -- so they shape every answer from the first minute. The name goes
//!   where the rest of the app already reads it.
//! - **How Smart Jelly should talk.** One of three styles, written into
//!   the persona (`persona::persona_clause`), which words replies without
//!   touching facts or rules.
//! - **Where they heard about Smart Jelly.** One answer from a fixed
//!   list, sent to the admin (`/v1/signup-source` on the proxy) with the
//!   reader's session, along with what they do, what they want help with
//!   and the style they picked. Kept locally until the send is acknowledged, and
//!   retried on the tick, so an offline first run still counts.
//!
//! Running onboarding again replaces its own earlier answers rather than
//! piling up a second copy: every line it writes starts with one of the
//! fixed prefixes below, and those are cleared first. Lines the reader
//! told Jelly any other way are never touched.

use tauri::{AppHandle, Manager};

use crate::storage::Storage;

/// The `about_me` lines onboarding owns, by prefix.
const WORK: &str = "What I do: ";
const DAYS: &str = "My days are mostly ";
const HELP: &str = "What I want Smart Jelly's help with most: ";
const MORE: &str = "Something I told Smart Jelly when I set it up: ";
const PREFIXES: [&str; 4] = [WORK, DAYS, HELP, MORE];

/// The styles onboarding offers, as the persona each one writes.
fn persona_for(style: &str) -> Option<&'static str> {
    match style {
        "brief" => Some(
            "Short and direct. Lead with the answer, keep it to a sentence or two, and skip pleasantries unless asked.",
        ),
        "warm" => Some(
            "Warm and friendly. Conversational and encouraging, like a thoughtful friend who knows their week -- still precise about facts.",
        ),
        "detailed" => Some(
            "Detailed and thorough. Give the full picture: the specifics, the dates, and where each thing came from.",
        ),
        _ => None,
    }
}

/// The three styles as `[key, label, persona]`, for Settings' persona
/// choices -- the same words onboarding writes, so a style chosen in one
/// place shows as chosen in the other.
pub fn persona_presets() -> Vec<[String; 3]> {
    [("brief", "Short and direct"), ("warm", "Warm and friendly"), ("detailed", "Detailed")]
        .iter()
        .filter_map(|(k, l)| persona_for(k).map(|p| [k.to_string(), l.to_string(), p.to_string()]))
        .collect()
}

#[tauri::command]
pub fn list_persona_presets() -> Vec<[String; 3]> {
    persona_presets()
}

fn days_phrase(days: &str) -> Option<&'static str> {
    match days {
        "meetings" => Some("meetings"),
        "messages" => Some("messages and chats"),
        "focus" => Some("focused, heads-down work"),
        "mix" => Some("a mix of meetings, messages and focused work"),
        _ => None,
    }
}

fn help_phrase(key: &str) -> Option<&'static str> {
    match key {
        "people" => Some("remembering people and what we discussed"),
        "meetings" => Some("meetings"),
        "promises" => Some("keeping track of what I promised and what I'm owed"),
        "recall" => Some("finding past work and conversations"),
        "replies" => Some("replying to messages and mail"),
        "writing" => Some("writing documents and decks"),
        "planning" => Some("planning my day"),
        "notes" => Some("taking notes"),
        _ => None,
    }
}

#[derive(serde::Deserialize, Default, Debug)]
pub struct AboutYou {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub work: String,
    #[serde(default)]
    pub days: String,
    #[serde(default)]
    pub style: String,
    #[serde(default)]
    pub help: Vec<String>,
    #[serde(default)]
    pub more: String,
}

/// One line of the reader's own text: trimmed, single-line, bounded.
fn clean(s: &str, max: usize) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(max).collect()
}

/// The `about_me` lines these answers make, in the reader's voice.
fn lines_for(about: &AboutYou) -> Vec<String> {
    let mut lines = Vec::new();
    let work = clean(&about.work, 160);
    if !work.is_empty() {
        lines.push(format!("{WORK}{work}"));
    }
    if let Some(d) = days_phrase(&about.days) {
        lines.push(format!("{DAYS}{d}."));
    }
    let help: Vec<&str> = about.help.iter().filter_map(|h| help_phrase(h)).collect();
    if !help.is_empty() {
        lines.push(format!("{HELP}{}.", help.join(", ")));
    }
    let more = clean(&about.more, 400);
    if !more.is_empty() {
        lines.push(format!("{MORE}{more}"));
    }
    lines
}

/// Stores the answers. Returns the lines written, so the screen can show
/// what Smart Jelly now knows.
pub fn save_about_you(storage: &Storage, about: &AboutYou) -> Vec<String> {
    let name = clean(&about.name, 40);
    if !name.is_empty() {
        crate::notch::set_user_name(storage, &name);
    }
    for old in storage.list_instructions("about_me") {
        if PREFIXES.iter().any(|p| old.text.starts_with(p)) {
            storage.remove_instruction(&old.id);
        }
    }
    let lines = lines_for(about);
    for line in &lines {
        storage.add_instruction("about_me", line);
    }
    if let Some(p) = persona_for(&about.style) {
        storage.set_string_setting("jelly_persona", p);
        crate::persona::set_persona(Some(p.to_string()));
    }
    crate::profile::mark_stale(storage);
    println!("[onboarding] about you saved: {} lines, name {}, style {:?}", lines.len(), !name.is_empty(), about.style);
    lines
}

pub const SOURCES: [&str; 10] = [
    "x", "instagram", "linkedin", "youtube", "reddit", "product_hunt", "friend", "search", "newsletter", "other",
];
const SOURCE_KEY: &str = "signup_source";
const DETAIL_KEY: &str = "signup_source_detail";
const SENT_KEY: &str = "signup_source_sent";
/// What they do, what they want help with and how Jelly should talk, kept
/// to go to the admin with where they heard.
const ANSWERS_KEY: &str = "onboarding_answers";

/// Keeps the "about you" answers for the admin. Sent by
/// `maybe_send_signup_source`, with the same retry.
pub fn keep_answers(storage: &Storage, about: &AboutYou) {
    let mut kept = serde_json::Map::new();
    let work = clean(&about.work, 160);
    if !work.is_empty() {
        kept.insert("work".into(), work.into());
    }
    let help: Vec<&String> = about.help.iter().filter(|h| help_phrase(h).is_some()).collect();
    if !help.is_empty() {
        kept.insert("help".into(), serde_json::json!(help));
    }
    if persona_for(&about.style).is_some() {
        kept.insert("style".into(), about.style.clone().into());
    }
    if kept.is_empty() {
        return;
    }
    storage.set_string_setting(ANSWERS_KEY, &serde_json::Value::Object(kept).to_string());
    storage.set_bool_setting(SENT_KEY, false);
}

/// What goes to the admin: only what was answered.
fn answers_body(storage: &Storage) -> Option<serde_json::Value> {
    let mut body = serde_json::from_str::<serde_json::Map<String, serde_json::Value>>(&storage.get_string_setting(ANSWERS_KEY, ""))
        .unwrap_or_default();
    let source = storage.get_string_setting(SOURCE_KEY, "");
    if !source.is_empty() {
        let detail = storage.get_string_setting(DETAIL_KEY, "");
        body.insert("source".into(), source.into());
        body.insert("detail".into(), if detail.is_empty() { serde_json::Value::Null } else { detail.into() });
    }
    (!body.is_empty()).then_some(serde_json::Value::Object(body))
}

/// Keeps the answer and sends it. `Err` only for an answer that is not on
/// the list; a failed send is retried on the tick.
pub fn set_signup_source(app: &AppHandle, source: &str, detail: &str) -> Result<(), String> {
    if !SOURCES.contains(&source) {
        return Err(format!("unknown source {source:?}"));
    }
    // Only "other" carries words, and only the characters the proxy
    // accepts -- it would refuse the whole answer otherwise.
    let detail: String = if source == "other" {
        clean(detail, 60)
            .chars()
            .filter(|c| c.is_alphanumeric() || " .,:;!?()/@#+-".contains(*c))
            .collect::<String>()
            .trim()
            .to_string()
    } else {
        String::new()
    };
    let storage = app.state::<Storage>();
    storage.set_string_setting(SOURCE_KEY, source);
    storage.set_string_setting(DETAIL_KEY, &detail);
    storage.set_bool_setting(SENT_KEY, false);
    maybe_send_signup_source(app);
    Ok(())
}

/// Sends a kept answer that has not been acknowledged yet. Called right
/// after answering and on the tick.
pub fn maybe_send_signup_source(app: &AppHandle) {
    let storage = app.state::<Storage>();
    if storage.get_bool_setting(SENT_KEY, false) {
        return;
    }
    let Some(body) = answers_body(&storage) else {
        return;
    };
    let Some(token) = crate::backend::session_token() else {
        return;
    };
    let url = format!("{}/v1/signup-source", crate::backend::proxy_base_public());
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let sent = reqwest::Client::new()
            .post(url)
            .bearer_auth(token)
            .json(&body)
            .timeout(std::time::Duration::from_secs(20))
            .send()
            .await;
        match sent {
            Ok(r) if r.status().is_success() => {
                let storage = app.state::<Storage>();
                // Only if the answers did not change while this was in flight.
                if answers_body(&storage).as_ref() == Some(&body) {
                    storage.set_bool_setting(SENT_KEY, true);
                }
                println!("[onboarding] answers sent");
            }
            Ok(r) => println!("[onboarding] signup source not accepted: HTTP {} -- will try again", r.status()),
            Err(e) => println!("[onboarding] signup source not sent: {e} -- will try again"),
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn about() -> AboutYou {
        AboutYou {
            name: "  Sam  ".into(),
            work: "Founder at a\nsmall startup".into(),
            days: "meetings".into(),
            style: "brief".into(),
            help: vec!["people".into(), "promises".into(), "nonsense".into()],
            more: "I work late.".into(),
        }
    }

    #[test]
    fn answers_become_the_readers_own_lines_and_a_persona() {
        let storage = Storage::in_memory_for_tests();
        let lines = save_about_you(&storage, &about());
        assert_eq!(lines, vec![
            "What I do: Founder at a small startup".to_string(),
            "My days are mostly meetings.".to_string(),
            "What I want Smart Jelly's help with most: remembering people and what we discussed, keeping track of what I promised and what I'm owed.".to_string(),
            "Something I told Smart Jelly when I set it up: I work late.".to_string(),
        ]);
        assert_eq!(crate::notch::user_first_name(&storage), "Sam");
        assert!(storage.get_string_setting("jelly_persona", "").starts_with("Short and direct"));
        assert!(crate::profile::told_block(&storage).contains("Founder at a small startup"));
    }

    #[test]
    fn running_it_again_replaces_its_own_lines_and_keeps_everything_else() {
        let storage = Storage::in_memory_for_tests();
        storage.add_instruction("about_me", "I have two kids.");
        save_about_you(&storage, &about());
        save_about_you(&storage, &AboutYou { work: "Designer".into(), ..Default::default() });
        let told: Vec<String> = storage.list_instructions("about_me").into_iter().map(|i| i.text).collect();
        assert_eq!(told, vec!["I have two kids.".to_string(), "What I do: Designer".to_string()]);
    }

    #[test]
    fn skipping_everything_writes_nothing() {
        let storage = Storage::in_memory_for_tests();
        storage.set_string_setting("jelly_persona", "mine");
        assert!(save_about_you(&storage, &AboutYou::default()).is_empty());
        // Nothing answered, nothing to send.
        keep_answers(&storage, &AboutYou::default());
        assert!(answers_body(&storage).is_none());
        keep_answers(&storage, &about());
        let body = answers_body(&storage).unwrap();
        assert_eq!(body["work"], "Founder at a small startup");
        assert_eq!(body["help"], serde_json::json!(["people", "promises"]));
        assert_eq!(body["style"], "brief");
        assert!(body.get("source").is_none());
        assert!(storage.list_instructions("about_me").is_empty());
        assert_eq!(storage.get_string_setting("jelly_persona", ""), "mine");
    }

    #[test]
    fn the_source_list_matches_the_proxy() {
        // jellysync-proxy/src/signup_source.ts SOURCES, same order.
        assert_eq!(SOURCES.len(), 10);
        assert!(SOURCES.contains(&"friend") && SOURCES.contains(&"other"));
    }
}
