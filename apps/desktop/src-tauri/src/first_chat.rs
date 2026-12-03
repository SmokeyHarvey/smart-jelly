//! Today's first chat. What the chat needs: whether Jelly has
//! found anything yet, which setup steps are done (an app connected, an
//! import, an outside agent), and which of those Jelly has already spoken
//! about. A paired phone is read by the window itself (`phone_devices`),
//! since that is a trip to the server.
//!
//! Everything here is read from this Mac; nothing is guessed.

use crate::storage::Storage;
use tauri::State;

/// The x on the setup row: hidden for good.
const HIDDEN: &str = "first_chat_setup_hidden";
/// What Jelly has already said is done ("app:Calendly", "import", ...),
/// one per line. Unset until the first look.
const SAID: &str = "first_chat_said";
const UNSET: &str = "\u{0}";

#[derive(serde::Serialize, Debug, PartialEq)]
pub struct FirstChat {
    /// Their first name, or "".
    pub name: String,
    /// Jelly has found something: a task, or an import.
    pub found: bool,
    pub imported: bool,
    /// Connected apps, by name.
    pub apps: Vec<String>,
    /// Connected outside agents, AI apps and IDEs, by name.
    pub agents: Vec<String>,
    pub hidden: bool,
    /// None before the first look: what is done then is not news.
    pub said: Option<Vec<String>>,
}

fn connected_apps(storage: &Storage) -> Vec<String> {
    let mut out = Vec::new();
    if crate::google_auth::load().is_some_and(|t| !t.refresh_token.is_empty()) {
        out.push("Google".to_string());
    }
    if crate::calendly::connected() {
        out.push("Calendly".to_string());
    }
    if crate::supermemory::connected() {
        out.push("Supermemory".to_string());
    }
    // As last seen by Settings (`line.rs`), so no trip to the server.
    let line = storage.get_string_setting("line_state_seen", "");
    if matches!(line.split('|').next(), Some("linked" | "active")) {
        out.push("Jelly on iMessage".to_string());
    }
    out.extend(crate::connectors::list(storage).into_iter().filter(|c| c.connected).map(|c| c.name));
    out
}

fn said_of(raw: &str) -> Option<Vec<String>> {
    (raw != UNSET).then(|| raw.lines().map(str::trim).filter(|l| !l.is_empty()).map(String::from).collect())
}

pub fn state(storage: &Storage) -> FirstChat {
    let imported = storage.has_imported();
    let found = imported || storage.list_tasks().iter().any(|t| t.kind != "meeting");
    // Edits sits with the agents in Settings but is an app, not an agent.
    let agents = crate::agent_apps::list(storage).into_iter().filter(|a| a.state == "ready" && a.group != "apps").map(|a| a.name.to_string()).collect();
    FirstChat {
        name: crate::notch::user_first_name(storage),
        found,
        imported,
        apps: connected_apps(storage),
        agents,
        hidden: storage.get_bool_setting(HIDDEN, false),
        said: said_of(&storage.get_string_setting(SAID, UNSET)),
    }
}

#[tauri::command(async)]
pub fn first_chat_state(storage: State<'_, Storage>) -> FirstChat {
    state(&storage)
}

#[tauri::command(async)]
pub fn first_chat_hide(storage: State<'_, Storage>) {
    storage.set_bool_setting(HIDDEN, true);
}

/// Adds what Jelly has now said is done.
#[tauri::command(async)]
pub fn first_chat_said(storage: State<'_, Storage>, keys: Vec<String>) {
    let mut all = said_of(&storage.get_string_setting(SAID, UNSET)).unwrap_or_default();
    for k in keys {
        if !all.contains(&k) {
            all.push(k);
        }
    }
    storage.set_string_setting(SAID, &all.join("\n"));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn said_is_unset_until_the_first_look() {
        assert_eq!(said_of(UNSET), None);
        assert_eq!(said_of(""), Some(vec![]));
        assert_eq!(said_of("app:Calendly\nimport\n"), Some(vec!["app:Calendly".to_string(), "import".to_string()]));
    }
}
