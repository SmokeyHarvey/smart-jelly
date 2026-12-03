//! Where Smart Jelly keeps its files, and the one-time move from the
//! folders it used when it was called Jellysync (renamed 2026-09-29).
//!
//! Every path under Application Support and Logs is built here, so the
//! name exists in one place. The move is a `rename`, not a copy: on one
//! volume it is atomic, so a folder is either still at the old name or
//! entirely at the new one -- never half-moved, never duplicated. A new
//! folder that already has something in it is never merged into or
//! overwritten; the old one is then left alone and the fact is logged.

use std::path::{Path, PathBuf};

pub const FOLDER: &str = "Smart Jelly";
const LEGACY_FOLDER: &str = "Jellysync";

fn support_base() -> PathBuf {
    dirs::data_dir().expect("could not determine Application Support directory")
}

#[cfg(not(windows))]
fn logs_base() -> PathBuf {
    let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."));
    home.join("Library/Logs")
}

/// Windows has no HOME and no ~/Library: logs sit under the local app data
/// folder (they would otherwise land beside wherever the app was started).
#[cfg(windows)]
fn logs_base() -> PathBuf {
    dirs::data_local_dir().unwrap_or_else(|| PathBuf::from(".")).join("Logs")
}

/// Files every build shares: the MCP socket, the chime.
pub fn shared_dir() -> PathBuf {
    support_base().join(FOLDER)
}

/// This build's folder: the first account's data, the account pointer and
/// the other accounts' folders. Staging keeps its own: sharing one pointed
/// day-old code at real conversations, and only one build could hold the
/// lock at a time.
pub fn base_dir() -> PathBuf {
    match crate::storage::build_env() {
        Some(env) => support_base().join(format!("{FOLDER}-{env}")),
        None => shared_dir(),
    }
}

/// The database's folder: the active account's (accounts.rs, 2026-11-10).
pub fn db_dir() -> PathBuf {
    crate::accounts::data_dir()
}

/// The database file itself. Looked at, never created, by the watch that
/// restarts Jelly when its data is deleted out from under it (lib.rs).
pub fn db_file() -> PathBuf {
    db_dir().join("jellysync.db")
}

/// The vector index, beside the database whose event ids it holds, and
/// encrypted with its key (vector_store.rs, 2026-12-03).
///
/// It used to sit in the shared folder, so production and staging wrote
/// one index keyed by two databases' ids: the same number was a different
/// event in each, and a meaning search in one build could surface the
/// other's text (found 2026-10-01 while moving one build's data
/// into the other). An index is only meaningful next to its own
/// database.
#[cfg(test)]
pub fn vectors_file() -> PathBuf {
    db_dir().join(crate::vector_store::FILE_NAME)
}

pub fn logs_dir() -> PathBuf {
    logs_base().join(FOLDER)
}

/// The person's Downloads folder, where the system says it is: on Windows
/// it is often moved (to OneDrive, another drive), so home + "Downloads"
/// would save where they never look. Home + "Downloads" only when the
/// system names none.
pub fn downloads_dir() -> Option<PathBuf> {
    dirs::download_dir().or_else(|| dirs::home_dir().map(|h| h.join("Downloads")))
}

/// Said when a save into Downloads fails. A PC has no System Settings,
/// Privacy & Security, Files and Folders.
pub const SAVE_TO_DOWNLOADS_FAILED: &str = crate::os_words::by_os!(
    "Smart Jelly could not save to your Downloads folder. Check that it may use Downloads in System Settings, Privacy & Security, Files and Folders, then try again.",
    "Smart Jelly could not save to your Downloads folder. Check that the folder is there and has free space, then try again."
);

