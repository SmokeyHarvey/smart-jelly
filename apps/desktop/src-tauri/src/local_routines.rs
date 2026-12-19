//! Routines, check-backs, Watching and pause for agents on this computer,
//! for the build with no account. The main app's agents have these on the
//! server (agent_do.ts, agents.ts, agent_events.ts); here a thread wakes
//! every minute and runs what is due through the agent's own chat, the way
//! a message is run (`local_agents::run_unasked`), while this computer is
//! on and Smart Jelly is open (owner, 2026-12-11: "The open app should not
//! lack with anything").
//!
//! Times are read by a small parser: they are clock words, not meaning.
//! Whether a message is news for an agent, and who its work reached, is
//! read by the model.

use std::collections::{HashMap, HashSet};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use chrono::{Datelike, Local, NaiveDate, NaiveDateTime, NaiveTime, TimeZone};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tauri::{AppHandle, Emitter, Manager};

use crate::agent_watch::{EventSettings, Followed, Follows};
use crate::agents::{AgentRoutine, AgentRoutineRuns, AgentTurn, RoutineRunRow, RoutineSkipRow};
use crate::storage::Storage;

const ROUTINES_KEY: &str = "local_routines";
const PAUSED_KEY: &str = "local_agents_paused";

fn runs_key(agent_id: &str) -> String {
    format!("local_routine_runs_{agent_id}")
}
fn skips_key(agent_id: &str) -> String {
    format!("local_routine_skips_{agent_id}")
}
fn follows_key(agent_id: &str) -> String {
    format!("local_follows_{agent_id}")
}

/// The shortest gap between two runs, as on the server.
const MIN_EVERY: i64 = 15;
const RUNS_MAX: usize = 60;
const SKIPS_MAX: usize = 40;
const PER_AGENT_MAX: usize = 20;
const FOLLOWED_MAX: usize = 200;
const MINUTE: i64 = 60_000;
/// A due run whose agent is busy is tried again this soon.
const RETRY_MS: i64 = 5 * MINUTE;
/// A routine kept waiting this long by other work skips this time.
const BUSY_GIVE_UP_MS: i64 = 2 * 60 * MINUTE;
/// A run this late was missed while the computer slept or the app was closed.
const LATE_MS: i64 = 10 * MINUTE;
/// News for an agent that stays busy this long is let go.
const EVENT_KEEP_MS: i64 = 2 * 60 * MINUTE;
/// The notch speaks at most this often for one agent; the rest wait in its chat.
const NOTIFY_PER_DAY: usize = 3;
const DAY_MS: i64 = 24 * 60 * MINUTE;
const TICK: Duration = Duration::from_secs(60);
const PEOPLE_PURPOSE: &str = "agent_people";

// ---- what the model reads ---------------------------------------------------------------

const ROUTINE_RULE: &str = crate::named_prompt!("local_routines.routine_rule", "This is one of your routines, running by itself on its schedule; the person is not in the chat. Do the work now, looking for yourself. Tell them what is new since the last run and anything that needs them. If nothing has changed since the last run, answer with only: Nothing new.");

/// A morning check's routine (watches.rs): its report is always read back,
/// so it is never "Nothing new" and always ends in its NUMBERS line.
const REPORT_RULE: &str = crate::named_prompt!("local_routines.report_rule", "This is one of your routines, running by itself on its schedule; the person is not in the chat. Do the work now, looking for yourself. Only read: never post, like, reply, follow, change, send or buy anything. Always finish as THE WORK says, with its NUMBERS line last, even when nothing changed since the last run.");

const CHECK_BACK_RULE: &str = crate::named_prompt!("local_routines.check_back_rule", "This is the check-back you set earlier; the person is not in the chat. Look for yourself first, then tell them plainly what happened, what needs them, and the one next step you suggest. When more is still to come, set the next check_back before you finish.");

const EVENT_RULE: &str = crate::named_prompt!("local_routines.event_rule", "Something just happened that bears on your own earlier work, seen on this computer. If there is ONE next thing you could do for the person now that they would very likely want (a reply to draft, a time to propose, a follow-up to prepare), do it as a draft and offer it in a line or two. Never send or post anything. If there is nothing worth doing, answer with only: Nothing to do.");

const PEOPLE_SYSTEM: &str = crate::named_prompt!("local_routines.people_system", "You read what a person's AI agent just did for them on websites. List the people, by name, that this work wrote to, messaged, invited, connected with or otherwise reached for the person. Leave out the person themselves, companies, and people it only read about or found. Respond with JSON only: {\"people\": [{\"name\": their name as shown, \"site\": the website, like linkedin.com, \"did\": one of sent, invited, connected, done}]}");

// ---- schedules ----------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(crate) enum Schedule {
    /// One look at this time (ms): a check-back.
    Once { at: i64 },
    /// Every so many minutes.
    Every { minutes: i64 },
    /// At these times of day on these days (0 Monday to 6 Sunday; none is every day).
    At { days: Vec<u8>, times: Vec<(u32, u32)> },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct Routine {
    pub id: String,
    pub agent_id: String,
    pub label: String,
    pub what: String,
    /// The schedule in the words it was set with.
    pub said: String,
    pub schedule: Schedule,
    pub enabled: bool,
    pub next_run_at: i64,
    #[serde(default)]
    pub last_run_at: Option<i64>,
    pub created_at: i64,
    /// Its agent was busy: tried again then.
    #[serde(default)]
    pub retry_at: Option<i64>,
    /// Due since then, while its agent was busy.
    #[serde(default)]
    pub due_since: Option<i64>,
    /// A morning check's (watches.rs): read only, never quiet, and each
    /// run's report goes back to its check.
    #[serde(default)]
    pub report: bool,
}

impl Routine {
    fn once(&self) -> bool {
        matches!(self.schedule, Schedule::Once { .. })
    }
}

fn re(p: &str) -> regex::Regex {
    regex::Regex::new(p).expect("a fixed pattern")
}

const NUM: &str = r"\d+(?:\.\d+)?|a couple of|couple of|a few|few|half an|half a|half|an|a|one|two|three|four|five|six|seven|eight|nine|ten|eleven|twelve|fifteen|twenty|thirty|forty-five|forty five|ninety|other";
const UNIT: &str = r"minutes|minute|mins|min|hours|hour|hrs|hr|days|day|weeks|week|h|m";
const DAYS: &str = r"\b(mondays?|mon|tuesdays?|tues|tue|wednesdays?|wed|thursdays?|thurs|thur|thu|fridays?|fri|saturdays?|sat|sundays?|sun)\b";
const MONTH: &str = r"(january|february|march|april|may|june|july|august|september|october|november|december|jan|feb|mar|apr|jun|jul|aug|sept|sep|oct|nov|dec)";

fn amount(word: &str) -> Option<f64> {
    if let Ok(n) = word.parse::<f64>() {
        return Some(n);
    }
    Some(match word {
        "a" | "an" | "one" => 1.0,
        "two" | "couple of" | "a couple of" | "other" => 2.0,
        "three" | "few" | "a few" => 3.0,
        "four" => 4.0,
        "five" => 5.0,
        "six" => 6.0,
        "seven" => 7.0,
        "eight" => 8.0,
        "nine" => 9.0,
        "ten" => 10.0,
        "eleven" => 11.0,
        "twelve" => 12.0,
        "fifteen" => 15.0,
        "twenty" => 20.0,
        "thirty" => 30.0,
        "forty-five" | "forty five" => 45.0,
        "ninety" => 90.0,
        "half" | "half a" | "half an" => 0.5,
        _ => return None,
    })
}

fn unit_minutes(unit: &str) -> Option<f64> {
    Some(match unit.chars().next()? {
        'm' => 1.0,
        'h' => 60.0,
        'd' => 1440.0,
        'w' => 10080.0,
        _ => return None,
    })
}

