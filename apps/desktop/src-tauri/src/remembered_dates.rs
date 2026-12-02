//! Birthdays and anniversaries: remembered from conversations, brought up
//! the day before.
//!
//! The world digest reads each conversation for the dates it states
//! (`deliberation::parse_remembered_dates`, grounded on a verbatim quote),
//! and `jobs.rs` records each as a fact on that person -- the same ledger
//! as a role or an employer, so it shows on their card with the words it
//! came from, can be confirmed or rejected there, and is forgotten with
//! the person. The reader can also just say it ("Sofia's birthday is 14
//! October", `memory_tools`).
//!
//! This file turns the dates into loops. The day before -- or the same
//! day, when Jelly only learned it that late -- a loop appears: "Wish
//! Sofia a happy birthday", due that day, with the words it was learned
//! from as evidence. It then behaves like any other loop: it is in Today
//! and the morning brief, it reminds, and a "happy birthday!" sent in the
//! chat closes it. Once a year per person and kind.

use chrono::{Datelike, NaiveDate};
use tauri::{AppHandle, Emitter, Manager};

use crate::storage::Storage;

const MONTHS: [&str; 12] = [
    "January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November",
    "December",
];

/// How far ahead a date is brought up.
const DAYS_AHEAD: i64 = 1;
/// A loop for this year's date is not made twice within this window.
const ONCE_A_YEAR_MS: i64 = 20 * 24 * 60 * 60_000;

/// The stored, shown form: "14 October".
pub fn format_value(month: u32, day: u32) -> String {
    format!("{day} {}", MONTHS[(month.clamp(1, 12) - 1) as usize])
}

/// A day of the year from how a date is written: "14 October", "October
/// 14th", "14 Oct", "2026-10-14" or "10-14". Parsing a written date, not
/// reading meaning -- what a date *is* was decided by the model upstream,
/// or said outright by the reader. `None` for anything else, including an
/// ambiguous "14/10".
pub fn parse_value(s: &str) -> Option<(u32, u32)> {
    let t = s.trim().to_lowercase();
    if let Some(md) = crate::deliberation::parse_month_day(&t) {
        return Some(md);
    }
    let words: Vec<String> = t
        .split(|c: char| c.is_whitespace() || c == ',' || c == '.')
        .filter(|w| !w.is_empty() && *w != "of")
        .map(str::to_string)
        .collect();
    let month = words.iter().find_map(|w| {
        MONTHS.iter().position(|m| {
            let m = m.to_lowercase();
            w.len() >= 3 && m.starts_with(w.as_str())
        })
    })? as u32
        + 1;
    let day = words.iter().find_map(|w| {
        let digits: String = w.chars().take_while(|c| c.is_ascii_digit()).collect();
        let rest = &w[digits.len()..];
        (!digits.is_empty() && matches!(rest, "" | "st" | "nd" | "rd" | "th")).then(|| digits.parse::<u32>().ok()).flatten()
    })?;
    NaiveDate::from_ymd_opt(2024, month, day)?;
    Some((month, day))
}

/// The next time this day comes round, today included. 29 February is
/// kept on the 28th in a year without one.
pub fn next_occurrence(month: u32, day: u32, today: NaiveDate) -> Option<NaiveDate> {
    let on = |year: i32| NaiveDate::from_ymd_opt(year, month, day).or_else(|| NaiveDate::from_ymd_opt(year, month, day - 1));
    let this_year = on(today.year())?;
    if this_year >= today {
        Some(this_year)
    } else {
        on(today.year() + 1)
    }
}

/// What the loop says.
pub fn loop_description(kind: &str, name: &str) -> String {
    match kind {
        "anniversary" => format!("Wish {name} a happy anniversary"),
        _ => format!("Wish {name} a happy birthday"),
    }
}

/// Runs on the five-minute tick.
pub fn scan(app: &AppHandle) {
    let storage = app.state::<Storage>();
    let now = crate::jobs::now_ms();
    let today = chrono::Local::now().date_naive();
    for d in storage.known_dates() {
        let Some((month, day)) = parse_value(&d.value) else { continue };
        let Some(date) = next_occurrence(month, day, today) else { continue };
        let days = (date - today).num_days();
        if days > DAYS_AHEAD {
            continue;
        }
        let description = loop_description(&d.kind, &d.name);
        if storage.has_recent_similar_task(&description, now - ONCE_A_YEAR_MS) {
            continue;
        }
        let when = if days == 0 { "today" } else { "tomorrow" };
        let evidence = d.excerpt.clone().filter(|e| !e.trim().is_empty()).unwrap_or_else(|| d.value.clone());
        let task = storage.insert_task_at(
            &description,
            None,
            None,
            d.app_name.as_deref().unwrap_or("Smart Jelly"),
            None,
            &evidence,
            crate::tasks::end_of_day_ms(date),
            Some(&d.value),
            "high",
            Some(&format!("{}'s {} is {when}, {}. Jelly remembered it from what was said.", d.name, d.kind, d.value)),
            Some(now),
            Some(&evidence),
        );
        storage.set_task_person(&task.id, &d.person_id, &d.name, "task");
        storage.set_task_origin(&task.id, "date");
        println!("[dates] {} {} {when}: loop added", d.name, d.kind);
        crate::notify::show_task_detected(app, &description);
        let _ = app.emit("tasks-changed", ());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_ways_a_date_is_written() {
        assert_eq!(parse_value("14 October"), Some((10, 14)));
        assert_eq!(parse_value("October 14th"), Some((10, 14)));
        assert_eq!(parse_value("14 oct"), Some((10, 14)));
        assert_eq!(parse_value("the 3rd of March"), Some((3, 3)));
        assert_eq!(parse_value("2026-10-14"), Some((10, 14)));
        assert_eq!(parse_value("10-14"), Some((10, 14)));
        assert_eq!(parse_value("29 February"), Some((2, 29)));
        assert_eq!(parse_value("31 February"), None);
        assert_eq!(parse_value("14/10"), None, "day-first or month-first is a guess");
        assert_eq!(parse_value("soon"), None);
    }

    #[test]
    fn stored_form_round_trips() {
        for (m, d) in [(1, 1), (10, 14), (12, 31), (2, 29)] {
            assert_eq!(parse_value(&format_value(m, d)), Some((m, d)));
        }
    }

    #[test]
    fn next_time_the_day_comes_round() {
        let d = |y, m, dd| NaiveDate::from_ymd_opt(y, m, dd).unwrap();
        assert_eq!(next_occurrence(10, 14, d(2026, 10, 13)), Some(d(2026, 10, 14)));
        assert_eq!(next_occurrence(10, 14, d(2026, 10, 14)), Some(d(2026, 10, 14)), "today still counts");
        assert_eq!(next_occurrence(10, 14, d(2026, 10, 15)), Some(d(2027, 10, 14)));
        assert_eq!(next_occurrence(2, 29, d(2026, 1, 10)), Some(d(2026, 2, 28)), "no 29th in 2026");
        assert_eq!(next_occurrence(2, 29, d(2027, 12, 1)), Some(d(2028, 2, 29)));
    }

    #[test]
    fn the_loop_says_what_to_do() {
        assert_eq!(loop_description("birthday", "Sofia"), "Wish Sofia a happy birthday");
        assert_eq!(loop_description("anniversary", "Mum"), "Wish Mum a happy anniversary");
    }
}
