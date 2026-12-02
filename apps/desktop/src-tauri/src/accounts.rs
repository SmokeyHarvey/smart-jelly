//! One data folder per account. The memory, loops, meetings, chats
//! and everything else under the data folder belong to the account that
//! made them; signing in as someone else switches to that account's own
//! folder, empty the first time, and signing back switches back.
//!
//! The first account keeps the folder the app always used, so nothing
//! moves. Every later account gets `accounts/<slug>/` beside it, with its
//! own database key in the Keychain. Which folder is active is a small
//! file outside every database (`account`), read once at startup, so the
//! choice is made before the database opens; a switch writes the file and
//! restarts the app.
use std::path::PathBuf;
use std::sync::OnceLock;

/// The first account's slug: the folder the app always used.
pub const FIRST: &str = "first";

/// The folder for running with no account (own_ai.rs). Never an
/// account's: an account's slug is twelve hex characters.
pub const LOCAL: &str = "local";

fn base() -> PathBuf {
    crate::app_paths::base_dir()
}

fn pointer_file() -> PathBuf {
    base().join("account")
}

fn registry_file() -> PathBuf {
    base().join("accounts.json")
}

/// The session handed across a restart: the new account signed in, the
/// token must land in its own database, not the one open at the time.
fn handoff_file() -> PathBuf {
    base().join("account.handoff")
}

/// The active account's slug, read once; `FIRST` when the file is absent.
static ACTIVE: OnceLock<String> = OnceLock::new();

/// Points a first launch at the no-account folder before any folder was
/// opened, so no restart is needed. False when one already was.
pub fn start_local() -> bool {
    if ACTIVE.get().is_some() {
        return false;
    }
    let _ = std::fs::create_dir_all(base().join("accounts").join(LOCAL));
    std::fs::write(pointer_file(), LOCAL).is_ok()
}

pub fn active() -> &'static str {
    ACTIVE.get_or_init(|| {
        let s = std::fs::read_to_string(pointer_file()).unwrap_or_default();
        let s = s.trim();
        if s.is_empty() || !s.chars().all(|c| c.is_ascii_alphanumeric()) { FIRST.to_string() } else { s.to_string() }
    })
}

/// The data folder for the active account.
pub fn data_dir() -> PathBuf {
    let slug = active();
    if slug == FIRST { base() } else { base().join("accounts").join(slug) }
}

fn registry() -> serde_json::Map<String, serde_json::Value> {
    std::fs::read_to_string(registry_file())
        .ok()
        .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok())
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default()
}

fn save_registry(reg: &serde_json::Map<String, serde_json::Value>) {
    let _ = std::fs::create_dir_all(base());
    let _ = std::fs::write(registry_file(), serde_json::to_string_pretty(reg).unwrap_or_default());
}

fn key_of(email: &str) -> String {
    email.trim().to_lowercase()
}

/// A short, stable folder name for an account: no address in a path.
pub fn slug_for(email: &str) -> String {
    use sha2::{Digest, Sha256};
    let digest = Sha256::digest(key_of(email).as_bytes());
    digest.iter().take(6).map(|b| format!("{b:02x}")).collect()
}

/// The slug an account's data lives under, if it has one.
pub fn slug_of(email: &str) -> Option<String> {
    registry().get(&key_of(email)).and_then(|v| v.as_str()).map(str::to_string)
}

fn first_owner(reg: &serde_json::Map<String, serde_json::Value>) -> Option<String> {
    reg.iter().find(|(_, v)| v.as_str() == Some(FIRST)).map(|(k, _)| k.clone())
}

/// What signing in as `email` means for the data folder.
#[derive(Debug, PartialEq)]
pub enum Switch {
    /// This account owns the folder that is open: carry on.
    Stay,
    /// Another folder (existing or new) is this account's: write the
    /// pointer and restart.
    Restart,
}

/// Decides where `email` lives and records it. The first account to sign
/// in on this Mac claims the folder in use (which may already hold years
/// of memory from before accounts were told apart); any other account
/// gets its own folder.
pub fn place(email: &str) -> Switch {
    let mut reg = registry();
    let key = key_of(email);
    let active = active().to_string();
    let slug = match reg.get(&key).and_then(|v| v.as_str()) {
        Some(s) => s.to_string(),
        None => {
            let slug = if first_owner(&reg).is_none() && active == FIRST { FIRST.to_string() } else { slug_for(email) };
            reg.insert(key, serde_json::Value::String(slug.clone()));
            save_registry(&reg);
            slug
        }
    };
    if slug == active {
        Switch::Stay
    } else {
        let _ = std::fs::create_dir_all(if slug == FIRST { base() } else { base().join("accounts").join(&slug) });
        let _ = std::fs::write(pointer_file(), &slug);
        Switch::Restart
    }
}