/// Lower case, "p.m." as "pm", "9.30" as "9:30", punctuation as spaces.
fn norm(text: &str) -> String {
    let mut s = text.to_lowercase();
    for (a, b) in [("a.m.", "am"), ("p.m.", "pm"), ("o'clock", ""), ("o\u{2019}clock", ""), ("tmrw", "tomorrow"), ("everyday", "every day"), ("week days", "weekdays"), ("week ends", "weekends")] {
        s = s.replace(a, b);
    }
    let s = re(r"(\d{1,2})\.(\d{2})\b").replace_all(&s, "$1:$2").into_owned();
    let s: String = s.chars().map(|c| if c.is_alphanumeric() || c == ':' || c == '-' { c } else { ' ' }).collect();
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn day_index(word: &str) -> Option<u8> {
    Some(match word.get(..2)? {
        "mo" => 0,
        "tu" => 1,
        "we" => 2,
        "th" => 3,
        "fr" => 4,
        "sa" => 5,
        "su" => 6,
        _ => return None,
    })
}

/// The days a phrase names, Monday first: by name, weekdays, weekends.
fn days_in(s: &str) -> Vec<u8> {
    let mut out: Vec<u8> = re(DAYS).captures_iter(s).filter_map(|c| day_index(&c[1])).collect();
    if re(r"\bweekdays?\b").is_match(s) {
        out.extend(0..5);
    }
    if re(r"\bweekends?\b").is_match(s) {
        out.extend([5, 6]);
    }
    out.sort();
    out.dedup();
    out
}

/// An hour and minute read as said: "5" alone is taken as 5 pm unless the
/// phrase says morning, as people book in the day.
fn clock(h: u32, m: u32, ampm: Option<&str>, bare: bool, pm_hint: bool, am_hint: bool) -> Option<(u32, u32)> {
    if m > 59 {
        return None;
    }
    let h = match ampm {
        Some("pm") if (1..=12).contains(&h) => {
            if h == 12 { 12 } else { h + 12 }
        }
        Some("am") if (1..=12).contains(&h) => {
            if h == 12 { 0 } else { h }
        }
        Some(_) => return None,
        None if h > 23 => return None,
        None if bare && (1..12).contains(&h) && (pm_hint || (!am_hint && h <= 6)) => h + 12,
        None => h,
    };
    Some((h, m))
}

type Found = Vec<(usize, usize, (u32, u32))>;

fn free(found: &Found, a: usize, b: usize) -> bool {
    !found.iter().any(|(x, y, _)| a < *y && *x < b)
}

/// Times of day in a phrase, in the order said.
fn times_in(s: &str) -> Vec<(u32, u32)> {
    let pm_hint = re(r"\b(afternoon|evening|night|tonight|nightly)\b").is_match(s);
    let am_hint = re(r"\bmorning\b").is_match(s);
    let mut found: Found = Vec::new();
    for c in re(r"\b(\d{1,2}):(\d{2})(?:\s*(am|pm))?\b").captures_iter(s) {
        let m = c.get(0).expect("whole match");
        let bare = c.get(3).is_none() && !c[1].starts_with('0');
        if let Some(t) = clock(c[1].parse().unwrap_or(99), c[2].parse().unwrap_or(99), c.get(3).map(|x| x.as_str()), bare, pm_hint, am_hint) {
            found.push((m.start(), m.end(), t));
        }
    }
    for c in re(r"\b(\d{1,2})\s*(am|pm)\b").captures_iter(s) {
        let m = c.get(0).expect("whole match");
        if free(&found, m.start(), m.end()) {
            if let Some(t) = clock(c[1].parse().unwrap_or(99), 0, Some(&c[2]), false, pm_hint, am_hint) {
                found.push((m.start(), m.end(), t));
            }
        }
    }
    // "at 9", "and 5", but not "and 30 minutes" or "the 12th".
    let unit_after = re(&format!(r"^\s*(?:{UNIT}|st|nd|rd|th)\b"));
    for c in re(r"\b(?:at|and|or|by|around)\s+(\d{1,2})\b").captures_iter(s) {
        let m = c.get(1).expect("the hour");
        if !free(&found, m.start(), m.end()) || unit_after.is_match(&s[m.end()..]) {
            continue;
        }
        if let Some(t) = clock(m.as_str().parse().unwrap_or(99), 0, None, true, pm_hint, am_hint) {
            found.push((m.start(), m.end(), t));
        }
    }
    for (p, t) in [(r"\b(noon|midday|lunchtime|lunch)\b", (12, 0)), (r"\bmidnight\b", (0, 0)), (r"\b(end of the day|end of day|eod)\b", (17, 0))] {
        for m in re(p).find_iter(s) {
            if free(&found, m.start(), m.end()) {
                found.push((m.start(), m.end(), t));
            }
        }
    }
    // A part of the day stands for a time only when no time is said.
    if found.is_empty() {
        for (p, t) in [(r"\bmorning\b", (9, 0)), (r"\bafternoon\b", (14, 0)), (r"\bevening\b", (18, 0)), (r"\b(tonight|night|nightly)\b", (20, 0))] {
            if let Some(m) = re(p).find(s) {
                found.push((m.start(), m.end(), t));
            }
        }
    }
    found.sort_by_key(|f| f.0);
    let mut out: Vec<(u32, u32)> = Vec::new();
    for (_, _, t) in found {
        if !out.contains(&t) {
            out.push(t);
        }
    }
    out
}

fn recurring(s: &str) -> bool {
    re(r"\b(every|each|daily|hourly|weekly|nightly|weekdays|weekends|mondays|tuesdays|wednesdays|thursdays|fridays|saturdays|sundays)\b|\b(once|twice) a (day|week)\b|\bper (day|week)\b").is_match(s)
}

/// A schedule that repeats: "every weekday at 9", "each Friday at 5 pm",
/// "every 2 hours", "every morning". None when it does not repeat or
/// cannot be read.
pub(crate) fn parse_routine(text: &str, now: NaiveDateTime) -> Option<Schedule> {
    let s = norm(text);
    if !recurring(&s) {
        return None;
    }
    if re(r"\bhourly\b").is_match(&s) {
        return Some(Schedule::Every { minutes: 60 });
    }
    if re(r"\b(?:every|each) half (?:an )?hour\b").is_match(&s) {
        return Some(Schedule::Every { minutes: 30 });
    }
    if let Some(c) = re(&format!(r"\b(?:every|each)\s+(?:({NUM})\s*)?({UNIT})\b")).captures(&s) {
        let n = match c.get(1) {
            Some(m) => amount(m.as_str())?,
            None => 1.0,
        };
        let per = unit_minutes(&c[2])?;
        // Every day or every week is a time of day, below.
        if !((per == 1440.0 || per == 10080.0) && n == 1.0) {
            let minutes = (n * per).round() as i64;
            return (minutes > 0).then_some(Schedule::Every { minutes: minutes.max(MIN_EVERY) });
        }
    }
    let mut days = days_in(&s);
    let weekly = re(r"\b(weekly|every week|each week|once a week|per week)\b").is_match(&s);
    if days.is_empty() && weekly {
        days = vec![now.weekday().num_days_from_monday() as u8];
    }
    let daily = re(r"\b(daily|every day|each day|once a day|twice a day|per day|nightly|(?:every|each) (?:morning|afternoon|evening|night))\b").is_match(&s);
    let said_times = times_in(&s);
    if days.is_empty() && !daily && !weekly && said_times.is_empty() {
        return None;
    }
    let times = if !said_times.is_empty() {
        said_times
    } else if re(r"\btwice a day\b").is_match(&s) {
        vec![(9, 0), (17, 0)]
    } else {
        vec![(9, 0)]
    };
    if days.len() == 7 {
        days.clear();
    }
    Some(Schedule::At { days, times })
}

/// One time later: "tomorrow at 9", "in 2 hours", "Monday", "at 5 pm",
/// "12 Dec at 10", or a full date and time. None when it repeats, has
/// passed, or cannot be read.
pub(crate) fn parse_once(text: &str, now: NaiveDateTime) -> Option<NaiveDateTime> {
    let raw = text.trim();
    if let Ok(d) = chrono::DateTime::parse_from_rfc3339(raw) {
        let at = d.with_timezone(&Local).naive_local();
        return (at > now).then_some(at);
    }
    for f in ["%Y-%m-%dT%H:%M:%S", "%Y-%m-%dT%H:%M", "%Y-%m-%d %H:%M"] {
        if let Ok(at) = NaiveDateTime::parse_from_str(raw, f) {
            return (at > now).then_some(at);
        }
    }
    let s = norm(raw);
    if s.is_empty() || recurring(&s) {
        return None;
    }
    let times = times_in(&s);
    // "in 2 hours", "in half an hour", "in 3 days at 10"
    if let Some(c) = re(&format!(r"\bin\s+({NUM})\s*({UNIT})\b")).captures(&s) {
        let mut minutes = amount(&c[1])? * unit_minutes(&c[2])?;
        let end = c.get(0).expect("whole match").end();
        if let Some(c2) = re(&format!(r"^\s*and\s+({NUM})\s*({UNIT})\b")).captures(&s[end..]) {
            minutes += amount(&c2[1]).unwrap_or(0.0) * unit_minutes(&c2[2]).unwrap_or(0.0);
        }
        if minutes <= 0.0 {
            return None;
        }
        let at = now + chrono::Duration::seconds((minutes * 60.0).round() as i64);
        if minutes >= 1440.0 {
            if let Some(&(h, m)) = times.first() {
                return Some(at.date().and_time(NaiveTime::from_hms_opt(h, m, 0)?));
            }
        }
        return Some(at);
    }
    let today = now.date();
    let mut date: Option<NaiveDate> = None;
    // A weekday named on that same day means next week once its time has passed.
    let mut roll_week = false;
    if re(r"\bday after tomorrow\b").is_match(&s) {
        date = Some(today + chrono::Duration::days(2));
    } else if re(r"\btomorrow\b").is_match(&s) {
        date = Some(today + chrono::Duration::days(1));
    } else if re(r"\b(today|tonight|this morning|this afternoon|this evening|end of the day|end of day|eod)\b").is_match(&s) {
        date = Some(today);
    } else if re(r"\bnext week\b").is_match(&s) {
        let wd = today.weekday().num_days_from_monday() as i64;
        date = Some(today + chrono::Duration::days(7 - wd));
    } else if let Some(&d) = days_in(&s).first().filter(|_| re(DAYS).is_match(&s)) {
        let wd = today.weekday().num_days_from_monday() as i64;
        let mut ahead = (d as i64 + 7 - wd) % 7;
        if ahead == 0 && re(&format!(r"\bnext\s+{DAYS}")).is_match(&s) {
            ahead = 7;
        }
        roll_week = ahead == 0;
        date = Some(today + chrono::Duration::days(ahead));
    } else if let Some(d) = month_day(&s, today) {
        date = Some(d);
    }
    let at = |d: NaiveDate, (h, m): (u32, u32)| NaiveTime::from_hms_opt(h, m, 0).map(|t| d.and_time(t));
    match (date, times.first().copied()) {
        (None, None) => None,
        (None, Some(t)) => {
            let first = at(today, t)?;
            Some(if first > now { first } else { first + chrono::Duration::days(1) })
        }
        (Some(d), t) => {
            let first = at(d, t.unwrap_or((9, 0)))?;
            if first > now {
                Some(first)
            } else if roll_week {
                Some(first + chrono::Duration::days(7))
            } else {
                None
            }
        }
    }
}

/// "12 December", "Dec 12th", "2026-12-12": this year, or next once passed.
fn month_day(s: &str, today: NaiveDate) -> Option<NaiveDate> {
    if let Some(c) = re(r"\b(\d{4})-(\d{2})-(\d{2})\b").captures(s) {
        return NaiveDate::from_ymd_opt(c[1].parse().ok()?, c[2].parse().ok()?, c[3].parse().ok()?);
    }
    let (day, month) = if let Some(c) = re(&format!(r"\b(\d{{1,2}})(?:st|nd|rd|th)?\s+(?:of\s+)?{MONTH}\b")).captures(s) {
        (c[1].parse::<u32>().ok()?, c[2].to_string())
    } else if let Some(c) = re(&format!(r"\b{MONTH}\s+(\d{{1,2}})(?:st|nd|rd|th)?\b")).captures(s) {
        (c[2].parse::<u32>().ok()?, c[1].to_string())
    } else {
        return None;
    };
    let months = ["jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec"];
    let m = months.iter().position(|p| month.starts_with(p))? as u32 + 1;
    let this = NaiveDate::from_ymd_opt(today.year(), m, day)?;
    if this >= today {
        Some(this)
    } else {
        NaiveDate::from_ymd_opt(today.year() + 1, m, day)
    }
}

/// The first time after `now` that the days and times allow.
pub(crate) fn next_at(days: &[u8], times: &[(u32, u32)], now: NaiveDateTime) -> NaiveDateTime {
    let mut ts = times.to_vec();
    ts.sort();
    for ahead in 0..=7 {
        let date = now.date() + chrono::Duration::days(ahead);
        if !days.is_empty() && !days.contains(&(date.weekday().num_days_from_monday() as u8)) {
            continue;
        }
        for &(h, m) in &ts {
            if let Some(t) = NaiveTime::from_hms_opt(h, m, 0) {
                let at = date.and_time(t);
                if at > now {
                    return at;
                }
            }
        }
    }
    now + chrono::Duration::days(1)
}

fn next_run(s: &Schedule, now: i64, now_local: NaiveDateTime) -> i64 {
    match s {
        Schedule::Once { at } => *at,
        Schedule::Every { minutes } => now + (*minutes).max(MIN_EVERY) * MINUTE,
        Schedule::At { days, times } => to_ms(next_at(days, times, now_local)),
    }
}

// ---- clock words ------------------------------------------------------------------------------

pub(crate) fn to_ms(n: NaiveDateTime) -> i64 {
    // A time a clock change skips is taken an hour later.
    Local
        .from_local_datetime(&n)
        .earliest()
        .or_else(|| Local.from_local_datetime(&(n + chrono::Duration::hours(1))).earliest())
        .map(|d| d.timestamp_millis())
        .unwrap_or_else(|| n.and_utc().timestamp_millis())
}

fn from_ms(ms: i64) -> NaiveDateTime {
    Local.timestamp_millis_opt(ms).single().map(|d| d.naive_local()).unwrap_or_default()
}

fn iso(ms: i64) -> String {
    chrono::DateTime::from_timestamp_millis(ms).map(|d| d.to_rfc3339()).unwrap_or_default()
}

fn now_ms() -> i64 {
    crate::jobs::now_ms()
}

fn hhmm((h, m): (u32, u32)) -> String {
    format!("{h:02}:{m:02}")
}

/// "9:00 AM", "5:30 PM".
fn clock12((h, m): (u32, u32)) -> String {
    let (hh, half) = match h {
        0 => (12, "AM"),
        1..=11 => (h, "AM"),
        12 => (12, "PM"),
        _ => (h - 12, "PM"),
    };
    format!("{hh}:{m:02} {half}")
}

const DAY_NAMES: [&str; 7] = ["Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday", "Sunday"];

fn days_words(days: &[u8]) -> String {
    match days {
        [] => "daily".into(),
        [0, 1, 2, 3, 4] => "every weekday".into(),
        [5, 6] => "weekends".into(),
        [d] => format!("every {}", DAY_NAMES[*d as usize % 7]),
        _ => {
            let names: Vec<&str> = days.iter().map(|d| DAY_NAMES[*d as usize % 7]).collect();
            format!("every {} and {}", names[..names.len() - 1].join(", "), names[names.len() - 1])
        }
    }
}

fn every_minutes_words(m: i64) -> String {
    if m > 0 && m % 1440 == 0 {
        return if m == 1440 { "every day".into() } else { format!("every {} days", m / 1440) };
    }
    if m > 0 && m % 60 == 0 {
        return if m == 60 { "every hour".into() } else { format!("every {} hours", m / 60) };
    }
    format!("every {m} minutes")
}

/// The schedule as the panel reads it ("daily at 09:00", "every 2 hours";
/// the panel shows each time in the person's own clock).
fn every_text(s: &Schedule) -> String {
    match s {
        Schedule::Once { .. } => "once".into(),
        Schedule::Every { minutes } => every_minutes_words(*minutes),
        Schedule::At { days, times } => format!("{} at {}", days_words(days), times.iter().map(|t| hhmm(*t)).collect::<Vec<_>>().join(" and ")),
    }
}

/// The same for a sentence: "every weekday at 9:00 AM".
fn every_words(s: &Schedule) -> String {
    match s {
        Schedule::At { days, times } => {
            let d = if days.is_empty() { "every day".to_string() } else { days_words(days) };
            format!("{d} at {}", times.iter().map(|t| clock12(*t)).collect::<Vec<_>>().join(" and "))
        }
        other => every_text(other),
    }
}

/// "today at 9:00 AM", "tomorrow at 5:00 PM", "Mon 14 Dec at 9:00 AM".
fn when_words(at: NaiveDateTime, now: NaiveDateTime) -> String {
    use chrono::Timelike;
    let t = clock12((at.hour(), at.minute()));
    match (at.date() - now.date()).num_days() {
        0 => format!("today at {t}"),
        1 => format!("tomorrow at {t}"),
        _ => format!("{} at {t}", at.format("%a %-d %b")),
    }
}

/// The work's name: its first sentence, cut at a word.
fn label_of(what: &str) -> String {
    let first = what.trim().lines().next().unwrap_or("").trim();
    let first = [". ", "? ", "! ", "; "].iter().filter_map(|p| first.find(p)).min().map(|i| &first[..i]).unwrap_or(first);
    let mut out = String::new();
    for w in first.split_whitespace() {
        if out.chars().count() + w.chars().count() + 1 > 60 {
            break;
        }
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(w);
    }
    if out.is_empty() {
        out = first.chars().take(60).collect();
    }
    let out = out.trim_end_matches(['.', ',', ':', ';', '!', '?']).to_string();
    let mut c = out.chars();
    match c.next() {
        Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
        None => "Routine".into(),
    }
}

// ---- the store ------------------------------------------------------------------------------

/// One change at a time: each reads, changes and writes the whole list.
static EDIT: Mutex<()> = Mutex::new(());

fn lock() -> std::sync::MutexGuard<'static, ()> {
    EDIT.lock().unwrap_or_else(|e| e.into_inner())
}

