//! Saved logins: the database
//! keeps only the site, the username and an id. The password is in the
//! Mac's keychain (on Windows, the Credential Manager) under that id (`logins.rs`), never here.

use super::Storage;
use rusqlite::{params, Connection};

pub(super) fn create_tables(conn: &Connection) {
    let _ = conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS saved_logins (
             id          TEXT PRIMARY KEY,
             site        TEXT NOT NULL,
             username    TEXT NOT NULL,
             created_at  INTEGER NOT NULL
         );
         CREATE INDEX IF NOT EXISTS saved_logins_site ON saved_logins (site);",
    );
}

/// One saved login, without its password.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct SavedLogin {
    pub id: String,
    pub site: String,
    pub username: String,
    pub created_at: i64,
}

impl Storage {
    pub fn saved_logins(&self) -> Vec<SavedLogin> {
        let conn = self.conn.lock().unwrap();
        let Ok(mut st) = conn.prepare("SELECT id, site, username, created_at FROM saved_logins ORDER BY created_at DESC") else { return Vec::new() };
        st.query_map([], |r| Ok(SavedLogin { id: r.get(0)?, site: r.get(1)?, username: r.get(2)?, created_at: r.get(3)? }))
            .map(|rows| rows.flatten().collect())
            .unwrap_or_default()
    }

    pub fn add_saved_login(&self, l: &SavedLogin) -> Result<(), String> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO saved_logins (id, site, username, created_at) VALUES (?1, ?2, ?3, ?4)",
            params![l.id, l.site, l.username, l.created_at],
        )
        .map(|_| ())
        .map_err(|e| e.to_string())
    }

    pub fn remove_saved_login(&self, id: &str) -> bool {
        let conn = self.conn.lock().unwrap();
        conn.execute("DELETE FROM saved_logins WHERE id = ?1", [id]).map(|n| n > 0).unwrap_or(false)
    }
}