fn local_switch(active: &str) -> Switch {
    if active == LOCAL { Switch::Stay } else { Switch::Restart }
}

/// Points this copy at the no-account folder. The folder in use may hold
/// a signed-out account's memory, so it is never the one kept.
pub fn place_local() -> Switch {
    let switch = local_switch(active());
    if switch == Switch::Restart {
        let _ = std::fs::create_dir_all(base().join("accounts").join(LOCAL));
        let _ = std::fs::write(pointer_file(), LOCAL);
    }
    switch
}

/// Leaves the signed-in session for the account's own database to pick
/// up after the restart; the file is read once and removed.
pub fn leave_handoff(token: &str, email: &str, given: &str) {
    let body = serde_json::json!({ "token": token, "email": email, "given": given });
    if std::fs::write(handoff_file(), body.to_string()).is_ok() {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(handoff_file(), std::fs::Permissions::from_mode(0o600));
        }
    }
}

/// The session left by a switch, if any; removed as it is taken.
pub fn take_handoff() -> Option<(String, String, String)> {
    let text = std::fs::read_to_string(handoff_file()).ok()?;
    let _ = std::fs::remove_file(handoff_file());
    let v: serde_json::Value = serde_json::from_str(&text).ok()?;
    let token = v.get("token")?.as_str()?.to_string();
    let email = v.get("email")?.as_str()?.to_string();
    let given = v.get("given").and_then(|g| g.as_str()).unwrap_or("").to_string();
    if token.is_empty() || email.is_empty() {
        return None;
    }
    Some((token, email, given))
}

/// Gives `email` the folder `accounts/<slug>` under `base` and makes it
/// the one in use, with the session waiting for it: the carry-on from the
/// open build (carry_on.rs), which writes before the restart that opens it.
pub(crate) fn assign_at(base: &std::path::Path, email: &str, slug: &str, token: &str) -> std::io::Result<()> {
    let registry = base.join("accounts.json");
    let mut reg = std::fs::read_to_string(&registry)
        .ok()
        .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok())
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default();
    reg.insert(key_of(email), serde_json::Value::String(slug.to_string()));
    std::fs::write(&registry, serde_json::to_string_pretty(&reg).unwrap_or_default())?;
    std::fs::write(base.join("account"), slug)?;
    let body = serde_json::json!({ "token": token, "email": email, "given": "" });
    let handoff = base.join("account.handoff");
    std::fs::write(&handoff, body.to_string())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&handoff, std::fs::Permissions::from_mode(0o600));
    }
    Ok(())
}

/// The files `assign_at` writes, so a carry-on that fails can put them back.
pub(crate) const PLACE_FILES: [&str; 3] = ["account", "accounts.json", "account.handoff"];

/// An install from before accounts were told apart: the signed-in account
/// claims the folder in use, once, so the next sign-in by someone else
/// gets a folder of their own and never this one.
pub fn claim_first_if_unowned(email: &str) {
    if email.trim().is_empty() || active() != FIRST {
        return;
    }
    let mut reg = registry();
    if first_owner(&reg).is_some() {
        return;
    }
    reg.insert(key_of(email), serde_json::Value::String(FIRST.to_string()));
    save_registry(&reg);
    println!("[accounts] {} owns the first data folder", key_of(email));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_slug_is_short_stable_and_holds_no_address() {
        let a = slug_for("Someone@Example.com");
        assert_eq!(a, slug_for("someone@example.com"));
        assert_eq!(a.len(), 12);
        assert!(a.chars().all(|c| c.is_ascii_hexdigit()));
        assert!(!a.contains('@'));
    }

    #[test]
    fn the_no_account_folder_is_its_own_and_never_an_accounts() {
        assert_eq!(local_switch(FIRST), Switch::Restart, "the first folder may hold an account's memory");
        assert_eq!(local_switch(&slug_for("someone@example.com")), Switch::Restart);
        assert_eq!(local_switch(LOCAL), Switch::Stay);
        assert!(LOCAL.chars().all(|c| c.is_ascii_alphanumeric()), "the pointer file takes letters and digits only");
        assert!(!LOCAL.chars().all(|c| c.is_ascii_hexdigit()), "an account's slug can never be this");
    }
}