fn read(storage: &Storage) -> Vec<Routine> {
    serde_json::from_str(&storage.get_string_setting(ROUTINES_KEY, "[]")).unwrap_or_default()
}

fn write(storage: &Storage, all: &[Routine]) {
    storage.set_string_setting(ROUTINES_KEY, &serde_json::to_string(all).unwrap_or_else(|_| "[]".into()));
}

/// One agent's routines and check-backs: routines first, as set, then
/// check-backs by time.
pub(crate) fn of_agent(storage: &Storage, agent_id: &str) -> Vec<Routine> {
    let mut mine: Vec<Routine> = read(storage).into_iter().filter(|r| r.agent_id == agent_id).collect();
    mine.sort_by_key(|r| (r.once(), if r.once() { r.next_run_at } else { r.created_at }));
    mine
}

/// A routine, set by the agent's tool. The same name again changes it.
fn set_routine(storage: &Storage, agent_id: &str, what: &str, said: &str, now: i64, now_local: NaiveDateTime) -> Result<Routine, String> {
    if what.trim().is_empty() {
        return Err("Say what the routine does each time.".into());
    }
    let Some(schedule) = parse_routine(said, now_local) else {
        return Err(format!("Could not read \"{}\" as a schedule that repeats. Say it like: every weekday at 9, each Friday at 5 pm, every 2 hours. For one time later, use check_back.", said.trim()));
    };
    let label = label_of(what);
    let _one = lock();
    let mut all = read(storage);
    let next_run_at = next_run(&schedule, now, now_local);
    let r = match all.iter_mut().find(|r| r.agent_id == agent_id && !r.once() && r.label.eq_ignore_ascii_case(&label)) {
        Some(r) => {
            r.what = what.trim().to_string();
            r.said = said.trim().to_string();
            r.schedule = schedule;
            r.enabled = true;
            r.next_run_at = next_run_at;
            r.retry_at = None;
            r.due_since = None;
            r.clone()
        }
        None => {
            if all.iter().filter(|r| r.agent_id == agent_id && !r.once()).count() >= PER_AGENT_MAX {
                return Err(format!("This agent has {PER_AGENT_MAX} routines already. Ask the person to delete one in your Details first."));
            }
            let r = Routine { id: uuid::Uuid::new_v4().to_string(), agent_id: agent_id.to_string(), label, what: what.trim().to_string(), said: said.trim().to_string(), schedule, enabled: true, next_run_at, last_run_at: None, created_at: now, retry_at: None, due_since: None, report: false };
            all.push(r.clone());
            r
        }
    };
    write(storage, &all);
    Ok(r)
}

/// A check-back, set by the agent's tool: one look, then it is gone.
fn set_check_back(storage: &Storage, agent_id: &str, what: &str, when: &str, now: i64, now_local: NaiveDateTime) -> Result<Routine, String> {
    if what.trim().is_empty() {
        return Err("Say what to look at then.".into());
    }
    let Some(at) = parse_once(when, now_local) else {
        if recurring(&norm(when)) {
            return Err(format!("\"{}\" repeats. For work on a schedule, use routine.", when.trim()));
        }
        return Err(format!("Could not read \"{}\" as a time to come. Say it like: tomorrow at 9, in 2 hours, Monday at 3 pm.", when.trim()));
    };
    let _one = lock();
    let mut all = read(storage);
    if all.iter().filter(|r| r.agent_id == agent_id && r.once()).count() >= PER_AGENT_MAX {
        return Err(format!("This agent has {PER_AGENT_MAX} check-backs waiting already."));
    }
    let at_ms = to_ms(at);
    let r = Routine { id: uuid::Uuid::new_v4().to_string(), agent_id: agent_id.to_string(), label: format!("Check back: {}", label_of(what)), what: what.trim().to_string(), said: when.trim().to_string(), schedule: Schedule::Once { at: at_ms }, enabled: true, next_run_at: at_ms, last_run_at: None, created_at: now, retry_at: None, due_since: None, report: false };
    all.push(r.clone());
    write(storage, &all);
    Ok(r)
}

/// A morning check's routine (watches.rs), every day at `at`. `first_now`:
/// its first run is due at once, so the next brief has a number to compare
/// with; the minute thread runs it when its agent is free. Its id.
#[allow(clippy::too_many_arguments)]
pub(crate) fn add_report(storage: &Storage, agent_id: &str, label: &str, what: &str, at: (u32, u32), first_now: bool, now: i64, now_local: NaiveDateTime) -> Result<String, String> {
    if what.trim().is_empty() || at.0 > 23 || at.1 > 59 {
        return Err("Say what the check reads, and when.".into());
    }
    let schedule = Schedule::At { days: Vec::new(), times: vec![at] };
    let _one = lock();
    let mut all = read(storage);
    if all.iter().filter(|r| r.agent_id == agent_id && !r.once()).count() >= PER_AGENT_MAX {
        return Err(format!("This agent has {PER_AGENT_MAX} routines already."));
    }
    let next_run_at = if first_now { now } else { next_run(&schedule, now, now_local) };
    let label: String = if label.trim().is_empty() { label_of(what) } else { label.trim().chars().take(60).collect() };
    let r = Routine { id: uuid::Uuid::new_v4().to_string(), agent_id: agent_id.to_string(), label, what: what.trim().to_string(), said: format!("every day at {}", hhmm(at)), schedule, enabled: true, next_run_at, last_run_at: None, created_at: now, retry_at: None, due_since: None, report: true };
    all.push(r.clone());
    write(storage, &all);
    Ok(r.id)
}

/// On or off. Back on, it runs at its next time from now, not at every
/// time it missed.
pub(crate) fn set_enabled(storage: &Storage, agent_id: &str, routine_id: &str, on: bool, now: i64, now_local: NaiveDateTime) -> Result<(), String> {
    let _one = lock();
    let mut all = read(storage);
    let r = all.iter_mut().find(|r| r.id == routine_id && r.agent_id == agent_id).ok_or(GONE)?;
    if on && !r.enabled {
        r.next_run_at = if r.once() { r.next_run_at.max(now) } else { next_run(&r.schedule, now, now_local) };
        r.retry_at = None;
        r.due_since = None;
    }
    r.enabled = on;
    write(storage, &all);
    Ok(())
}

/// The same from the panel, at this moment.
pub(crate) fn set_enabled_now(storage: &Storage, agent_id: &str, routine_id: &str, on: bool) -> Result<(), String> {
    set_enabled(storage, agent_id, routine_id, on, now_ms(), Local::now().naive_local())
}

pub(crate) fn delete(storage: &Storage, agent_id: &str, routine_id: &str) -> Result<(), String> {
    let _one = lock();
    let mut all = read(storage);
    let before = all.len();
    all.retain(|r| !(r.id == routine_id && r.agent_id == agent_id));
    if all.len() == before {
        return Err(GONE.into());
    }
    write(storage, &all);
    Ok(())
}

const GONE: &str = "That routine is gone.";

fn push_capped<T: Serialize + for<'de> Deserialize<'de>>(storage: &Storage, key: &str, row: T, max: usize) {
    let mut all: Vec<T> = serde_json::from_str(&storage.get_string_setting(key, "[]")).unwrap_or_default();
    all.push(row);
    let start = all.len().saturating_sub(max);
    storage.set_string_setting(key, &serde_json::to_string(&all[start..]).unwrap_or_else(|_| "[]".into()));
}

fn record_run(storage: &Storage, agent_id: &str, row: RoutineRunRow) {
    let _one = lock();
    push_capped(storage, &runs_key(agent_id), row, RUNS_MAX);
}

fn record_skip(storage: &Storage, agent_id: &str, row: RoutineSkipRow) {
    let _one = lock();
    push_capped(storage, &skips_key(agent_id), row, SKIPS_MAX);
}

fn last_run(storage: &Storage, agent_id: &str, routine_id: &str) -> Option<RoutineRunRow> {
    let all: Vec<RoutineRunRow> = serde_json::from_str(&storage.get_string_setting(&runs_key(agent_id), "[]")).unwrap_or_default();
    all.into_iter().rev().find(|r| r.routine_id == routine_id)
}

// ---- what the panel reads --------------------------------------------------------------------

/// Details › Routines, as the hosted panel reads it (`agents::agent_routines`).
pub(crate) fn list_view(storage: &Storage, agent_id: &str) -> Vec<AgentRoutine> {
    of_agent(storage, agent_id)
        .into_iter()
        .map(|r| AgentRoutine { every: every_text(&r.schedule), may: r.report.then(|| "read".to_string()), id: r.id, label: r.label, goal: r.what, enabled: r.enabled, next_run_at: iso(r.next_run_at), last_run_at: r.last_run_at.map(iso), mac_only: false })
        .collect()
}

/// Its routines' runs and skipped runs, newest first.
pub(crate) fn runs_view(storage: &Storage, agent_id: &str) -> AgentRoutineRuns {
    let mut runs: Vec<RoutineRunRow> = serde_json::from_str(&storage.get_string_setting(&runs_key(agent_id), "[]")).unwrap_or_default();
    let mut skipped: Vec<RoutineSkipRow> = serde_json::from_str(&storage.get_string_setting(&skips_key(agent_id), "[]")).unwrap_or_default();
    runs.reverse();
    skipped.reverse();
    AgentRoutineRuns { runs, skipped, waiting_for_mac: Vec::new() }
}

/// For the start of every run: what it already set, so it does not set it
/// twice. Empty when there is none.
pub(crate) fn for_prompt(storage: &Storage, agent_id: &str) -> String {
    prompt_lines(storage, agent_id, from_ms(now_ms()))
}

fn prompt_lines(storage: &Storage, agent_id: &str, now: NaiveDateTime) -> String {
    let mine = of_agent(storage, agent_id);
    if mine.is_empty() {
        return String::new();
    }
    let lines: Vec<String> = mine
        .iter()
        .map(|r| {
            let next = when_words(from_ms(r.next_run_at), now);
            if r.once() {
                format!("- Check back {next}: {}", r.what.chars().take(200).collect::<String>())
            } else {
                format!("- \"{}\": {}, next {next}{}", r.label, every_words(&r.schedule), if r.enabled { "" } else { " (turned off by the person)" })
            }
        })
        .collect();
    format!("YOUR ROUTINES AND CHECK-BACKS (they run by themselves while this computer is on and Smart Jelly is open; the person turns them off or deletes them in your Details):\n{}", lines.join("\n"))
}

// ---- the agent's tools ------------------------------------------------------------------------

fn arg(args: &Value, k: &str, max: usize) -> String {
    args.get(k).and_then(|v| v.as_str()).map(|v| v.trim().chars().take(max).collect()).unwrap_or_default()
}

/// The agent's check_back and routine tools (agent_tools.rs).
pub(crate) fn tool(app: &AppHandle, agent_id: &str, tool: &str, args: &Value) -> Value {
    let storage = app.state::<Storage>();
    let (now, now_local) = (now_ms(), Local::now().naive_local());
    let once = tool == crate::agent_tools::CHECK_BACK;
    let made = if once {
        set_check_back(&storage, agent_id, &arg(args, "what", 2_000), &arg(args, "when", 200), now, now_local)
    } else {
        set_routine(&storage, agent_id, &arg(args, "what", 4_000), &arg(args, "schedule", 200), now, now_local)
    };
    let r = match made {
        Ok(r) => r,
        Err(e) => return json!({ "ok": false, "error": e }),
    };
    let next = when_words(from_ms(r.next_run_at), now_local);
    // The chat shows what was set, as the main app's agents show it.
    let (line, card) = if once {
        (format!("I'll check back {next}."), json!({ "kind": "routine", "id": r.id, "label": r.label, "every": "once", "next": next, "state": "set" }))
    } else {
        (format!("Routine set: {}, {}. First run {next}.", r.label, every_words(&r.schedule)), json!({ "kind": "routine", "id": r.id, "label": r.label, "every": every_words(&r.schedule), "next": next, "state": "set" }))
    };
    let t = AgentTurn { id: uuid::Uuid::new_v4().to_string(), role: "agent".into(), text: line, chips: None, card: Some(card), image: None, step: None, mark: None, ack: None, at: chrono::Utc::now().to_rfc3339() };
    crate::agents::merge_turns(&storage, agent_id, vec![t]);
    let _ = app.emit("agent-turns-changed", agent_id);
    let text = if once {
        format!("Check-back set for {next}: {}. Tell the person when you will be back.", r.what.chars().take(200).collect::<String>())
    } else {
        format!("Routine \"{}\" set: {}, first run {next}. It runs while this computer is on and Smart Jelly is open, and the person can turn it off in your Details. Tell the person what you set and when it first runs.", r.label, every_words(&r.schedule))
    };
    json!({ "ok": true, "text": text })
}