/// Moves one folder to its new name. `Some(line)` says what happened.
fn move_folder(from: &Path, to: &Path) -> Option<String> {
    if !from.is_dir() {
        return None;
    }
    if to.exists() {
        // Something created the new folder before this ran. Empty, it is
        // in the way and nothing else; with anything in it, both are kept.
        let empty = std::fs::read_dir(to).map(|mut d| d.next().is_none()).unwrap_or(false);
        if !empty || std::fs::remove_dir(to).is_err() {
            return Some(format!("kept {} as it is: {} already has files", from.display(), to.display()));
        }
    }
    Some(match std::fs::rename(from, to) {
        Ok(()) => format!("moved {} -> {}", from.display(), to.display()),
        Err(e) => format!("could not move {} -> {}: {e}", from.display(), to.display()),
    })
}

/// The one-time move, run first thing at startup -- before the database,
/// the logs or anything else touches a path. Idempotent: once moved there
/// is nothing at the old names and every call is a few `stat`s.
pub fn migrate_legacy_folders() -> Vec<String> {
    let base = support_base();
    let mut done = Vec::new();
    if let Some(env) = crate::storage::build_env() {
        done.extend(move_folder(&base.join(format!("{LEGACY_FOLDER}-{env}")), &db_dir()));
    }
    done.extend(move_folder(&base.join(LEGACY_FOLDER), &shared_dir()));
    done.extend(move_folder(&logs_base().join(LEGACY_FOLDER), &logs_dir()));
    done
}

/// The launch-at-login entry the app wrote as "Jellysync AI". It points at
/// a build that no longer exists, so it is removed; `true` when there was
/// one, so the caller can register the new name and keep the reader's
/// choice (the first-launch default only ever runs once).
pub fn remove_legacy_launch_agent() -> bool {
    let path = logs_base().parent().map(|l| l.join("LaunchAgents/Jellysync AI.plist"));
    match path {
        Some(p) if p.exists() => std::fs::remove_file(&p).is_ok(),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("sj-paths-{name}-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn downloads_is_a_folder_and_a_pc_is_not_sent_to_system_settings() {
        let d = downloads_dir().expect("a Downloads folder");
        assert!(d.is_absolute(), "{}", d.display());
        assert!(d.file_name().is_some(), "{}", d.display());
        assert!(SAVE_TO_DOWNLOADS_FAILED.contains("Downloads folder"));
        assert_eq!(SAVE_TO_DOWNLOADS_FAILED.contains("System Settings"), !cfg!(windows));
    }

    #[test]
    fn an_old_folder_moves_whole_with_its_files() {
        let root = scratch("move");
        let (from, to) = (root.join("Jellysync"), root.join("Smart Jelly"));
        std::fs::create_dir_all(from.join("vectors.lance")).unwrap();
        std::fs::write(from.join("jellysync.db"), b"db").unwrap();
        assert!(move_folder(&from, &to).unwrap().starts_with("moved"));
        assert!(!from.exists());
        assert_eq!(std::fs::read(to.join("jellysync.db")).unwrap(), b"db");
        assert!(to.join("vectors.lance").is_dir());
        // Second run: nothing left to move.
        assert!(move_folder(&from, &to).is_none());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn an_empty_new_folder_is_replaced_but_a_full_one_is_never_touched() {
        let root = scratch("clash");
        let (from, to) = (root.join("Jellysync"), root.join("Smart Jelly"));
        std::fs::create_dir_all(&from).unwrap();
        std::fs::write(from.join("jellysync.db"), b"old").unwrap();
        std::fs::create_dir_all(&to).unwrap();
        assert!(move_folder(&from, &to).unwrap().starts_with("moved"), "an empty folder is only in the way");

        std::fs::create_dir_all(&from).unwrap();
        std::fs::write(from.join("jellysync.db"), b"older").unwrap();
        assert!(move_folder(&from, &to).unwrap().starts_with("kept"));
        assert_eq!(std::fs::read(to.join("jellysync.db")).unwrap(), b"old", "never overwritten");
        assert_eq!(std::fs::read(from.join("jellysync.db")).unwrap(), b"older", "never deleted");
        std::fs::remove_dir_all(root).unwrap();
    }
}
