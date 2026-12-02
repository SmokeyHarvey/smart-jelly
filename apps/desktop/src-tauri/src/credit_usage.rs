//! Settings › Usage: the credits this person used over the last 7, 30 or 90 days,
//! read from the relay (`/v1/credits/usage`), and Export CSV into
//! Downloads. Credits only; the relay sends no providers, models or money.

use std::time::{Duration, Instant};

use tauri::Manager;

use crate::storage::Storage;

const SAVE_FAILED: &str = "Smart Jelly could not save to your Downloads folder. Check that it may use Downloads in System Settings, Privacy & Security, Files and Folders, then try again.";
const NOT_READ: &str = "Your usage could not be read just now. Try again in a moment.";

fn days_of(days: u32) -> u32 {
    if [7, 30, 90].contains(&days) { days } else { 30 }
}

/// Where the last answer for a period is kept, so the page shows it at once
/// on the next open, even after a restart: every click is instant.
fn kept_key(days: u32) -> String {
    format!("credit_usage_last_{}", days_of(days))
}

/// One GET to the relay: its JSON or CSV text, or the person's words.
fn fetch(days: u32, tz: i32, csv: bool) -> Result<String, String> {
    let token = crate::backend::session_token().ok_or(crate::own_ai::or_account("Sign in to see your usage."))?;
    let started = Instant::now();
    let url = format!(
        "{}/v1/credits/usage?days={}&tz={}{}",
        crate::backend::proxy_base_public(),
        days_of(days),
        tz.clamp(-14 * 60, 14 * 60),
        if csv { "&format=csv" } else { "" }
    );
    let got = crate::rt::block_on(async move {
        let client = reqwest::Client::builder().timeout(Duration::from_secs(20)).build().map_err(|_| NOT_READ.to_string())?;
        let resp = client.get(&url).bearer_auth(&token).send().await.map_err(|_| "Could not reach Smart Jelly. Check your connection.".to_string())?;
        if !resp.status().is_success() {
            return Err(NOT_READ.to_string());
        }
        resp.text().await.map_err(|_| NOT_READ.to_string())
    });
    crate::db_lock::note_timing(&format!(
        "[usage] {} for {} days: {} ms{}",
        if csv { "csv" } else { "read" },
        days_of(days),
        started.elapsed().as_millis(),
        if got.is_ok() { "" } else { ", failed" }
    ));
    got
}

/// The period's usage, as the relay folded it. `tz`: minutes east of UTC,
/// so a day is the person's own day. Kept for the next open; the database
/// is touched only after the relay answered.
#[tauri::command]
pub async fn credit_usage(app: tauri::AppHandle, days: u32, tz: i32) -> Result<serde_json::Value, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let text = fetch(days, tz, false)?;
        let value: serde_json::Value = serde_json::from_str(&text).map_err(|_| NOT_READ.to_string())?;
        if value.get("by_day").is_some() {
            app.state::<Storage>().set_string_setting(&kept_key(days), &text);
        }
        Ok(value)
    })
    .await
    .map_err(|_| NOT_READ.to_string())?
}

/// The last answer for this period, from the previous open, or null.
#[tauri::command(async)]
pub fn credit_usage_last(storage: tauri::State<'_, Storage>, days: u32) -> Option<serde_json::Value> {
    let text = storage.get_string_setting(&kept_key(days), "");
    serde_json::from_str::<serde_json::Value>(&text).ok().filter(|v| v.get("by_day").is_some())
}

/// Export CSV: saved in Downloads, Smart Jelly, Usage, and shown in the folder.
#[tauri::command]
pub async fn credit_usage_csv(days: u32, tz: i32) -> Result<String, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let text = fetch(days, tz, true)?;
        let dir = dirs::home_dir().map(|h| h.join("Downloads").join("Smart Jelly").join("Usage")).ok_or(SAVE_FAILED)?;
        let name = format!("Smart Jelly usage, last {} days, {}.csv", days_of(days), chrono::Local::now().format("%-d %b %Y"));
        let path = crate::agent_context::write_new(&dir, &name, &text).map_err(|e| {
            println!("[usage] csv: {e}");
            SAVE_FAILED.to_string()
        })?;
        #[cfg(not(windows))]
        let _ = std::process::Command::new("/usr/bin/open").arg("-R").arg(&path).spawn();
        #[cfg(windows)]
        crate::win_shell::reveal(&path);
        Ok("Saved in Downloads, Smart Jelly, Usage.".to_string())
    })
    .await
    .map_err(|_| SAVE_FAILED.to_string())?
}

#[cfg(test)]
mod tests {
    #[test]
    fn only_the_three_periods_are_asked_for() {
        assert_eq!(super::days_of(7), 7);
        assert_eq!(super::days_of(90), 90);
        assert_eq!(super::days_of(365), 30);
    }

    #[test]
    fn each_period_is_kept_on_its_own() {
        assert_eq!(super::kept_key(7), "credit_usage_last_7");
        assert_eq!(super::kept_key(365), "credit_usage_last_30");
    }
}