// ---- the scheduler ----------------------------------------------------------------------------

/// A due routine to run now.
pub(crate) struct Start {
    pub routine: Routine,
    /// Due a while ago: the computer slept or Smart Jelly was closed.
    pub late: bool,
}

/// A skipped run, for its agent.
type Skipped = (String, RoutineSkipRow);

/// What is due now, and what was skipped. Routines move on to their next
/// time from now, so a computer that slept through several runs runs each
/// routine once, not once per missed time. One run per agent at a time:
/// one whose agent is busy is tried again shortly; a check-back of a
/// paused agent waits for it, a routine of one is skipped. Pure.
pub(crate) fn plan_tick(all: &mut Vec<Routine>, now: i64, now_local: NaiveDateTime, busy: &dyn Fn(&str) -> bool, paused: &dyn Fn(&str) -> bool) -> (Vec<Start>, Vec<Skipped>) {
    let mut starts = Vec::new();
    let mut skips = Vec::new();
    let mut taken: HashSet<String> = HashSet::new();
    let mut gone: HashSet<String> = HashSet::new();
    let mut order: Vec<usize> = (0..all.len()).collect();
    order.sort_by_key(|&i| all[i].next_run_at);
    let advance = |r: &mut Routine| {
        r.next_run_at = next_run(&r.schedule, now, now_local);
        r.retry_at = None;
        r.due_since = None;
    };
    let skip = |r: &Routine, why: &str| (r.agent_id.clone(), RoutineSkipRow { routine_id: r.id.clone(), at: iso(now), why: why.into() });
    for i in order {
        let r = &mut all[i];
        if !r.enabled || r.next_run_at > now || r.retry_at.is_some_and(|t| t > now) {
            continue;
        }
        if paused(&r.agent_id) {
            if !r.once() {
                skips.push(skip(r, "paused"));
                advance(r);
            }
            continue;
        }
        if busy(&r.agent_id) || taken.contains(&r.agent_id) {
            let since = *r.due_since.get_or_insert(now);
            if !r.once() && now - since >= BUSY_GIVE_UP_MS {
                skips.push(skip(r, "busy"));
                advance(r);
            } else {
                r.retry_at = Some(now + RETRY_MS);
            }
            continue;
        }
        taken.insert(r.agent_id.clone());
        let late = now - r.next_run_at > LATE_MS;
        if r.once() {
            gone.insert(r.id.clone());
        } else {
            r.last_run_at = Some(now);
        }
        let snapshot = r.clone();
        if !r.once() {
            advance(r);
        }
        starts.push(Start { routine: snapshot, late });
    }
    all.retain(|r| !gone.contains(&r.id));
    (starts, skips)
}

static APP: OnceLock<AppHandle> = OnceLock::new();

/// Routines brought over from Smart Jelly (bring_over.rs keeps them as the
/// server gave them) become this computer's, with the same ids, so a second
/// copy adds none twice. The list is emptied once they are taken.
pub(crate) fn adopt_carried(storage: &Storage, now: i64, now_local: NaiveDateTime) -> usize {
    let carried: Vec<Value> = serde_json::from_str(&storage.get_string_setting(CARRIED_KEY, "[]")).unwrap_or_default();
    if carried.is_empty() {
        return 0;
    }
    let _one = lock();
    let mut all = read(storage);
    let mut n = 0;
    for r in &carried {
        let str_of = |k: &str| r.get(k).and_then(|v| v.as_str()).map(str::trim).unwrap_or("").to_string();
        let (id, agent_id, goal) = (str_of("id"), str_of("agent_id"), str_of("goal"));
        if id.is_empty() || agent_id.is_empty() || goal.is_empty() || all.iter().any(|x| x.id == id) {
            continue;
        }
        let daily = str_of("daily_at");
        let minutes = r.get("every_minutes").and_then(|v| v.as_i64()).unwrap_or(0);
        let hm = daily.split_once(':').and_then(|(h, m)| Some((h.trim().parse::<u32>().ok()?, m.trim().get(..2).unwrap_or(m).parse::<u32>().ok()?))).filter(|(h, m)| *h < 24 && *m < 60);
        let (schedule, said, next) = match hm {
            Some((h, m)) => (Schedule::At { days: Vec::new(), times: vec![(h, m)] }, format!("every day at {h:02}:{m:02}"), to_ms(next_at(&[], &[(h, m)], now_local))),
            None if minutes >= 15 => (Schedule::Every { minutes }, format!("every {minutes} minutes"), now + minutes * 60_000),
            None => continue,
        };
        let label = { let l = str_of("label"); if l.is_empty() { goal.chars().take(60).collect() } else { l } };
        all.push(Routine { id, agent_id, label, what: goal, said, schedule, enabled: r.get("enabled").and_then(|v| v.as_bool()).unwrap_or(true), next_run_at: next, last_run_at: None, created_at: now, retry_at: None, due_since: None, report: false });
        n += 1;
    }
    write(storage, &all);
    storage.set_string_setting(CARRIED_KEY, "[]");
    n
}

/// Where bring_over.rs leaves the routines it read from the server.
const CARRIED_KEY: &str = "carried_routines";

/// At launch: the minute thread. It does anything only in the build with
/// no account; the main app's routines run on the server.
pub(crate) fn start(app: &AppHandle) {
    let _ = APP.set(app.clone());
    let app = app.clone();
    let _ = std::thread::Builder::new().name("local-routines".into()).spawn(move || {
        // Let the window come up first.
        std::thread::sleep(Duration::from_secs(20));
        if crate::own_ai::server_off() {
            let storage = app.state::<Storage>();
            let n = adopt_carried(&storage, now_ms(), chrono::Local::now().naive_local());
            if n > 0 {
                println!("[local-routines] took over {n} routine(s) brought from Smart Jelly");
            }
            crate::local_library::adopt_carried(&storage);
        }
        loop {
            if crate::own_ai::server_off() {
                // A panic here must not end the routines for the session.
                if std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| tick(&app))).is_err() {
                    println!("[local-routines] a tick failed; trying again next minute");
                }
            }
            std::thread::sleep(TICK);
        }
    });
}

fn tick(app: &AppHandle) {
    let storage = app.state::<Storage>();
    crate::agent_watch::refresh(app);
    let (now, now_local) = (now_ms(), Local::now().naive_local());
    let agents: HashSet<String> = crate::local_agents::kept(&storage).into_iter().map(|a| a.id).collect();
    let paused = paused(&storage);
    let starts = {
        let _one = lock();
        let mut all = read(&storage);
        let before = all.clone();
        // An agent forgotten takes its routines with it.
        all.retain(|r| agents.contains(&r.agent_id));
        let (starts, skips) = plan_tick(&mut all, now, now_local, &crate::local_agents::is_running, &|id| paused.contains(id));
        if all != before {
            write(&storage, &all);
        }
        for (agent_id, row) in skips {
            push_capped(&storage, &skips_key(&agent_id), row, SKIPS_MAX);
        }
        starts
    };
    for s in starts {
        start_run(app, s);
    }
    run_events(app);
}

/// The run itself, on its own thread: a turn in the agent's chat saying
/// what it is, then the work, done as a chat message is.
fn start_run(app: &AppHandle, s: Start) {
    let app = app.clone();
    let _ = std::thread::Builder::new().name("local-routine".into()).spawn(move || {
        let storage = app.state::<Storage>();
        let r = &s.routine;
        let (shown, work) = if r.once() {
            (format!("Check back: {}", label_of(&r.what)), check_back_text(r, s.late))
        } else {
            (format!("Routine: {}", r.label), routine_text(r, last_run(&storage, &r.agent_id, &r.id).as_ref(), s.late))
        };
        println!("[local-routines] {} runs for agent {}", if r.once() { "a check-back" } else { "a routine" }, &r.agent_id[..8.min(r.agent_id.len())]);
        // A morning check's report is never quiet: the check reads it back.
        match crate::local_agents::run_unasked(&app, &r.agent_id, &shown, &work, &|t| !r.report && quiet_answer(t, "nothing new")) {
            Ok(u) => {
                let text: String = u.reply.card.as_ref().and_then(|c| c.get("text")).and_then(|v| v.as_str()).unwrap_or(&u.reply.text).chars().take(6_000).collect();
                record_run(&storage, &r.agent_id, RoutineRunRow { routine_id: r.id.clone(), at: iso(now_ms()), state: u.how.into(), text: text.clone(), told: Some(!u.quiet) });
                if r.report {
                    // The brief shows it; the notch stays quiet.
                    crate::watches::report_ran(&app, &r.id, u.how, &text, now_ms());
                } else if !u.quiet {
                    tell(&app, &storage, &r.agent_id, &u.reply, true);
                }
            }
            Err(e) => {
                println!("[local-routines] did not start: {e}");
                let busy = crate::local_agents::is_running(&r.agent_id);
                // No AI to do the check: the check says so, in the app's words.
                if r.report && e == crate::own_ai::ADD_YOUR_AI {
                    crate::watches::report_ran(&app, &r.id, "failed", &e, now_ms());
                }
                if r.once() {
                    // A check-back is not lost: it is tried again.
                    let _one = lock();
                    let mut all = read(&storage);
                    all.push(Routine { retry_at: Some(now_ms() + if busy { RETRY_MS } else { 30 * MINUTE }), ..r.clone() });
                    write(&storage, &all);
                } else {
                    let why = if busy { "busy" } else if e == crate::own_ai::ADD_YOUR_AI { "no_ai" } else { "error" };
                    record_skip(&storage, &r.agent_id, RoutineSkipRow { routine_id: r.id.clone(), at: iso(now_ms()), why: why.into() });
                }
            }
        }
        let _ = app.emit("agent-turns-changed", &r.agent_id);
    });
}

/// The routine's message: what it is, its last run, and the work.
fn routine_text(r: &Routine, last: Option<&RoutineRunRow>, late: bool) -> String {
    let last = match last {
        Some(l) => format!("{} UTC ({}): {}", l.at.chars().take(16).collect::<String>().replace('T', " "), l.state, if l.told == Some(false) { "nothing new".to_string() } else { l.text.chars().take(600).collect() }),
        None => "none yet".into(),
    };
    let late = if late { " It was due earlier, while this computer was asleep or Smart Jelly was closed." } else { "" };
    let rule = if r.report { REPORT_RULE } else { ROUTINE_RULE };
    format!("ROUTINE \"{}\" ({}). Last run: {last}.{late}\nTHE WORK: {}\n\n{rule}", r.label, every_words(&r.schedule), r.what)
}

fn check_back_text(r: &Routine, late: bool) -> String {
    let set = iso(r.created_at).chars().take(16).collect::<String>().replace('T', " ");
    let late = if late { " It was due earlier, while this computer was asleep or Smart Jelly was closed." } else { "" };
    format!("CHECK-BACK you set at {set} UTC for \"{}\".{late}\nWHAT TO LOOK AT: {}\n\n{CHECK_BACK_RULE}", r.said, r.what)
}

/// The answer's own words say there was nothing to tell.
fn quiet_answer(text: &str, token: &str) -> bool {
    let t = text.trim().trim_end_matches('.').to_lowercase();
    t.chars().count() <= 80 && t.starts_with(token)
}

/// Run now, from the panel: one run at once, its schedule unchanged.
pub(crate) fn run_now(app: &AppHandle, agent_id: &str, routine_id: &str) -> Result<(), String> {
    let storage = app.state::<Storage>();
    let name = crate::local_agents::kept(&storage).into_iter().find(|a| a.id == agent_id).map(|a| a.name).unwrap_or_else(|| "This agent".into());
    if is_paused(&storage, agent_id) {
        return Err(format!("{name} is paused. Resume it first."));
    }
    if crate::local_agents::is_running(agent_id) {
        return Err(format!("{name} is working on something else. Try again when it is done."));
    }
    let r = {
        let _one = lock();
        let mut all = read(&storage);
        let r = all.iter().find(|r| r.id == routine_id && r.agent_id == agent_id).cloned().ok_or(GONE)?;
        if r.once() {
            all.retain(|x| x.id != r.id);
        } else if let Some(x) = all.iter_mut().find(|x| x.id == r.id) {
            x.last_run_at = Some(now_ms());
        }
        write(&storage, &all);
        r
    };
    start_run(app, Start { routine: r, late: false });
    Ok(())
}

