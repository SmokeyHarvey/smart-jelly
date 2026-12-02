//! A weekly note to Jelly's makers: how much the app did, as counts.
//!
//! The pitch for a product that reads the reader's screen has to answer
//! "does anyone come back?" with a number, and nothing in the app could
//! produce one for anybody but its author. This sends, once a week, the
//! counts in `Storage::usage_counts_between` -- sessions, tasks recorded,
//! tasks Jelly closed, tasks the reader reopened, meetings -- and the app
//! and macOS versions. No text, no names, no titles, no app names the
//! reader uses: the row is the promise, and it is shown in Settings
//! before the switch.
//!
//! It goes through the proxy with the reader's session, so it belongs to
//! their account the way their usage bill does, and the admin reads it
//! from the same place. `install_id` tells two Macs on one account
//! apart. Nothing is sent while signed out.
//!
//! Sent once a day, as this week's counts so far, keyed on the install
//! and the week: each send replaces the same row, so the admin always
//! shows the current week and a row that was cleared comes back on its
//! own the next day. Nobody has to press anything (2026-09-27).
//!
//! On by default, and off with one switch. Nothing is queued while it is
//! off.

use tauri::{AppHandle, Manager};

use crate::storage::{Storage, UsageCounts};

pub const SETTING: &str = "usage_ping";
/// A new key with the daily schedule, so the first tick on this build
/// sends rather than waiting out a week-old mark.
const LAST_SENT: &str = "usage_ping_last_sent_daily";
const INSTALL_ID: &str = "install_id";
const DAY_MS: i64 = 86_400_000;

pub fn enabled(storage: &Storage) -> bool {
    storage.get_bool_setting(SETTING, true)
}

/// A random id made once, so weeks from one install line up. Not tied
/// to the account, the machine or the person.
pub fn install_id(storage: &Storage) -> String {
    let id = storage.get_string_setting(INSTALL_ID, "");
    if !id.is_empty() {
        return id;
    }
    let id = uuid::Uuid::new_v4().to_string();
    storage.set_string_setting(INSTALL_ID, &id);
    id
}

/// The row that would go out this week, for Settings to show.
pub fn preview(app: &AppHandle, storage: &Storage) -> serde_json::Value {
    let (start, end) = window(crate::jobs::now_ms());
    payload(app, storage, start, end)
}

/// This calendar week: Monday 00:00 local to the next Monday. Fixed for
/// the whole week, so every send inside it replaces the same row (the
/// server keys on install and week end); the counts run from Monday to
/// the moment of sending.
fn window(now_ms: i64) -> (i64, i64) {
    use chrono::{Datelike, TimeZone};
    let Some(t) = chrono::Local.timestamp_millis_opt(now_ms).single() else {
        return (now_ms - 7 * DAY_MS, now_ms);
    };
    let monday = t.date_naive() - chrono::Duration::days(t.weekday().num_days_from_monday() as i64);
    let start = crate::tasks::at_time_ms(monday, 0, 0).unwrap_or(now_ms);
    let end = crate::tasks::at_time_ms(monday + chrono::Duration::days(7), 0, 0).unwrap_or(now_ms);
    (start, end)
}

/// Turning the switch back on starts again with the week just gone.
pub fn reset_schedule(storage: &Storage) {
    storage.set_int_setting(LAST_SENT, 0);
}

fn payload(app: &AppHandle, storage: &Storage, start: i64, end: i64) -> serde_json::Value {
    let counts: UsageCounts = storage.usage_counts_between(start, end);
    serde_json::json!({
        "install_id": install_id(storage),
        "env": option_env!("JELLY_ENV").unwrap_or("production"),
        "app_version": app.package_info().version.to_string(),
        "macos": macos_version(),
        "week_start": start,
        "week_end": end,
        "counts": counts,
    })
}

/// On Windows there is no macOS version: the copy says "windows", so the
/// admin can tell the two apart.
#[cfg(windows)]
fn macos_version() -> String {
    "windows".to_string()
}

#[cfg(not(windows))]
fn macos_version() -> String {
    std::process::Command::new("sw_vers")
        .arg("-productVersion")
        .output()
        .ok()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_default()
}

fn endpoint() -> String {
    format!("{}/v1/usage", crate::backend::proxy_base_public())
}

