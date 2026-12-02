//! "Get Smart Jelly updates?": asked once, in the open build only
//! (board 341, owner 2026-12-02).
//!
//! Pressing "Yes, send me updates" is the only time this sends anything:
//! the address and where it came from, nothing else, to our server
//! (jellysync-proxy `/v1/subscribe`). No account or session is needed.
//! Whether it was asked is kept in the settings, not only the window's
//! storage, so it is asked once.

use tauri::{AppHandle, Manager, State};

use crate::storage::Storage;

const ASKED_KEY: &str = "email_updates_asked";
/// What the server records as where the address came from.
const SOURCE: &str = "open-app";

/// The same rule the server checks, so a typo is caught before sending.
pub(crate) fn looks_like_email(raw: &str) -> bool {
    let e = raw.trim();
    if e.is_empty() || e.len() > 254 {
        return false;
    }
    let bad = |c: char| c.is_whitespace() || "@<>()[],;:\"".contains(c);
    let Some((local, domain)) = e.split_once('@') else {
        return false;
    };
    if local.is_empty() || local.chars().any(bad) || domain.chars().any(bad) {
        return false;
    }
    let Some((host, tld)) = domain.rsplit_once('.') else {
        return false;
    };
    !host.is_empty() && tld.len() >= 2 && tld.chars().all(|c| c.is_ascii_alphabetic())
}

fn due(open_build: bool, asked: &str) -> bool {
    open_build && asked != "1"
}

/// Whether the dialog should be shown: the open build, never asked yet.
#[tauri::command(async)]
pub fn email_updates_due(storage: State<'_, Storage>) -> bool {
    due(crate::own_ai::open_build(), &storage.get_string_setting(ASKED_KEY, ""))
}

/// "No thanks", Esc or a click outside: never asked again.
#[tauri::command(async)]
pub fn email_updates_dismiss(storage: State<'_, Storage>) {
    storage.set_string_setting(ASKED_KEY, "1");
}

/// "Yes, send me updates". `Err("bad_email")` when the address is not
/// one, `Err("not_sent")` for anything else; the window says each in its
/// own words.
#[tauri::command]
pub async fn email_updates_subscribe(app: AppHandle, email: String) -> Result<(), String> {
    let email = email.trim().to_lowercase();
    if !looks_like_email(&email) {
        return Err("bad_email".into());
    }
    let url = format!("{}/v1/subscribe", crate::backend::proxy_base_public());
    let sent = reqwest::Client::new()
        .post(&url)
        .json(&serde_json::json!({ "email": email, "source": SOURCE }))
        .timeout(std::time::Duration::from_secs(20))
        .send()
        .await;
    match sent {
        Ok(r) if r.status().is_success() => {
            app.state::<Storage>().set_string_setting(ASKED_KEY, "1");
            println!("[email-updates] subscribed");
            Ok(())
        }
        Ok(r) if r.status().as_u16() == 400 => Err("bad_email".into()),
        // The address never goes in the log.
        Ok(r) => {
            println!("[email-updates] not accepted: HTTP {}", r.status());
            Err("not_sent".into())
        }
        Err(e) => {
            println!("[email-updates] not sent: {}", e.without_url());
            Err("not_sent".into())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_ordinary_addresses() {
        assert!(looks_like_email("you@example.com"));
        assert!(looks_like_email("  First.Last+tag@mail.example.co.uk "));
    }

    #[test]
    fn refuses_what_is_not_an_address() {
        for bad in ["", "you", "you@", "@example.com", "you@example", "you@example.c", "a b@example.com", "you@exa mple.com", "you@@example.com", "<you>@example.com", "you@example.123"] {
            assert!(!looks_like_email(bad), "{bad:?} should be refused");
        }
        assert!(!looks_like_email(&format!("{}@example.com", "a".repeat(250))));
    }

    #[test]
    fn asked_once_and_only_in_the_open_build() {
        assert!(due(true, ""));
        assert!(!due(true, "1"));
        assert!(!due(false, ""));
    }
}