// ---- telling the person -----------------------------------------------------------------------

static NOTIFIED: Mutex<Option<HashMap<String, Vec<i64>>>> = Mutex::new(None);

/// Whether the notch may speak for this agent now, given when it last did.
pub(crate) fn may_notify(log: &[i64], now: i64) -> bool {
    log.iter().filter(|t| **t > now - DAY_MS).count() < NOTIFY_PER_DAY
}

/// The notch, for what a routine or news turned up: when Watching allows
/// it and at most three times a day per agent. The chat has it either way.
fn tell(app: &AppHandle, storage: &Storage, agent_id: &str, reply: &AgentTurn, routine: bool) {
    if routine && !follows(storage, agent_id).settings.routine {
        return;
    }
    let now = now_ms();
    {
        let mut all = NOTIFIED.lock().unwrap_or_else(|e| e.into_inner());
        let log = all.get_or_insert_with(HashMap::new).entry(agent_id.to_string()).or_default();
        log.retain(|t| *t > now - DAY_MS);
        if !may_notify(log, now) {
            return;
        }
        log.push(now);
    }
    let name = crate::local_agents::kept(storage).into_iter().find(|a| a.id == agent_id).map(|a| a.name).unwrap_or_default();
    crate::agents::notice_local(app, agent_id, &name, reply);
}

// ---- pause ------------------------------------------------------------------------------------

/// The agents paused on this computer.
pub(crate) fn paused(storage: &Storage) -> HashSet<String> {
    serde_json::from_str(&storage.get_string_setting(PAUSED_KEY, "[]")).unwrap_or_default()
}

pub(crate) fn is_paused(storage: &Storage, agent_id: &str) -> bool {
    paused(storage).contains(agent_id)
}

fn set_paused(storage: &Storage, agent_id: &str, on: bool) {
    let _one = lock();
    let mut all = paused(storage);
    if on {
        all.insert(agent_id.to_string());
    } else {
        all.remove(agent_id);
    }
    storage.set_string_setting(PAUSED_KEY, &serde_json::to_string(&all).unwrap_or_else(|_| "[]".into()));
}

/// The browsers this pause took from a run, given back on resume.
static HELD: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// Pause: its routines and news wait, and a run in its browser stops at
/// its next step, as the main app's pause does.
pub(crate) fn pause(app: &AppHandle, agent_id: &str) {
    let storage = app.state::<Storage>();
    set_paused(&storage, agent_id, true);
    if crate::local_agents::is_running(agent_id) && crate::local_browser::take_control(app, agent_id).is_some() {
        HELD.lock().unwrap_or_else(|e| e.into_inner()).push(agent_id.to_string());
    }
    let _ = app.emit("agents-changed", ());
    let _ = app.emit("agent-changed", json!({ "id": agent_id }));
}

/// Resume: what waited runs at the next minute, once.
pub(crate) fn resume(app: &AppHandle, agent_id: &str) {
    let storage = app.state::<Storage>();
    set_paused(&storage, agent_id, false);
    let held = {
        let mut h = HELD.lock().unwrap_or_else(|e| e.into_inner());
        let had = h.iter().any(|a| a == agent_id);
        h.retain(|a| a != agent_id);
        had
    };
    // Only a browser this pause took, and only while it is still held.
    let still_held = crate::local_browser::job(&storage, agent_id).and_then(|j| j.get("awaiting").and_then(|a| a.as_str()).map(|a| a == "control")).unwrap_or(false);
    if held && still_held {
        crate::local_browser::hand_back(app, agent_id, None);
    }
    let _ = app.emit("agents-changed", ());
    let _ = app.emit("agent-changed", json!({ "id": agent_id }));
}

// ---- Watching -------------------------------------------------------------------------------

#[derive(Default, Serialize, Deserialize)]
struct KeptFollows {
    #[serde(default)]
    people: Vec<Followed>,
    #[serde(default)]
    settings: Option<EventSettings>,
}

fn stock_settings() -> EventSettings {
    EventSettings { reply: true, meeting: true, routine: true, clips: false }
}

fn kept_follows(storage: &Storage, agent_id: &str) -> KeptFollows {
    serde_json::from_str(&storage.get_string_setting(&follows_key(agent_id), "{}")).unwrap_or_default()
}

fn write_follows(storage: &Storage, agent_id: &str, k: &KeptFollows) {
    storage.set_string_setting(&follows_key(agent_id), &serde_json::to_string(k).unwrap_or_else(|_| "{}".into()));
}

/// What one agent follows and when it speaks up, kept on this computer.
pub(crate) fn follows(storage: &Storage, agent_id: &str) -> Follows {
    let k = kept_follows(storage, agent_id);
    Follows { people: k.people, settings: k.settings.unwrap_or_else(stock_settings), clips_here: false }
}

/// The Watching sheet's switches. New clips arrive: on, the agent cuts new
/// clips by itself (stopping at the export for their yes); off, it offers.
pub(crate) fn set_follows(storage: &Storage, agent_id: &str, reply: Option<bool>, meeting: Option<bool>, routine: Option<bool>, clips: Option<bool>) -> Follows {
    {
        let _one = lock();
        let mut k = kept_follows(storage, agent_id);
        let mut s = k.settings.take().unwrap_or_else(stock_settings);
        if let Some(v) = reply {
            s.reply = v;
        }
        if let Some(v) = meeting {
            s.meeting = v;
        }
        if let Some(v) = routine {
            s.routine = v;
        }
        if let Some(v) = clips {
            s.clips = v;
        }
        k.settings = Some(s);
        write_follows(storage, agent_id, &k);
    }
    follows(storage, agent_id)
}

/// Every agent's follows here, for `agent_watch`'s matching.
pub(crate) fn all_follows(storage: &Storage) -> Vec<(String, Follows)> {
    crate::local_agents::kept(storage).into_iter().map(|a| (a.id.clone(), follows(storage, &a.id))).collect()
}

fn same_name(a: &str, b: &str) -> bool {
    let n = |s: &str| s.to_lowercase().chars().map(|c| if c.is_alphanumeric() { c } else { ' ' }).collect::<String>().split_whitespace().collect::<Vec<_>>().join(" ");
    n(a) == n(b)
}

/// The people a run reached, newest first, one row per person. Pure.
pub(crate) fn merge_people(prev: Vec<Followed>, new: Vec<Followed>) -> Vec<Followed> {
    let mut out = prev;
    for row in new {
        out.retain(|f| !same_name(&f.name, &row.name));
        out.insert(0, row);
    }
    out.truncate(FOLLOWED_MAX);
    out
}

/// The model's list of people reached. Pure.
pub(crate) fn parse_people(raw: &str, at: &str) -> Vec<Followed> {
    let Some(v) = raw.find('{').and_then(|a| raw.rfind('}').map(|b| (a, b))).and_then(|(a, b)| raw.get(a..=b)).and_then(|t| serde_json::from_str::<Value>(t).ok()) else { return Vec::new() };
    v.get("people")
        .and_then(|p| p.as_array())
        .into_iter()
        .flatten()
        .filter_map(|p| {
            let name = p.get("name")?.as_str()?.trim().to_string();
            if name.is_empty() || name.chars().count() > 80 || name.split_whitespace().count() > 5 || name.contains(['@', '/', ':']) {
                return None;
            }
            let site = p.get("site").and_then(|s| s.as_str()).unwrap_or("").trim().chars().take(60).collect();
            let did = p.get("did").and_then(|s| s.as_str()).filter(|d| ["sent", "invited", "connected", "done"].contains(d)).unwrap_or("done").to_string();
            Some(Followed { name, site, profile: None, did, at: at.to_string() })
        })
        .take(50)
        .collect()
}

/// After a run that acted on websites: the model reads whom it reached,
/// and the agent follows them (its Watching list). Off the run's thread.
pub(crate) fn after_run(app: &AppHandle, agent_id: &str, asked: &str, answer: &str) {
    if answer.trim().is_empty() {
        return;
    }
    let (app, agent_id) = (app.clone(), agent_id.to_string());
    let facts = crate::scrub::for_model(&format!("THE JOB: {}\n\nWHAT THE AGENT SAID IT DID:\n{}", asked.chars().take(1_000).collect::<String>(), answer.chars().take(4_000).collect::<String>()));
    let _ = std::thread::Builder::new().name("local-follows".into()).spawn(move || {
        let raw = match crate::openai::generate_json(PEOPLE_SYSTEM, &facts, PEOPLE_PURPOSE) {
            Ok(raw) => raw,
            Err(e) => {
                println!("[local-routines] people not read: {}", e.0.chars().take(120).collect::<String>());
                return;
            }
        };
        let people = parse_people(&raw, &chrono::Utc::now().to_rfc3339());
        if people.is_empty() {
            return;
        }
        let storage = app.state::<Storage>();
        {
            let _one = lock();
            let mut k = kept_follows(&storage, &agent_id);
            k.people = merge_people(std::mem::take(&mut k.people), people);
            write_follows(&storage, &agent_id, &k);
        }
        crate::agent_watch::refresh(&app);
    });
}

/// News waiting for a busy agent: (agent, event, since).
static PENDING: Mutex<Vec<(String, Value, i64)>> = Mutex::new(Vec::new());

/// News for an agent's work, from `agent_watch` (someone it reached wrote,
/// or a call with them is coming). The agent reads it in its chat and
/// offers the one next step; nothing is sent.
pub(crate) fn on_event(agent_id: String, event: Value) {
    let Some(app) = APP.get().cloned() else { return };
    PENDING.lock().unwrap_or_else(|e| e.into_inner()).push((agent_id, event, now_ms()));
    let _ = std::thread::Builder::new().name("local-news".into()).spawn(move || run_events(&app));
}

/// Starts the news whose agent is free, one per agent; the rest wait for
/// the next minute, and news older than two hours is let go.
fn run_events(app: &AppHandle) {
    let storage = app.state::<Storage>();
    let paused = paused(&storage);
    let now = now_ms();
    let ready: Vec<(String, Value)> = {
        let mut all = PENDING.lock().unwrap_or_else(|e| e.into_inner());
        all.retain(|(_, _, since)| now - since < EVENT_KEEP_MS);
        let mut taken = HashSet::new();
        let mut ready = Vec::new();
        all.retain(|(id, ev, _)| {
            if paused.contains(id) || crate::local_agents::is_running(id) || !taken.insert(id.clone()) {
                return true;
            }
            ready.push((id.clone(), ev.clone()));
            false
        });
        ready
    };
    for (id, ev) in ready {
        let app = app.clone();
        let _ = std::thread::Builder::new().name("local-news".into()).spawn(move || run_event(&app, &id, ev));
    }
}

/// "Sidney replied on email." / "You meet Sidney Mathur tomorrow at 11:00."
pub(crate) fn headline(event: &Value) -> String {
    let s = |k: &str| event.get(k).and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
    let person = s("person");
    if s("kind") == "meeting" {
        return format!("You meet {person} {}.", s("when")).replace(" .", ".");
    }
    let first = person.split_whitespace().next().unwrap_or(&person).to_string();
    let app = s("app");
    if app.is_empty() { format!("{first} replied.") } else { format!("{first} replied on {app}.") }
}

fn event_text(event: &Value, followed: Option<&Followed>) -> String {
    let s = |k: &str| event.get(k).and_then(|v| v.as_str()).unwrap_or("").split_whitespace().collect::<Vec<_>>().join(" ");
    let what = if s("kind") == "meeting" {
        format!("A call with {} {} ({}): \"{}\"", s("person"), s("when"), s("app"), s("title").chars().take(160).collect::<String>())
    } else {
        format!("{} wrote on {} at {}: \"{}\"", s("person"), s("app"), s("when"), s("text").chars().take(600).collect::<String>())
    };
    let mine = followed.map(|f| format!("\nYOUR OWN WORK WITH THEM: {} on {}, {}.", f.did, f.site, f.at.chars().take(10).collect::<String>())).unwrap_or_default();
    format!("NEWS FOR YOUR WORK: {what}{mine}\n\n{EVENT_RULE}")
}

fn run_event(app: &AppHandle, agent_id: &str, event: Value) {
    let storage = app.state::<Storage>();
    // New clips with New clips arrive on: the cut itself, which stops at
    // the export for their yes like every cut (local_edits.rs).
    if event.get("kind").and_then(|k| k.as_str()) == Some("clips") {
        match crate::local_agents::run_unasked(app, agent_id, &clips_news(&event), &clips_goal(&event), &|_| false) {
            Ok(u) => tell(app, &storage, agent_id, &u.reply, false),
            Err(e) => {
                if crate::local_agents::is_running(agent_id) {
                    PENDING.lock().unwrap_or_else(|e| e.into_inner()).push((agent_id.to_string(), event, now_ms()));
                } else {
                    println!("[local-routines] new clips not cut: {e}");
                }
            }
        }
        return;
    }
    let person = event.get("person").and_then(|v| v.as_str()).unwrap_or("").to_string();
    let f = follows(&storage, agent_id);
    let followed = f.people.iter().find(|p| crate::resolution::same_person(&p.name, &person));
    let work = event_text(&event, followed);
    match crate::local_agents::run_unasked(app, agent_id, &headline(&event), &work, &|t| quiet_answer(t, "nothing to do")) {
        Ok(u) if !u.quiet => tell(app, &storage, agent_id, &u.reply, false),
        Ok(_) => {}
        Err(e) => {
            if crate::local_agents::is_running(agent_id) {
                PENDING.lock().unwrap_or_else(|e| e.into_inner()).push((agent_id.to_string(), event, now_ms()));
            } else {
                println!("[local-routines] news not taken: {e}");
            }
        }
    }
}