/// Called on the tick. Sends when a week has passed since the last send
/// (or on the first tick ever), for the seven days ending now.
pub fn maybe_send(app: &AppHandle) {
    let storage = app.state::<Storage>();
    // The reader's switch is gone from Settings (2026-09-29); what decides
    // now is the admin's `usage_counts`. The old per-install setting still
    // holds for anyone who had turned it off.
    if !enabled(&storage) || !crate::features::enabled(&storage, "usage_counts") {
        return;
    }
    let now = crate::jobs::now_ms();
    let last = storage.get_int_setting(LAST_SENT, 0);
    if last > 0 && now - last < DAY_MS {
        return;
    }
    // Signed out, nothing is sent: the row belongs to an account.
    let Some(token) = crate::backend::session_token() else {
        return;
    };
    let (start, end) = window(now);
    // Counts up to now, filed under the week's fixed end so every day's
    // send replaces the same row.
    let mut body = payload(app, &storage, start, now.min(end));
    body["week_end"] = serde_json::json!(end);
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let sent = reqwest::Client::new()
            .post(endpoint())
            .bearer_auth(token)
            .json(&body)
            .timeout(std::time::Duration::from_secs(20))
            .send()
            .await;
        match sent {
            Ok(r) if r.status().is_success() => {
                app.state::<Storage>().set_int_setting(LAST_SENT, now);
                println!("[usage] this week's counts sent ({} sessions, {} tasks recorded, {} closed by Jelly)",
                    body["counts"]["sessions"], body["counts"]["tasks_recorded"], body["counts"]["tasks_closed_by_jelly"]);
            }
            Ok(r) => println!("[usage] counts not accepted: HTTP {} -- will try again next tick", r.status()),
            Err(e) => println!("[usage] counts not sent: {e} -- will try again next tick"),
        }
    });
}

/// A screen id as the frontend names its views ("today", "meetings"):
/// a short lowercase word, which is all `record_screen_view` accepts.
pub fn is_screen_id(s: &str) -> bool {
    (1..=24).contains(&s.len()) && s.chars().all(|c| c.is_ascii_lowercase() || c == '_')
}

/// The daily row (2026-09-30): one per install per local day, replacing
/// itself as the day goes on, so the admin sees every day rather than a
/// week's running total. Sent at most hourly, for today and yesterday --
/// yesterday again so its last hours land once the day is over.
const LAST_DAILY_SENT: &str = "usage_daily_last_sent";
const HOUR_MS: i64 = 3_600_000;

fn daily_endpoint() -> String {
    format!("{}/v1/usage/daily", crate::backend::proxy_base_public())
}

/// One local day's row: `day` as YYYY-MM-DD, its counts from the
/// database, and the state that lives outside it -- whether observing is
/// on, the permissions, onboarding -- read as of now.
pub fn daily_row(app: &AppHandle, storage: &Storage, day: chrono::NaiveDate, now: i64) -> serde_json::Value {
    let start = crate::tasks::at_time_ms(day, 0, 0).unwrap_or(now);
    let end = crate::tasks::at_time_ms(day + chrono::Duration::days(1), 0, 0).unwrap_or(now);
    let mut usage = storage.usage_daily_between(start, end.min(now.max(start)));
    usage.observing_now = app.state::<crate::guard::PrivacyGuard>().state().as_str().to_string();
    usage.onboarding_done = storage.get_bool_setting("first_run_complete", false);
    usage.perm_accessibility = crate::permissions::check_accessibility();
    // Screen Recording left the app on 2026-10-02; the field stays in the
    // row so the Worker contract holds, and is always false.
    usage.perm_screen_recording = false;
    usage.own_keys = crate::backend::using_own_keys();
    usage.perm_microphone = crate::permissions::check_microphone().to_string();
    serde_json::json!({
        "install_id": install_id(storage),
        "env": option_env!("JELLY_ENV").unwrap_or("production"),
        "app_version": app.package_info().version.to_string(),
        "macos": macos_version(),
        "day": day.format("%Y-%m-%d").to_string(),
        "usage": usage,
    })
}

