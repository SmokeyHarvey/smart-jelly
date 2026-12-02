//! Talk on the phone: the same full live voice as Talk on the Mac. The
//! Worker runs the live conversation for the
//! phone (jellysync-proxy phone_talk.ts) and asks this Mac over the line's
//! socket (`line.rs` "talk" frames) for three things:
//!
//! - "setup": the same prompt, voice, thinking model and listening as Talk
//!   here, and the tools that work without this Mac's screen;
//! - "tool": one tool call, answered as Talk here answers it, with the
//!   same checks that stop an action they did not ask for;
//! - "keep": the finished conversation, kept like one held on this computer.
//!
//! The voice service hears them itself, as Talk here does (one voice
//! service, nothing in between), so there is no check on each line.
//!
//! Each carries the key the phone was given by its own sealed "talk_open"
//! (phone.rs), so only a conversation the phone started can ask anything
//! here: nobody else can reach the person's data in transit or on the relay.
//!
//! Always called on a blocking thread, never on the socket's loop.

use std::sync::Mutex;

use serde_json::Value;
use tauri::{AppHandle, Manager};

use crate::storage::Storage;

/// Longest conversation kept from one Talk on the phone.
const KEEP_TURNS: usize = 80;
/// A key lasts the longest conversation (the Worker's half hour) and a little.
const KEY_LIFE_MS: i64 = 35 * 60_000;
/// Keys given to the phones, with when each was given.
static KEYS: Mutex<Vec<(String, i64)>> = Mutex::new(Vec::new());

/// A fresh key for one Talk, asked for sealed by a paired phone.
pub fn open_key() -> String {
    let key = format!("{}{}", uuid::Uuid::new_v4().simple(), uuid::Uuid::new_v4().simple());
    let now = crate::jobs::now_ms() as i64;
    let mut keys = KEYS.lock().unwrap();
    keys.retain(|(_, at)| now - at < KEY_LIFE_MS);
    keys.push((key.clone(), now));
    if keys.len() > 20 {
        keys.remove(0);
    }
    key
}

fn key_ok(key: &str, now: i64) -> bool {
    !key.is_empty() && KEYS.lock().unwrap().iter().any(|(k, at)| k == key && now - at < KEY_LIFE_MS)
}

pub fn answer(app: &AppHandle, op: &str, args: &Value) -> String {
    let s = |k: &str| args.get(k).and_then(|v| v.as_str()).unwrap_or("").to_string();
    if !key_ok(&s("key"), crate::jobs::now_ms() as i64) {
        // Not a conversation the phone opened: nothing is read or done.
        return match op {
            "tool" => "Not done: this conversation wasn't started from their phone, so nothing here can be done from it. Say you can't do that right now.".to_string(),
            _ => String::new(),
        };
    }
    match op {
        "setup" => crate::agent::phone_setup(&app.state::<Storage>()).to_string(),
        "tool" => {
            let name = s("name");
            if name.is_empty() {
                return "That step had no name. Say it did not work.".to_string();
            }
            let tool_args = args.get("args").cloned().filter(|a| a.is_object()).unwrap_or_else(|| serde_json::json!({}));
            crate::agent::phone_tool(app, &name, &tool_args, &s("said"))
        }
        "keep" => {
            let started = args.get("started_at").and_then(|v| v.as_i64()).unwrap_or_else(|| crate::jobs::now_ms() as i64);
            let kept = crate::agent::keep_phone_conversation(&app.state::<Storage>(), started, &turns_of(args));
            if !kept.is_empty() {
                // In the chat list here, and in the phone's own thread:
                // Ask Jelly's conversations are in the chat history on both.
                let _ = tauri::Emitter::emit(app, "chats-changed", ());
                tauri::async_runtime::spawn(crate::line::keep_talk(app.clone(), kept));
            }
            "kept".to_string()
        }
        _ => String::new(),
    }
}

/// The conversation as the Worker sends it: `[{role, text}]`, oldest first.
fn turns_of(args: &Value) -> Vec<(String, String)> {
    let list = args.get("turns").and_then(|t| t.as_array()).cloned().unwrap_or_default();
    let skip = list.len().saturating_sub(KEEP_TURNS);
    list.into_iter()
        .skip(skip)
        .filter_map(|t| {
            let role = t.get("role").and_then(|r| r.as_str())?;
            let text = t.get("text").and_then(|r| r.as_str())?;
            Some((if role == "user" { "user" } else { "jelly" }.to_string(), text.chars().take(4_000).collect()))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_key_the_phone_was_given_opens_talk_and_only_for_a_while() {
        let now = crate::jobs::now_ms() as i64;
        let key = open_key();
        assert!(key.len() >= 64);
        assert!(key_ok(&key, now));
        assert!(!key_ok("", now));
        assert!(!key_ok("made-up", now));
        assert!(!key_ok(&key, now + KEY_LIFE_MS + 1));
    }

    #[test]
    fn keeps_the_conversation_in_order_and_names_only_two_speakers() {
        let args = serde_json::json!({ "turns": [
            { "role": "user", "text": "What's left for me today?" },
            { "role": "assistant", "text": "Two things wait on you." },
            { "role": "system", "text": "odd" },
            { "text": "no role" }
        ]});
        assert_eq!(
            turns_of(&args),
            vec![
                ("user".to_string(), "What's left for me today?".to_string()),
                ("jelly".to_string(), "Two things wait on you.".to_string()),
                ("jelly".to_string(), "odd".to_string()),
            ]
        );
    }

    #[test]
    fn keeps_only_the_latest_turns_of_a_long_talk() {
        let turns: Vec<Value> = (0..(KEEP_TURNS + 5)).map(|i| serde_json::json!({ "role": "user", "text": format!("line {i}") })).collect();
        let kept = turns_of(&serde_json::json!({ "turns": turns }));
        assert_eq!(kept.len(), KEEP_TURNS);
        assert_eq!(kept[0].1, "line 5");
    }
}