// ---- new clips ----------------------------------------------------------------------------
//
// Clips put in the Clips folder with nothing asked (clips_watch.rs) reach
// the agent that cuts videos here, as they reach an account's agent on the
// server (agent_do.ts `onClipsEvent`, board 292): once per folder, an offer
// with three buttons, or with New clips arrive switched on, the cut itself.

const CLIPS_QUESTION: &str = "Shall I cut a reel from them?";
/// "Not these": nothing to think about.
pub(crate) const CLIPS_LEFT: &str = "OK. I will leave those clips alone.";
pub(crate) const CLIPS_ALWAYS_SAID: &str = "From now on I cut new clips by myself and stop at the cut for your yes. To turn this off, open Watching and switch off New clips arrive.";
/// The job for a cut made with nothing asked. `{where}` and `{facts}` are filled in.
const CLIPS_GOAL: &str = "Cut a reel from {where} ({facts}), the way I make mine. They arrived with nothing asked, so find the story in the clips themselves. When the cut is ready, say in one line what you made (its length and its order), then ask about the export as always. Export nothing before my yes.";
/// Offers kept open per agent.
const CLIPS_OFFERS_MAX: usize = 6;
const CLIPS_SEEN_MAX: usize = 200;

fn clips_seen_key(agent_id: &str) -> String {
    format!("clips_seen_{agent_id}")
}

fn clips_offers_key(agent_id: &str) -> String {
    format!("clips_offers_{agent_id}")
}

fn ev_str(event: &Value, k: &str) -> String {
    event.get(k).and_then(|v| v.as_str()).unwrap_or("").trim().to_string()
}

fn ev_names(event: &Value) -> Vec<String> {
    event.get("names").and_then(|n| n.as_array()).map(|a| a.iter().filter_map(|x| x.as_str()).take(12).map(str::to_string).collect()).unwrap_or_default()
}

fn clips_count(n: u64) -> String {
    format!("{n} clip{}", if n == 1 { "" } else { "s" })
}

/// "about 13 min" as a sentence says it: "about 13 minutes".
fn spoken(about: &str) -> String {
    let mut out: Vec<String> = Vec::new();
    let parts: Vec<&str> = about.split_whitespace().collect();
    for (i, w) in parts.iter().enumerate() {
        let n = i.checked_sub(1).and_then(|j| parts.get(j)).copied().unwrap_or("");
        let plural = n != "1";
        out.push(match *w {
            "min" => if plural { "minutes".into() } else { "minute".into() },
            "sec" => if plural { "seconds".into() } else { "second".into() },
            other => other.to_string(),
        });
    }
    out.join(" ")
}

/// The clips as a job names them: the folder in quotes, or the loose clips by name.
fn clips_where(event: &Value) -> String {
    let folder = ev_str(event, "folder");
    if folder.is_empty() { format!("the clips in no folder: {}", ev_names(event).join(", ")) } else { format!("the clips in the folder \"{folder}\"") }
}

/// The same news once: by folder, or by the loose clips' names.
fn clips_key(event: &Value) -> String {
    let folder = ev_str(event, "folder").to_lowercase();
    if folder.is_empty() { format!("loose {}", ev_names(event).join(" ").to_lowercase()) } else { folder }
}

fn n_clips(event: &Value) -> u64 {
    event.get("clips").and_then(|c| c.as_u64()).unwrap_or(0)
}

/// "3 new clips came in."
fn clips_title(event: &Value) -> String {
    format!("{} came in.", clips_count(n_clips(event)).replacen(' ', " new ", 1))
}

/// '21 new clips came in: "Dream Video Clips", about 13 minutes, recorded 10 Nov.'
fn clips_why(event: &Value) -> String {
    let folder = ev_str(event, "folder");
    let recorded = ev_str(event, "recorded");
    let facts: Vec<String> = [if folder.is_empty() { String::new() } else { format!("\"{folder}\"") }, spoken(&ev_str(event, "about")), if recorded.is_empty() { String::new() } else { format!("recorded {recorded}") }].into_iter().filter(|f| !f.is_empty()).collect();
    let head = format!("{} came in", clips_count(n_clips(event)).replacen(' ', " new ", 1));
    if facts.is_empty() {
        format!("{head}.")
    } else if folder.is_empty() {
        format!("{head}, {}.", facts.join(", "))
    } else {
        format!("{head}: {}.", facts.join(", "))
    }
}

/// 'New clips came in: "Launch day", 8 clips, about 5 minutes.' (a cut made by itself).
fn clips_news(event: &Value) -> String {
    let folder = ev_str(event, "folder");
    let facts: Vec<String> = [if folder.is_empty() { String::new() } else { format!("\"{folder}\"") }, clips_count(n_clips(event)), spoken(&ev_str(event, "about"))].into_iter().filter(|f| !f.is_empty()).collect();
    format!("New clips came in: {}.", facts.join(", "))
}

fn clips_goal(event: &Value) -> String {
    let recorded = ev_str(event, "recorded");
    let facts: Vec<String> = [clips_count(n_clips(event)), ev_str(event, "about"), if recorded.is_empty() { String::new() } else { format!("recorded {recorded}") }].into_iter().filter(|f| !f.is_empty()).collect();
    let (place, facts) = (clips_where(event), facts.join(", "));
    crate::prompts::named("local_routines.clips_goal", &[("where", &place), ("facts", &facts)], &CLIPS_GOAL.replace("{where}", &place).replace("{facts}", &facts))
}

/// The offer's three buttons: each value is the sentence the chat shows
/// as the person's answer, and names the clips so it stands by itself.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct ClipsOffer {
    cut: String,
    always: String,
    not: String,
    #[serde(default)]
    at: i64,
}

fn clips_offer(event: &Value) -> ClipsOffer {
    let w = clips_where(event);
    ClipsOffer { cut: format!("Cut a reel from {w}"), always: format!("Always cut new clips, starting with {w}"), not: format!("Not these: leave {w} alone"), at: now_ms() }
}

fn clips_offers(storage: &Storage, agent_id: &str) -> Vec<ClipsOffer> {
    serde_json::from_str(&storage.get_string_setting(&clips_offers_key(agent_id), "[]")).unwrap_or_default()
}

/// An answer to a new-clips offer.
pub(crate) enum ClipsChoice {
    Cut,
    Always,
    Leave,
}

/// The person's message, when it is one of an open offer's buttons: which,
/// and the cut it asks for.
pub(crate) fn clips_choice(storage: &Storage, agent_id: &str, text: &str) -> Option<(ClipsChoice, String)> {
    let text = text.trim();
    clips_offers(storage, agent_id).into_iter().find_map(|o| {
        let choice = if text == o.cut {
            ClipsChoice::Cut
        } else if text == o.always {
            ClipsChoice::Always
        } else if text == o.not {
            ClipsChoice::Leave
        } else {
            return None;
        };
        Some((choice, o.cut))
    })
}

/// The answer taken: the offer closes, and "Always" turns New clips arrive
/// on. What the agent says first, when it says something.
pub(crate) fn clips_chosen(storage: &Storage, agent_id: &str, text: &str, choice: &ClipsChoice) -> Option<&'static str> {
    let text = text.trim();
    {
        let _one = lock();
        let mut all = clips_offers(storage, agent_id);
        all.retain(|o| o.cut != text && o.always != text && o.not != text);
        storage.set_string_setting(&clips_offers_key(agent_id), &serde_json::to_string(&all).unwrap_or_else(|_| "[]".into()));
    }
    match choice {
        ClipsChoice::Always => {
            set_follows(storage, agent_id, None, None, None, Some(true));
            Some(CLIPS_ALWAYS_SAID)
        }
        ClipsChoice::Cut | ClipsChoice::Leave => None,
    }
}

/// What the clips watcher hears back: said, or bring it again later.
pub(crate) struct Heard {
    pub posted: bool,
    pub later: bool,
}

/// Whether the notch may speak for this agent now (three times a day), the
/// time taken when it may.
fn notify_slot(agent_id: &str) -> bool {
    let now = now_ms();
    let mut all = NOTIFIED.lock().unwrap_or_else(|e| e.into_inner());
    let log = all.get_or_insert_with(HashMap::new).entry(agent_id.to_string()).or_default();
    log.retain(|t| *t > now - DAY_MS);
    if !may_notify(log, now) {
        return false;
    }
    log.push(now);
    true
}

/// The decision for new clips, before anything is said. Pure, for the tests.
fn clips_plan(seen: bool, busy: bool, edits_on: bool, cut_by_itself: bool) -> (&'static str, Heard) {
    if seen {
        return ("already said", Heard { posted: false, later: false });
    }
    if busy || !edits_on {
        return ("not now", Heard { posted: false, later: true });
    }
    (if cut_by_itself { "cut" } else { "offer" }, Heard { posted: true, later: false })
}

/// New clips for the agent that cuts videos (clips_watch.rs, through
/// agent_watch.rs `post_heard`). Said once per folder. While it is at work
/// or waits on the person, or Edits is not connected, the watcher brings it
/// again later.
pub(crate) fn clips_heard(app: &AppHandle, agent_id: &str, event: &Value) -> Heard {
    let storage = app.state::<Storage>();
    let key = clips_key(event);
    let seen_list: Vec<String> = serde_json::from_str(&storage.get_string_setting(&clips_seen_key(agent_id), "[]")).unwrap_or_default();
    let busy = crate::local_agents::is_running(agent_id) || crate::local_browser::is_waiting(agent_id) || is_paused(&storage, agent_id);
    let (what, heard) = clips_plan(seen_list.contains(&key), busy, crate::edits::connected(), follows(&storage, agent_id).settings.clips);
    if !heard.posted {
        return heard;
    }
    {
        let _one = lock();
        let mut seen_list: Vec<String> = serde_json::from_str(&storage.get_string_setting(&clips_seen_key(agent_id), "[]")).unwrap_or_default();
        seen_list.push(key);
        let over = seen_list.len().saturating_sub(CLIPS_SEEN_MAX);
        seen_list.drain(..over);
        storage.set_string_setting(&clips_seen_key(agent_id), &serde_json::to_string(&seen_list).unwrap_or_else(|_| "[]".into()));
    }
    if what == "cut" {
        println!("[local-routines] new clips: cutting by itself ({} clip(s))", n_clips(event));
        on_event(agent_id.to_string(), event.clone());
        return heard;
    }
    let offer = clips_offer(event);
    {
        let _one = lock();
        let mut all = clips_offers(&storage, agent_id);
        all.push(offer.clone());
        let over = all.len().saturating_sub(CLIPS_OFFERS_MAX);
        all.drain(..over);
        storage.set_string_setting(&clips_offers_key(agent_id), &serde_json::to_string(&all).unwrap_or_else(|_| "[]".into()));
    }
    let why = clips_why(event);
    let turn = AgentTurn {
        id: uuid::Uuid::new_v4().to_string(),
        role: "agent".into(),
        // The text carries the question too: it is what the agent reads of
        // this card when they answer in their own words.
        text: format!("{why} {CLIPS_QUESTION}"),
        chips: Some(vec![
            crate::agents::Chip { label: "Cut a reel".into(), value: offer.cut.clone() },
            crate::agents::Chip { label: "Always cut new clips".into(), value: offer.always.clone() },
            crate::agents::Chip { label: "Not these".into(), value: offer.not.clone() },
        ]),
        card: Some(json!({ "kind": "event", "title": clips_title(event), "who": "", "where": "Clips", "when": Local::now().format("%H:%M").to_string(), "why": why, "question": CLIPS_QUESTION, "notify": notify_slot(agent_id) })),
        image: None,
        step: None,
        mark: None,
        ack: None,
        at: chrono::Utc::now().to_rfc3339(),
    };
    crate::agents::merge_turns(&storage, agent_id, vec![turn.clone()]);
    let name = crate::local_agents::kept(&storage).into_iter().find(|a| a.id == agent_id).map(|a| a.name).unwrap_or_default();
    crate::agents::notice_local(app, agent_id, &name, &turn);
    let _ = app.emit("agent-turns-changed", agent_id);
    println!("[local-routines] new clips: offered a cut ({} clip(s))", n_clips(event));
    heard
}