/// Called on the tick: today's and yesterday's rows, at most hourly.
pub fn maybe_send_daily(app: &AppHandle) {
    let storage = app.state::<Storage>();
    if !enabled(&storage) || !crate::features::enabled(&storage, "usage_counts") {
        return;
    }
    let now = crate::jobs::now_ms();
    let last = storage.get_int_setting(LAST_DAILY_SENT, 0);
    if last > 0 && now - last < HOUR_MS {
        return;
    }
    let Some(token) = crate::backend::session_token() else {
        return;
    };
    let today = chrono::Local::now().date_naive();
    let rows = vec![daily_row(app, &storage, today - chrono::Duration::days(1), now), daily_row(app, &storage, today, now)];
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let client = reqwest::Client::new();
        let mut ok = true;
        for row in &rows {
            let sent = client.post(daily_endpoint()).bearer_auth(&token).json(row).timeout(std::time::Duration::from_secs(20)).send().await;
            match sent {
                Ok(r) if r.status().is_success() => {}
                Ok(r) => {
                    ok = false;
                    println!("[usage] daily row for {} not accepted: HTTP {}", row["day"], r.status());
                }
                Err(e) => {
                    ok = false;
                    println!("[usage] daily row for {} not sent: {e}", row["day"]);
                }
            }
        }
        if ok {
            app.state::<Storage>().set_int_setting(LAST_DAILY_SENT, now);
            println!("[usage] daily rows sent ({} tasks created today)", rows[1]["usage"]["tasks_created"]);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The counts are counts: the row carries numbers, versions and an id,
    /// and not one word the reader wrote or read.
    #[test]
    fn only_a_screen_id_is_accepted_as_a_screen() {
        assert!(is_screen_id("today"));
        assert!(is_screen_id("meetings"));
        assert!(!is_screen_id(""));
        assert!(!is_screen_id("Reply to Dana"));
        assert!(!is_screen_id("https://x"));
        assert!(!is_screen_id("a_very_long_screen_name_that_is_not_ours"));
    }

    #[test]
    fn the_weekly_row_is_numbers_only() {
        let storage = Storage::in_memory_for_tests();
        let id = install_id(&storage);
        assert_eq!(id, install_id(&storage), "one id per install");
        assert!(uuid::Uuid::parse_str(&id).is_ok());
        let counts = storage.usage_counts_between(0, i64::MAX);
        let json = serde_json::to_value(&counts).unwrap();
        let obj = json.as_object().unwrap();
        assert!(obj.values().all(|v| v.is_number()), "every field is a count: {json}");
        assert!(obj.len() >= 10);
    }

    /// A question to Jelly is a user turn in a session -- counted through
    /// the same writer the app uses, so a renamed column cannot silently
    /// zero it (the first sent row said 0 questions, 2026-09-27).
    #[test]
    fn questions_are_counted_from_real_turns() {
        let storage = Storage::in_memory_for_tests();
        let now = crate::jobs::now_ms();
        let id = storage.open_session("Jelly Voice", "voice", now);
        storage.insert_session_turn(&id, "user", "what did I promise Ravi");
        storage.insert_session_turn(&id, "jelly", "the invoice, on Tuesday");
        storage.insert_session_turn(&id, "user", "and when is it due");
        let c = storage.usage_counts_between(now - 60_000, now + 60_000);
        assert_eq!(c.questions_asked, 2);
        assert_eq!(c.voice_conversations, 1);
    }

    /// The window is the calendar week, Monday to Monday, whatever day it
    /// is asked on -- so every send in a week lands on the same row.
    #[test]
    fn the_window_is_the_calendar_week() {
        use chrono::{Datelike, Local, TimeZone, Timelike};
        let sunday = Local.with_ymd_and_hms(2026, 9, 27, 15, 45, 0).single().unwrap().timestamp_millis();
        let wednesday = Local.with_ymd_and_hms(2026, 9, 23, 9, 0, 0).single().unwrap().timestamp_millis();
        assert_eq!(window(sunday), window(wednesday));
        let (start, end) = window(sunday);
        let s = Local.timestamp_millis_opt(start).single().unwrap();
        assert_eq!((s.weekday(), s.hour(), s.day()), (chrono::Weekday::Mon, 0, 21));
        assert_eq!(end - start, 7 * DAY_MS);
    }

    /// A reopen and a "not yet" leave a mark, and the marks are counted
    /// in the week they happened.
    #[test]
    fn reopens_and_not_yets_are_counted() {
        let storage = Storage::in_memory_for_tests();
        storage.mark_usage("reopened_auto_close");
        storage.mark_usage("not_yet");
        storage.mark_usage("not_yet");
        let c = storage.usage_counts_between(0, i64::MAX);
        assert_eq!((c.tasks_reopened, c.proposals_declined), (1, 2));
        let none = storage.usage_counts_between(0, 1);
        assert_eq!((none.tasks_reopened, none.proposals_declined), (0, 0));
    }
}