/// Every named prompt in this file, for the registry test.
#[cfg(test)]
pub(crate) fn named_prompts() -> Vec<String> {
    vec![ROUTINE_RULE.to_string(), CHECK_BACK_RULE.to_string(), EVENT_RULE.to_string(), PEOPLE_SYSTEM.to_string(), REPORT_RULE.to_string(), crate::prompts::named("local_routines.clips_goal", &[], CLIPS_GOAL)]
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Friday 11 December 2026, 10:00.
    fn fri() -> NaiveDateTime {
        at(2026, 12, 11, 10, 0)
    }

    #[test]
    fn routines_brought_from_smart_jelly_run_here_once_each() {
        let s = Storage::in_memory_for_tests();
        let carried = json!([
            { "agent_id": "a1", "id": "r1", "label": "Morning news", "goal": "Read the news", "daily_at": "09:00", "enabled": true },
            { "agent_id": "a1", "id": "r2", "label": "", "goal": "Check the inbox", "every_minutes": 120, "enabled": false },
            { "agent_id": "a1", "id": "r3", "label": "Too often", "goal": "x", "every_minutes": 5 },
        ]);
        s.set_string_setting(CARRIED_KEY, &carried.to_string());
        let now = to_ms(fri());
        assert_eq!(adopt_carried(&s, now, fri()), 2);
        let all = of_agent(&s, "a1");
        let r1 = all.iter().find(|r| r.id == "r1").unwrap();
        assert_eq!((r1.what.as_str(), r1.enabled, r1.next_run_at), ("Read the news", true, to_ms(at(2026, 12, 12, 9, 0))));
        let r2 = all.iter().find(|r| r.id == "r2").unwrap();
        assert_eq!((r2.label.as_str(), r2.enabled, r2.next_run_at), ("Check the inbox", false, now + 120 * 60_000));
        // Brought over again: nothing twice.
        s.set_string_setting(CARRIED_KEY, &carried.to_string());
        assert_eq!(adopt_carried(&s, now, fri()), 0);
        assert_eq!(of_agent(&s, "a1").len(), 2);
    }
    fn at(y: i32, mo: u32, d: u32, h: u32, mi: u32) -> NaiveDateTime {
        NaiveDate::from_ymd_opt(y, mo, d).unwrap().and_hms_opt(h, mi, 0).unwrap()
    }
    fn plain(words: &str) {
        assert!(!words.contains('\u{2014}') && !words.contains('\u{2013}') && !words.contains("http"), "{words}");
    }

    #[test]
    fn schedules_that_repeat_are_read() {
        let now = fri();
        assert_eq!(now.weekday(), chrono::Weekday::Fri);
        let at_ = |days: Vec<u8>, times: Vec<(u32, u32)>| Some(Schedule::At { days, times });
        assert_eq!(parse_routine("every weekday at 9", now), at_(vec![0, 1, 2, 3, 4], vec![(9, 0)]));
        assert_eq!(parse_routine("Weekdays at 9am", now), at_(vec![0, 1, 2, 3, 4], vec![(9, 0)]));
        assert_eq!(parse_routine("each Friday at 5 pm", now), at_(vec![4], vec![(17, 0)]));
        assert_eq!(parse_routine("each Friday at 5", now), at_(vec![4], vec![(17, 0)]), "a bare 5 is the afternoon");
        assert_eq!(parse_routine("every Monday and Thursday at 10:30", now), at_(vec![0, 3], vec![(10, 30)]));
        assert_eq!(parse_routine("every 2 hours", now), Some(Schedule::Every { minutes: 120 }));
        assert_eq!(parse_routine("every 5 minutes", now), Some(Schedule::Every { minutes: 15 }), "15 minutes at least");
        assert_eq!(parse_routine("hourly", now), Some(Schedule::Every { minutes: 60 }));
        assert_eq!(parse_routine("every hour", now), Some(Schedule::Every { minutes: 60 }));
        assert_eq!(parse_routine("every half hour", now), Some(Schedule::Every { minutes: 30 }));
        assert_eq!(parse_routine("every other day", now), Some(Schedule::Every { minutes: 2880 }));
        assert_eq!(parse_routine("every morning", now), at_(vec![], vec![(9, 0)]));
        assert_eq!(parse_routine("every evening", now), at_(vec![], vec![(18, 0)]));
        assert_eq!(parse_routine("daily", now), at_(vec![], vec![(9, 0)]));
        assert_eq!(parse_routine("every day at 8:15 p.m.", now), at_(vec![], vec![(20, 15)]));
        assert_eq!(parse_routine("twice a day", now), at_(vec![], vec![(9, 0), (17, 0)]));
        assert_eq!(parse_routine("every day at 9 and 5", now), at_(vec![], vec![(9, 0), (17, 0)]));
        assert_eq!(parse_routine("weekly", now), at_(vec![4], vec![(9, 0)]), "this weekday");
        assert_eq!(parse_routine("on Mondays", now), at_(vec![0], vec![(9, 0)]));
        assert_eq!(parse_routine("every weekend at noon", now), at_(vec![5, 6], vec![(12, 0)]));
        assert_eq!(parse_routine("every night at 11", now), at_(vec![], vec![(23, 0)]));
        // Not a repeat, or nothing to read.
        assert_eq!(parse_routine("tomorrow at 9", now), None);
        assert_eq!(parse_routine("when the post goes live", now), None);
        assert_eq!(parse_routine("every", now), None);
    }

    #[test]
    fn one_time_later_is_read() {
        let now = fri();
        assert_eq!(parse_once("tomorrow at 9", now), Some(at(2026, 12, 12, 9, 0)));
        assert_eq!(parse_once("tomorrow morning", now), Some(at(2026, 12, 12, 9, 0)));
        assert_eq!(parse_once("in 2 hours", now), Some(at(2026, 12, 11, 12, 0)));
        assert_eq!(parse_once("in half an hour", now), Some(at(2026, 12, 11, 10, 30)));
        assert_eq!(parse_once("in 1 hour and 30 minutes", now), Some(at(2026, 12, 11, 11, 30)));
        assert_eq!(parse_once("in 3 days at 10am", now), Some(at(2026, 12, 14, 10, 0)));
        assert_eq!(parse_once("Monday", now), Some(at(2026, 12, 14, 9, 0)));
        assert_eq!(parse_once("Monday at 3 pm", now), Some(at(2026, 12, 14, 15, 0)));
        assert_eq!(parse_once("friday at 9", now), Some(at(2026, 12, 18, 9, 0)), "today's time has passed: next week");
        assert_eq!(parse_once("friday at 4pm", now), Some(at(2026, 12, 11, 16, 0)), "later today");
        assert_eq!(parse_once("next friday", now), Some(at(2026, 12, 18, 9, 0)));
        assert_eq!(parse_once("at 5 pm", now), Some(at(2026, 12, 11, 17, 0)));
        assert_eq!(parse_once("at 9:30", now), Some(at(2026, 12, 12, 9, 30)), "passed today: tomorrow");
        assert_eq!(parse_once("tonight", now), Some(at(2026, 12, 11, 20, 0)));
        assert_eq!(parse_once("this evening", now), Some(at(2026, 12, 11, 18, 0)));
        assert_eq!(parse_once("end of day", now), Some(at(2026, 12, 11, 17, 0)));
        assert_eq!(parse_once("next week", now), Some(at(2026, 12, 14, 9, 0)));
        assert_eq!(parse_once("day after tomorrow at noon", now), Some(at(2026, 12, 13, 12, 0)));
        assert_eq!(parse_once("12 Jan at 10", now), Some(at(2027, 1, 12, 10, 0)));
        assert_eq!(parse_once("December 20th", now), Some(at(2026, 12, 20, 9, 0)));
        assert_eq!(parse_once("2026-12-15T08:00", now), Some(at(2026, 12, 15, 8, 0)));
        assert_eq!(parse_once("2026-12-01T08:00", now), None, "passed");
        assert_eq!(parse_once("every day", now), None, "repeats");
        assert_eq!(parse_once("when it is ready", now), None);
        assert_eq!(parse_once("", now), None);
    }

    #[test]
    fn the_next_time_comes_from_its_days_and_times() {
        let now = fri();
        assert_eq!(next_at(&[0, 1, 2, 3, 4], &[(9, 0)], now), at(2026, 12, 14, 9, 0), "Friday 10:00: next weekday 9:00 is Monday");
        assert_eq!(next_at(&[], &[(9, 0), (17, 0)], now), at(2026, 12, 11, 17, 0));
        assert_eq!(next_at(&[4], &[(10, 0)], now), at(2026, 12, 18, 10, 0), "not the same minute again");
        assert_eq!(next_at(&[5, 6], &[(12, 0)], now), at(2026, 12, 12, 12, 0));
        let now_ms = to_ms(now);
        assert_eq!(next_run(&Schedule::Every { minutes: 120 }, now_ms, now), now_ms + 120 * MINUTE);
        assert_eq!(every_text(&Schedule::At { days: vec![], times: vec![(9, 0)] }), "daily at 09:00");
        assert_eq!(every_text(&Schedule::At { days: vec![0, 1, 2, 3, 4], times: vec![(9, 0)] }), "every weekday at 09:00");
        assert_eq!(every_words(&Schedule::At { days: vec![0, 3], times: vec![(17, 30)] }), "every Monday and Thursday at 5:30 PM");
        assert_eq!(every_words(&Schedule::At { days: vec![], times: vec![(0, 5)] }), "every day at 12:05 AM");
        assert_eq!(every_text(&Schedule::Every { minutes: 120 }), "every 2 hours");
        assert_eq!(when_words(at(2026, 12, 12, 9, 0), now), "tomorrow at 9:00 AM");
        assert_eq!(when_words(at(2026, 12, 14, 15, 0), now), "Mon 14 Dec at 3:00 PM");
        assert_eq!(label_of("check who accepted my LinkedIn invites. Then draft a hello."), "Check who accepted my LinkedIn invites");
        assert!(label_of(&"word ".repeat(40)).chars().count() <= 60);
    }

    fn routine(agent: &str, schedule: Schedule, next: i64) -> Routine {
        Routine { id: uuid::Uuid::new_v4().to_string(), agent_id: agent.into(), label: "Look".into(), what: "Look".into(), said: "".into(), schedule, enabled: true, next_run_at: next, last_run_at: None, created_at: 0, retry_at: None, due_since: None, report: false }
    }

    #[test]
    fn due_routines_run_once_and_busy_or_paused_agents_wait() {
        let now_local = fri();
        let now = to_ms(now_local);
        let daily = Schedule::At { days: vec![], times: vec![(9, 0)] };
        // Asleep for three days: due since Tuesday 9:00, it runs once and
        // moves on to tomorrow, not to Wednesday.
        let mut all = vec![routine("a", daily.clone(), now - 3 * DAY_MS - 60 * MINUTE)];
        let (starts, skips) = plan_tick(&mut all, now, now_local, &|_| false, &|_| false);
        assert_eq!((starts.len(), skips.len()), (1, 0));
        assert!(starts[0].late);
        assert_eq!(all[0].next_run_at, to_ms(at(2026, 12, 12, 9, 0)));
        assert_eq!(all[0].last_run_at, Some(now));
        let (again, _) = plan_tick(&mut all, now + MINUTE, now_local + chrono::Duration::minutes(1), &|_| false, &|_| false);
        assert!(again.is_empty(), "caught up once, not again");

        // Not due yet, or switched off: nothing.
        let mut all = vec![routine("a", daily.clone(), now + MINUTE), Routine { enabled: false, ..routine("a", daily.clone(), now - MINUTE) }];
        assert!(plan_tick(&mut all, now, now_local, &|_| false, &|_| false).0.is_empty());

        // Busy: tried again in five minutes; after two hours it skips this time.
        let mut all = vec![routine("a", daily.clone(), now - MINUTE)];
        let (s, k) = plan_tick(&mut all, now, now_local, &|_| true, &|_| false);
        assert!(s.is_empty() && k.is_empty());
        assert_eq!((all[0].retry_at, all[0].due_since), (Some(now + RETRY_MS), Some(now)));
        assert!(plan_tick(&mut all, now + MINUTE, now_local, &|_| false, &|_| false).0.is_empty(), "waits for the retry");
        let (s, _) = plan_tick(&mut all, now + RETRY_MS, now_local, &|_| false, &|_| false);
        assert_eq!(s.len(), 1, "free again: it runs");
        assert!(!s[0].late, "the first try was on time");
        let mut all = vec![routine("a", daily.clone(), now - MINUTE)];
        plan_tick(&mut all, now, now_local, &|_| true, &|_| false);
        let later = now + BUSY_GIVE_UP_MS;
        let (s, k) = plan_tick(&mut all, later, now_local + chrono::Duration::hours(2), &|_| true, &|_| false);
        assert!(s.is_empty());
        assert_eq!(k[0].1.why, "busy");
        assert!(all[0].next_run_at > later && all[0].retry_at.is_none());

        // One run per agent at a time; another agent runs beside it.
        let mut all = vec![routine("a", daily.clone(), now - 2 * MINUTE), routine("a", daily.clone(), now - MINUTE), routine("b", daily.clone(), now - MINUTE)];
        let (s, _) = plan_tick(&mut all, now, now_local, &|_| false, &|_| false);
        assert_eq!(s.iter().map(|x| x.routine.agent_id.as_str()).collect::<Vec<_>>(), vec!["a", "b"]);
        assert_eq!(all.iter().filter(|r| r.retry_at.is_some()).count(), 1);

        // Paused: a routine skips and says why; a check-back waits for resume.
        let mut all = vec![routine("a", daily.clone(), now - MINUTE), routine("a", Schedule::Once { at: now - MINUTE }, now - MINUTE)];
        let (s, k) = plan_tick(&mut all, now, now_local, &|_| false, &|_| true);
        assert!(s.is_empty());
        assert_eq!(k.iter().map(|x| x.1.why.as_str()).collect::<Vec<_>>(), vec!["paused"]);
        assert_eq!(all.len(), 2, "the check-back is kept");
        let (s, _) = plan_tick(&mut all, now, now_local, &|_| false, &|_| false);
        assert_eq!(s.len(), 1);
        assert!(s[0].routine.once());
        assert_eq!(all.len(), 1, "a check-back is one look: it leaves the list when it runs");
    }

    #[test]
    fn the_store_keeps_routines_and_check_backs_per_agent() {
        let s = Storage::in_memory_for_tests();
        let now_local = fri();
        let now = to_ms(now_local);
        let r = set_routine(&s, "a", "Check who accepted my LinkedIn invites", "every weekday at 9", now, now_local).unwrap();
        assert_eq!(r.next_run_at, to_ms(at(2026, 12, 14, 9, 0)));
        // The same name again changes it, not a second one.
        let again = set_routine(&s, "a", "Check who accepted my LinkedIn invites", "every 2 hours", now, now_local).unwrap();
        assert_eq!(again.id, r.id);
        assert_eq!(of_agent(&s, "a").len(), 1);
        let cb = set_check_back(&s, "a", "Is the launch post live?", "tomorrow at 9", now, now_local).unwrap();
        assert_eq!(cb.next_run_at, to_ms(at(2026, 12, 12, 9, 0)));
        assert!(cb.label.starts_with("Check back: "));
        set_routine(&s, "b", "Read the news", "daily", now, now_local).unwrap();
        let view = list_view(&s, "a");
        assert_eq!(view.iter().map(|v| v.every.as_str()).collect::<Vec<_>>(), vec!["every 2 hours", "once"], "routines first, then check-backs");
        let p = prompt_lines(&s, "a", now_local);
        assert!(p.contains("\"Check who accepted my LinkedIn invites\": every 2 hours") && p.contains("- Check back tomorrow at 9:00 AM: Is the launch post live?"), "{p}");
        assert_eq!(for_prompt(&s, "nobody"), "");

        // Off, then on: it runs at its next time from then.
        set_enabled(&s, "a", &r.id, false, now, now_local).unwrap();
        assert!(!of_agent(&s, "a")[0].enabled);
        set_enabled(&s, "a", &r.id, true, now + DAY_MS, now_local + chrono::Duration::days(1)).unwrap();
        assert_eq!(of_agent(&s, "a")[0].next_run_at, now + DAY_MS + 120 * MINUTE);
        assert_eq!(set_enabled(&s, "b", &r.id, false, now, now_local).err().as_deref(), Some(GONE), "only its own agent's");
        delete(&s, "a", &r.id).unwrap();
        assert_eq!(delete(&s, "a", &r.id).err().as_deref(), Some(GONE));
        assert_eq!(of_agent(&s, "a").len(), 1);

        // Refused with a way to say it.
        let e = set_routine(&s, "a", "Look", "tomorrow at 9", now, now_local).unwrap_err();
        assert!(e.contains("every weekday at 9") && e.contains("check_back"), "{e}");
        let e = set_check_back(&s, "a", "Look", "every day", now, now_local).unwrap_err();
        assert!(e.contains("routine"), "{e}");
        let e = set_check_back(&s, "a", "Look", "soonish", now, now_local).unwrap_err();
        assert!(e.contains("tomorrow at 9"), "{e}");
        assert!(set_routine(&s, "a", " ", "daily", now, now_local).is_err());

        // Runs and skips, newest first.
        record_run(&s, "a", RoutineRunRow { routine_id: "x".into(), at: iso(now), state: "done".into(), text: "One".into(), told: Some(true) });
        record_run(&s, "a", RoutineRunRow { routine_id: "x".into(), at: iso(now + MINUTE), state: "done".into(), text: "Nothing new.".into(), told: Some(false) });
        record_skip(&s, "a", RoutineSkipRow { routine_id: "x".into(), at: iso(now), why: "paused".into() });
        let runs = runs_view(&s, "a");
        assert_eq!((runs.runs.len(), runs.runs[0].told, runs.skipped.len()), (2, Some(false), 1));
        assert_eq!(last_run(&s, "a", "x").unwrap().text, "Nothing new.");
        let text = routine_text(&of_agent(&s, "a")[0], last_run(&s, "a", "x").as_ref(), true);
        assert!(text.contains("nothing new") && text.contains("asleep") && text.contains("Nothing new."), "{text}");

        // Paused agents.
        assert!(!is_paused(&s, "a"));
        set_paused(&s, "a", true);
        assert!(is_paused(&s, "a") && !is_paused(&s, "b"));
        set_paused(&s, "a", false);
        assert!(!is_paused(&s, "a"));
    }

    #[test]
    fn watching_keeps_the_people_its_work_reached() {
        let s = Storage::in_memory_for_tests();
        let f = follows(&s, "a");
        assert!(f.people.is_empty() && f.settings.reply && f.settings.meeting && f.settings.routine && !f.clips_here);
        let f = set_follows(&s, "a", Some(false), None, None, None);
        assert!(!f.settings.reply && f.settings.meeting && !f.settings.clips);
        let people = parse_people(r#"Here: {"people": [{"name": "Sidney Mathur", "site": "linkedin.com", "did": "sent"}, {"name": "x@y.com", "site": "mail"}, {"name": "Vir Shah", "did": "waved"}]}"#, "2026-12-11T10:00:00Z");
        assert_eq!(people.iter().map(|p| (p.name.as_str(), p.did.as_str())).collect::<Vec<_>>(), vec![("Sidney Mathur", "sent"), ("Vir Shah", "done")]);
        assert!(parse_people("no json", "").is_empty());
        let merged = merge_people(people.clone(), vec![Followed { name: "sidney  mathur".into(), site: "x.com".into(), profile: None, did: "invited".into(), at: "2026-12-12".into() }]);
        assert_eq!(merged.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(), vec!["sidney  mathur", "Vir Shah"], "one row per person, newest first");
        assert!(may_notify(&[], 0) && !may_notify(&[1, 2, 3], 10) && may_notify(&[1, 2, 3], 10 + DAY_MS));
        assert_eq!(headline(&json!({ "kind": "reply", "person": "Sidney Mathur", "app": "email" })), "Sidney replied on email.");
        assert_eq!(headline(&json!({ "kind": "meeting", "person": "Sidney Mathur", "when": "tomorrow at 11:00" })), "You meet Sidney Mathur tomorrow at 11:00.");
        let t = event_text(&json!({ "kind": "reply", "person": "Sidney Mathur", "app": "email", "when": "10:02", "text": "Sounds good,\n let's talk" }), Some(&people[0]));
        assert!(t.contains("Sidney Mathur wrote on email at 10:02: \"Sounds good, let's talk\"") && t.contains("sent on linkedin.com"), "{t}");
        assert!(quiet_answer("Nothing new.", "nothing new") && quiet_answer("nothing to do", "nothing to do"));
        assert!(!quiet_answer("Nothing new on LinkedIn, but Asha wrote back and asked for a call tomorrow, which needs you to pick a time before noon.", "nothing new"));
        for w in [headline(&json!({ "kind": "reply", "person": "A", "app": "" })), GONE.to_string()] {
            plain(&w);
        }
    }

    #[test]
    fn new_clips_are_offered_once_with_three_buttons_or_cut_when_the_switch_is_on() {
        let ev = json!({ "kind": "clips", "folder": "Launch day", "clips": 8, "about": "about 5 min", "recorded": "10 Dec", "names": [] });
        assert_eq!(clips_title(&ev), "8 new clips came in.");
        assert_eq!(clips_why(&ev), "8 new clips came in: \"Launch day\", about 5 minutes, recorded 10 Dec.");
        assert_eq!(clips_news(&ev), "New clips came in: \"Launch day\", 8 clips, about 5 minutes.");
        let goal = crate::prompts::plain(&clips_goal(&ev)).into_owned();
        assert!(goal.starts_with("Cut a reel from the clips in the folder \"Launch day\" (8 clips, about 5 min, recorded 10 Dec)") && goal.contains("Export nothing before my yes."), "{goal}");
        let loose = json!({ "kind": "clips", "folder": "", "clips": 1, "about": "", "recorded": "", "names": ["IMG_4300.mov"] });
        assert_eq!(clips_where(&loose), "the clips in no folder: IMG_4300.mov");
        assert_eq!(clips_key(&loose), "loose img_4300.mov");
        assert_eq!(clips_why(&loose), "1 new clip came in.");
        assert_eq!(spoken("about 1 min"), "about 1 minute");
        // Said once; while it is busy or Edits is away, again later.
        assert_eq!(clips_plan(true, false, true, false).0, "already said");
        let (w, h) = clips_plan(false, true, true, false);
        assert!(w == "not now" && h.later && !h.posted);
        assert!(clips_plan(false, false, false, true).1.later, "Edits not connected");
        assert_eq!(clips_plan(false, false, true, false).0, "offer");
        assert_eq!(clips_plan(false, false, true, true).0, "cut");
        // The buttons: Not these closes it; Always turns the switch on and cuts.
        let s = Storage::in_memory_for_tests();
        let offer = clips_offer(&ev);
        s.set_string_setting(&clips_offers_key("a"), &serde_json::to_string(&vec![offer.clone()]).unwrap());
        assert!(clips_choice(&s, "a", "Cut a reel from something else").is_none());
        let (c, cut) = clips_choice(&s, "a", &offer.always).unwrap();
        assert!(matches!(c, ClipsChoice::Always) && cut == offer.cut);
        assert_eq!(clips_chosen(&s, "a", &offer.always, &c), Some(CLIPS_ALWAYS_SAID));
        assert!(follows(&s, "a").settings.clips, "New clips arrive is on");
        assert!(clips_choice(&s, "a", &offer.not).is_none(), "the offer is closed");
        s.set_string_setting(&clips_offers_key("a"), &serde_json::to_string(&vec![offer.clone()]).unwrap());
        assert!(matches!(clips_choice(&s, "a", &offer.not), Some((ClipsChoice::Leave, _))));
        for w in [CLIPS_LEFT, CLIPS_ALWAYS_SAID, CLIPS_QUESTION] {
            assert!(!w.contains('\u{2014}') && !w.contains('\u{2013}'), "{w}");
        }
    }

    /// A morning check (watches.rs) is a daily routine that runs at once the
    /// first time, reads only, and always ends in its NUMBERS line.
    #[test]
    fn a_morning_check_runs_now_then_daily_and_always_reports() {
        let s = Storage::in_memory_for_tests();
        let now_local = fri();
        let now = to_ms(now_local);
        let id = add_report(&s, "a", "Users and sign-ups", "Read the admin. NUMBERS line last.", (7, 30), true, now, now_local).unwrap();
        let mut all = read(&s);
        let r = all.iter().find(|r| r.id == id).cloned().unwrap();
        assert!(r.report && r.enabled && r.next_run_at == now, "due at once");
        let (starts, _) = plan_tick(&mut all, now, now_local, &|_| false, &|_| false);
        assert_eq!(starts.len(), 1);
        assert_eq!(all[0].next_run_at, to_ms(at(2026, 12, 12, 7, 30)), "then every day at 7:30");
        let text = routine_text(&starts[0].routine, None, false);
        assert!(text.contains(REPORT_RULE) && !text.contains(ROUTINE_RULE), "never told it may say Nothing new");
        assert_eq!(list_view(&s, "a")[0].may.as_deref(), Some("read"));
        assert!(add_report(&s, "a", "", "", (7, 30), true, now, now_local).is_err());
        assert!(add_report(&s, "a", "x", "y", (25, 0), true, now, now_local).is_err());
    }
}
