//! The portrait, layer 1: what can be MEASURED about how the reader spends
//! their days, with no model involved.
//!
//! The profile (`profile.rs`) describes one week in prose and is rewritten
//! from scratch each time, so it cannot say what the reader never misses
//! or when their day really starts -- those need many days compared with
//! each other. This module compares them: where the time goes, the shape
//! of a day, how long a sitting lasts, what turns up on nearly every day,
//! what they do late at night, and how quickly they answer the people they
//! write to.
//!
//! Measured, never inferred. Every number here is counted from episodes
//! and messages, so a later reasoning layer (what they like, what they say
//! versus what they do) reasons over facts instead of guessing at them.
//!
//! Two honesty rules the numbers keep:
//! - It only sees what Smart Jelly reads -- the apps and sites the reader
//!   chose -- so it is a portrait of their screen, and says so.
//! - A day runs from 4 am to 4 am. Work at 1 am belongs to the evening
//!   before it, which is how the person lived it.

use std::collections::{BTreeMap, HashMap, HashSet};

use chrono::{Local, TimeZone, Timelike};
use serde::{Deserialize, Serialize};

use crate::storage::Storage;

const DAY_MS: i64 = 86_400_000;
const MIN_MS: i64 = 60_000;
/// Where one day ends and the next begins.
const DAY_STARTS_HOUR: i64 = 4;
/// On at least this share of active days, it is something they never miss.
pub const NEVER_MISSES: f64 = 0.8;
/// On at least this share, it is something they do most days.
pub const MOST_DAYS: f64 = 0.6;
/// Fewer active days than this, and "every day" means nothing yet.
pub const MIN_DAYS_FOR_HABITS: usize = 5;

/// One stretch of activity, as this module needs it.
#[derive(Clone, Debug)]
pub struct Ep {
    pub start: i64,
    pub end: i64,
    pub title: String,
    pub activity: String,
    pub subject: Option<String>,
    pub apps: Vec<String>,
    pub workstream: Option<String>,
}

impl Ep {
    fn minutes(&self) -> i64 {
        ((self.end - self.start).max(0) + MIN_MS / 2) / MIN_MS
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Share {
    pub name: String,
    pub minutes: i64,
    pub days: usize,
    /// Of all observed minutes, rounded.
    pub pct: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Rhythm {
    /// "09:40" -- the median first activity of a day.
    pub usual_start: String,
    /// "01:30" -- the median last activity, after midnight when it is.
    pub usual_end: String,
    pub minutes_per_day: i64,
    /// Observed minutes in each clock hour, summed over every day.
    pub by_hour: Vec<i64>,
    /// "22:00–02:00" -- the run of hours holding the most time.
    pub peak: String,
    pub weekday_days: usize,
    pub weekend_days: usize,
    pub weekday_minutes_per_day: i64,
    pub weekend_minutes_per_day: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Sitting {
    pub title: String,
    pub minutes: i64,
    pub day: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Focus {
    pub stretches: usize,
    pub median_minutes: i64,
    pub p75_minutes: i64,
    /// Stretches started per observed hour: how often attention moves.
    pub switches_per_hour: f64,
    pub longest: Vec<Sitting>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Habit {
    pub what: String,
    /// app | activity | project | subject
    pub kind: String,
    pub days: usize,
    pub of_days: usize,
    pub pct: i64,
    /// Median time of its first appearance on a day.
    pub usual_time: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Pace {
    pub name: String,
    pub app: String,
    pub sent: usize,
    pub replies: usize,
    pub median_reply_minutes: Option<i64>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Measured {
    pub from: i64,
    pub to: i64,
    pub active_days: usize,
    pub span_days: i64,
    pub minutes: i64,
    pub by_activity: Vec<Share>,
    pub by_app: Vec<Share>,
    pub by_project: Vec<Share>,
    pub by_subject: Vec<Share>,
    pub rhythm: Rhythm,
    pub focus: Focus,
    pub never_misses: Vec<Habit>,
    pub most_days: Vec<Habit>,
    pub late_night: Vec<Share>,
    pub people: Vec<Pace>,
}

/// The 4-am day an instant belongs to, as "2026-10-07".
fn day_of(ms: i64) -> String {
    Local
        .timestamp_millis_opt(ms - DAY_STARTS_HOUR * 3_600_000)
        .single()
        .map(|t| t.format("%Y-%m-%d").to_string())
        .unwrap_or_default()
}

fn day_label(ms: i64) -> String {
    Local
        .timestamp_millis_opt(ms - DAY_STARTS_HOUR * 3_600_000)
        .single()
        .map(|t| t.format("%a %-d %b").to_string())
        .unwrap_or_default()
}

fn is_weekend(ms: i64) -> bool {
    use chrono::{Datelike, Weekday};
    Local
        .timestamp_millis_opt(ms - DAY_STARTS_HOUR * 3_600_000)
        .single()
        .is_some_and(|t| matches!(t.weekday(), Weekday::Sat | Weekday::Sun))
}

/// Minutes since the day began at 4 am: 0 at 04:00, 1260 at 01:00.
fn day_minute(ms: i64) -> i64 {
    Local
        .timestamp_millis_opt(ms)
        .single()
        .map(|t| ((t.hour() as i64 + 24 - DAY_STARTS_HOUR) % 24) * 60 + t.minute() as i64)
        .unwrap_or(0)
}

fn clock(day_min: i64) -> String {
    let m = (day_min + DAY_STARTS_HOUR * 60).rem_euclid(24 * 60);
    format!("{:02}:{:02}", m / 60, m % 60 / 5 * 5)
}

fn median(v: &mut [i64]) -> i64 {
    if v.is_empty() {
        return 0;
    }
    v.sort_unstable();
    v[v.len() / 2]
}

fn pct(part: i64, whole: i64) -> i64 {
    if whole <= 0 { 0 } else { (part * 100 + whole / 2) / whole }
}

fn shares(map: HashMap<String, (i64, HashSet<String>)>, total: i64, keep: usize) -> Vec<Share> {
    let mut v: Vec<Share> = map
        .into_iter()
        .filter(|(name, (m, _))| !name.trim().is_empty() && *m > 0)
        .map(|(name, (minutes, days))| Share { name, minutes, days: days.len(), pct: pct(minutes, total) })
        .collect();
    v.sort_by(|a, b| b.minutes.cmp(&a.minutes).then(a.name.cmp(&b.name)));
    v.truncate(keep);
    v
}

/// Observed minutes in each local clock hour.
fn spread_by_hour(eps: &[Ep]) -> Vec<i64> {
    let mut hours = vec![0i64; 24];
    for e in eps {
        let mut t = e.start;
        while t < e.end {
            let Some(local) = Local.timestamp_millis_opt(t).single() else { break };
            let into_hour = (local.minute() as i64) * MIN_MS + (local.second() as i64) * 1000;
            let next = (t - into_hour + 3_600_000).min(e.end);
            hours[local.hour() as usize] += (next - t) / MIN_MS;
            t = next;
        }
    }
    hours
}

/// The four-hour run of the clock holding the most time, wrapping midnight.
fn peak_window(by_hour: &[i64]) -> String {
    const W: usize = 4;
    if by_hour.iter().all(|m| *m == 0) {
        return String::new();
    }
    let best = (0..24).max_by_key(|h| (0..W).map(|i| by_hour[(h + i) % 24]).sum::<i64>()).unwrap_or(0);
    format!("{:02}:00–{:02}:00", best, (best + W) % 24)
}

/// Everything measurable from these stretches and reply records.
pub fn measure(eps: &[Ep], people: Vec<Pace>, from: i64, to: i64) -> Measured {
    let eps: Vec<&Ep> = eps.iter().filter(|e| e.end > e.start).collect();
    let total: i64 = eps.iter().map(|e| e.minutes()).sum();
    let days: BTreeMap<String, Vec<&Ep>> = eps.iter().fold(BTreeMap::new(), |mut m, e| {
        m.entry(day_of(e.start)).or_insert_with(Vec::new).push(*e);
        m
    });
    let active_days = days.len();

    // Where the time goes.
    let mut by_activity: HashMap<String, (i64, HashSet<String>)> = HashMap::new();
    let mut by_app: HashMap<String, (i64, HashSet<String>)> = HashMap::new();
    let mut by_project: HashMap<String, (i64, HashSet<String>)> = HashMap::new();
    let mut by_subject: HashMap<String, (i64, HashSet<String>)> = HashMap::new();
    let mut late: HashMap<String, (i64, HashSet<String>)> = HashMap::new();
    for e in &eps {
        let (m, d) = (e.minutes(), day_of(e.start));
        let add = |map: &mut HashMap<String, (i64, HashSet<String>)>, k: &str, m: i64| {
            let slot = map.entry(k.to_string()).or_default();
            slot.0 += m;
            slot.1.insert(d.clone());
        };
        add(&mut by_activity, &e.activity, m);
        // Split across the apps a stretch spanned: a call in a browser
        // with notes open is not twice as long as the call.
        let n = e.apps.len().max(1) as i64;
        for a in &e.apps {
            add(&mut by_app, a, m / n);
        }
        if let Some(w) = &e.workstream {
            add(&mut by_project, w, m);
        }
        if let Some(s) = e.subject.as_deref().filter(|s| !s.trim().is_empty()) {
            add(&mut by_subject, s.trim(), m);
        }
        // Late night: started between 23:00 and 04:00.
        let hour = Local.timestamp_millis_opt(e.start).single().map(|t| t.hour()).unwrap_or(12);
        if hour >= 23 || hour < DAY_STARTS_HOUR as u32 {
            let what = e.workstream.clone().or_else(|| e.subject.clone()).unwrap_or_else(|| e.title.clone());
            add(&mut late, &what, m);
        }
    }

    // The shape of a day.
    let mut firsts: Vec<i64> = Vec::new();
    let mut lasts: Vec<i64> = Vec::new();
    let (mut wd, mut we, mut wd_min, mut we_min) = (0usize, 0usize, 0i64, 0i64);
    for list in days.values() {
        firsts.push(list.iter().map(|e| day_minute(e.start)).min().unwrap_or(0));
        // From the start plus its length, so a stretch ending at 01:30
        // ends at 01:30, and one running past 4 am stays in its own day.
        lasts.push(list.iter().map(|e| (day_minute(e.start) + e.minutes()).min(24 * 60 - 1)).max().unwrap_or(0));
        let mins: i64 = list.iter().map(|e| e.minutes()).sum();
        if is_weekend(list[0].start) {
            we += 1;
            we_min += mins;
        } else {
            wd += 1;
            wd_min += mins;
        }
    }
    let by_hour = spread_by_hour(&eps.iter().map(|e| (*e).clone()).collect::<Vec<_>>());
    let rhythm = Rhythm {
        usual_start: if firsts.is_empty() { String::new() } else { clock(median(&mut firsts)) },
        usual_end: if lasts.is_empty() { String::new() } else { clock(median(&mut lasts)) },
        minutes_per_day: if active_days == 0 { 0 } else { total / active_days as i64 },
        peak: peak_window(&by_hour),
        by_hour,
        weekday_days: wd,
        weekend_days: we,
        weekday_minutes_per_day: if wd == 0 { 0 } else { wd_min / wd as i64 },
        weekend_minutes_per_day: if we == 0 { 0 } else { we_min / we as i64 },
    };

    // How long a sitting lasts.
    let mut lens: Vec<i64> = eps.iter().map(|e| e.minutes()).collect();
    lens.sort_unstable();
    let p75 = lens.get((lens.len() * 3) / 4).copied().unwrap_or(0);
    let mut longest: Vec<&&Ep> = eps.iter().collect();
    longest.sort_by_key(|e| std::cmp::Reverse(e.minutes()));
    let focus = Focus {
        stretches: eps.len(),
        median_minutes: median(&mut lens.clone()),
        p75_minutes: p75,
        switches_per_hour: if total == 0 { 0.0 } else { (eps.len() as f64 * 60.0 / total as f64 * 10.0).round() / 10.0 },
        longest: longest
            .iter()
            .take(5)
            .map(|e| Sitting { title: e.title.clone(), minutes: e.minutes(), day: day_label(e.start) })
            .collect(),
    };

    // What turns up on (nearly) every active day, and when it first does.
    let mut seen: HashMap<(String, String), BTreeMap<String, i64>> = HashMap::new();
    for e in &eps {
        let d = day_of(e.start);
        let at = day_minute(e.start);
        let mut keys: Vec<(String, String)> = vec![("activity".into(), e.activity.clone())];
        keys.extend(e.apps.iter().map(|a| ("app".to_string(), a.clone())));
        if let Some(w) = &e.workstream {
            keys.push(("project".into(), w.clone()));
        }
        if let Some(s) = e.subject.as_deref().filter(|s| !s.trim().is_empty()) {
            keys.push(("subject".into(), s.trim().to_string()));
        }
        for k in keys {
            let first = seen.entry(k).or_default().entry(d.clone()).or_insert(at);
            *first = (*first).min(at);
        }
    }
    let mut habits: Vec<Habit> = if active_days < MIN_DAYS_FOR_HABITS {
        Vec::new()
    } else {
        seen.into_iter()
            .filter(|((_, what), _)| !what.trim().is_empty())
            .map(|((kind, what), per_day)| {
                let mut times: Vec<i64> = per_day.values().copied().collect();
                Habit {
                    what,
                    kind,
                    days: per_day.len(),
                    of_days: active_days,
                    pct: pct(per_day.len() as i64, active_days as i64),
                    usual_time: clock(median(&mut times)),
                }
            })
            .filter(|h| h.days as f64 >= active_days as f64 * MOST_DAYS)
            .collect()
    };
    habits.sort_by(|a, b| b.days.cmp(&a.days).then(a.kind.cmp(&b.kind)).then(a.what.cmp(&b.what)));
    let (never_misses, most_days): (Vec<Habit>, Vec<Habit>) =
        habits.into_iter().partition(|h| h.days as f64 >= h.of_days as f64 * NEVER_MISSES);

    Measured {
        from,
        to,
        active_days,
        span_days: ((to - from) / DAY_MS).max(1),
        minutes: total,
        by_activity: shares(by_activity, total, 8),
        by_app: shares(by_app, total, 10),
        by_project: shares(by_project, total, 10),
        by_subject: shares(by_subject, total, 12),
        rhythm,
        focus,
        never_misses,
        most_days,
        late_night: shares(late, total, 8),
        people,
    }
}

// ------------------------------------------------------------ from storage

fn load_episodes(storage: &Storage, from: i64, to: i64) -> Vec<Ep> {
    let projects: HashMap<String, String> = storage.with_conn(|c| {
        c.prepare(
            "SELECT e.dst_id, w.title FROM memory_edges e JOIN workstreams w ON w.id = e.src_id
             WHERE e.src_kind = 'workstream' AND e.dst_kind = 'episode'",
        )
        .and_then(|mut s| s.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))).map(|rows| rows.filter_map(Result::ok).collect()))
        .unwrap_or_default()
    });
    storage
        .episodes_between(from, to)
        .into_iter()
        .map(|e| Ep {
            start: e.started_at,
            end: e.ended_at,
            workstream: projects.get(&e.id).cloned(),
            title: e.title,
            activity: e.activity,
            subject: e.subject,
            // macOS's own processes were recorded before reading became
            // opt-in (0.1.16); they are not an app anyone works in.
            apps: e.apps.into_iter().filter(|a| !crate::reading::is_system_process(a)).collect(),
        })
        .collect()
}

/// How quickly the reader answers each person: for each run of messages
/// from them, the time until the reader's next message in that thread.
/// Direct threads only, from chat apps, never a browser tab.
fn load_pace(storage: &Storage, from: i64) -> Vec<Pace> {
    struct Row {
        conv: String,
        name: String,
        app: String,
        outgoing: bool,
        ts: i64,
    }
    let rows: Vec<Row> = storage.with_conn(|c| {
        c.prepare(
            "SELECT m.conversation_id,
                    COALESCE((SELECT p.display_name FROM messages i JOIN people p ON p.id = i.person_id
                              WHERE i.conversation_id = m.conversation_id AND i.person_id IS NOT NULL LIMIT 1), c.title),
                    c.app_name, m.direction = 'outgoing', m.ts_utc
             FROM messages m JOIN conversations c ON c.id = m.conversation_id
             WHERE COALESCE(c.is_group, 0) = 0 AND m.ts_utc >= ?1 AND m.ts_is_real = 1
             ORDER BY m.conversation_id, m.ts_utc",
        )
        .and_then(|mut s| {
            s.query_map([from], |r| Ok(Row { conv: r.get(0)?, name: r.get(1)?, app: r.get(2)?, outgoing: r.get(3)?, ts: r.get(4)? }))
                .map(|rows| rows.filter_map(Result::ok).collect())
        })
        .unwrap_or_default()
    });
    let mut by: HashMap<String, (String, String, usize, Vec<i64>)> = HashMap::new();
    let mut waiting_since: HashMap<String, i64> = HashMap::new();
    for r in rows.iter().filter(|r| !Storage::is_browser_app(&r.app)) {
        let slot = by.entry(r.conv.clone()).or_insert_with(|| (r.name.clone(), r.app.clone(), 0, Vec::new()));
        if r.outgoing {
            slot.2 += 1;
            if let Some(since) = waiting_since.remove(&r.conv) {
                // Over three days is a new conversation, not a slow reply.
                if r.ts - since <= 3 * DAY_MS {
                    slot.3.push((r.ts - since) / MIN_MS);
                }
            }
        } else {
            waiting_since.entry(r.conv.clone()).or_insert(r.ts);
        }
    }
    // A thread with yourself (notes to self, your own number) is not
    // someone you answer.
    let mut me: Vec<String> = storage.get_self_identities().into_iter().map(|n| n.trim().to_lowercase()).collect();
    me.push(crate::notch::user_first_name(storage).trim().to_lowercase());
    me.retain(|n| !n.is_empty());
    let mut out: Vec<Pace> = by
        .into_values()
        .filter(|(_, _, sent, _)| *sent > 0)
        .filter(|(name, _, _, _)| !me.contains(&name.trim().to_lowercase()))
        .map(|(name, app, sent, mut lat)| Pace {
            name,
            app,
            sent,
            replies: lat.len(),
            median_reply_minutes: if lat.is_empty() { None } else { Some(median(&mut lat)) },
        })
        .collect();
    out.sort_by(|a, b| b.sent.cmp(&a.sent).then(a.name.cmp(&b.name)));
    out.truncate(10);
    out
}

pub fn measure_storage(storage: &Storage, now: i64, days: i64) -> Measured {
    let from = now - days * DAY_MS;
    let eps = load_episodes(storage, from, now);
    let first = eps.iter().map(|e| e.start).min().unwrap_or(from);
    measure(&eps, load_pace(storage, from), first, now)
}

// --------------------------------------------------------------- as words

fn mins(m: i64) -> String {
    match m {
        m if m >= 60 => format!("{}h {:02}m", m / 60, m % 60),
        m => format!("{m}m"),
    }
}

/// The measurements in plain words: for a person to read, and as material
/// for the reasoning layer.
pub fn render(m: &Measured) -> String {
    render_with(m, true, true)
}

/// `topics`: the raw project and subject lists, which the reasoning layer
/// replaces with merged projects. `people`: the reply-pace list, which it
/// lists with its own tokens.
fn render_with(m: &Measured, topics: bool, people: bool) -> String {
    let mut o = String::new();
    o.push_str(&format!(
        "MEASURED FROM WHAT SMART JELLY READS ({} active days over {} days; {} observed, about {} a day)\n",
        m.active_days,
        m.span_days,
        mins(m.minutes),
        mins(m.rhythm.minutes_per_day)
    ));
    let list = |o: &mut String, head: &str, v: &[Share]| {
        if v.is_empty() {
            return;
        }
        o.push_str(&format!("\n{head}\n"));
        for s in v {
            o.push_str(&format!("  {:>3}%  {:>8}  on {:>2} day(s)  {}\n", s.pct, mins(s.minutes), s.days, s.name));
        }
    };
    o.push_str(&format!(
        "\nTHE SHAPE OF A DAY\n  usually starts {}, usually ends {}; most time between {}\n  weekdays: {} day(s), ~{} a day · weekends: {} day(s), ~{} a day\n",
        m.rhythm.usual_start,
        m.rhythm.usual_end,
        m.rhythm.peak,
        m.rhythm.weekday_days,
        mins(m.rhythm.weekday_minutes_per_day),
        m.rhythm.weekend_days,
        mins(m.rhythm.weekend_minutes_per_day)
    ));
    let bar_max = m.rhythm.by_hour.iter().copied().max().unwrap_or(1).max(1);
    o.push_str("  by hour (all days summed):\n");
    for i in 0..24 {
        let h = (i + DAY_STARTS_HOUR as usize) % 24;
        let v = m.rhythm.by_hour[h];
        if v > 0 {
            o.push_str(&format!("    {h:02}:00 {:<30} {}\n", "█".repeat(((v * 30) / bar_max).max(1) as usize), mins(v)));
        }
    }
    o.push_str(&format!(
        "\nFOCUS\n  {} stretches; median {}, a quarter last over {}; attention moves {} times an hour\n  longest:\n",
        m.focus.stretches,
        mins(m.focus.median_minutes),
        mins(m.focus.p75_minutes),
        m.focus.switches_per_hour
    ));
    for s in &m.focus.longest {
        o.push_str(&format!("    {} -- {} ({})\n", mins(s.minutes), s.title, s.day));
    }
    list(&mut o, "WHERE THE TIME GOES, BY KIND", &m.by_activity);
    if topics {
        list(&mut o, "BY PROJECT", &m.by_project);
        list(&mut o, "BY SUBJECT", &m.by_subject);
    }
    list(&mut o, "BY APP", &m.by_app);
    if m.active_days < MIN_DAYS_FOR_HABITS {
        o.push_str(&format!("\nNEVER MISSES\n  not enough days yet ({} of {MIN_DAYS_FOR_HABITS})\n", m.active_days));
    } else {
        for (head, v) in [("NEVER MISSES (80% of days or more)", &m.never_misses), ("MOST DAYS (60–80%)", &m.most_days)] {
            o.push_str(&format!("\n{head}\n"));
            if v.is_empty() {
                o.push_str("  nothing\n");
            }
            for h in v.iter() {
                o.push_str(&format!("  {:>3}%  {:>2}/{} days  {:<8} {} (first around {})\n", h.pct, h.days, h.of_days, h.kind, h.what, h.usual_time));
            }
        }
    }
    list(&mut o, "LATE AT NIGHT (started 23:00–04:00)", &m.late_night);
    if people && !m.people.is_empty() {
        o.push_str("\nWHO YOU WRITE TO, AND HOW FAST YOU ANSWER\n");
        for p in &m.people {
            o.push_str(&format!(
                "  {:>3} sent  {:<28} {:<10} {}\n",
                p.sent,
                p.name,
                p.app,
                match p.median_reply_minutes {
                    Some(r) => format!("replies in ~{} (from {} replies)", mins(r), p.replies),
                    None => "no reply timing yet".into(),
                }
            ));
        }
    }
    o
}

// ======================================================= layer 2: reasoned
//
// The measurements say where the time goes; they cannot say what it means.
// Six names for one product read as six small projects, and minutes alone
// cannot tell work someone loves from work they have to do. Two model
// calls close that gap, each over material code assembled and tokenised:
//
// 1. `PROJECTS_INSTRUCTIONS`: group the subjects of the reader's days into
//    the real projects and areas of their life. Code then MEASURES each
//    merged project from its episodes -- the model never states a number.
// 2. `TRAITS_INSTRUCTIONS`: reason over the measurements, what they told
//    Jelly, their open loops and what they asked lately, and return
//    changes to the list of traits: rhythm, what they are drawn to, what
//    they have to do, relationships, and where what they say and what they
//    do part ways.
//
// Code verifies every trait: evidence must be tokens that were shown; any
// number it states must appear verbatim in the material (a statistic the
// model computed itself is a statistic nobody measured); a trait the
// reader rejected is never proposed again; the reader's confirmed ones are
// never rewritten. Traits accumulate across runs rather than being
// rewritten each time, so understanding builds instead of resetting.

/// Days between reasoning passes.
const REASON_EVERY_MS: i64 = 24 * 3_600_000;
const KEY_REASONED_AT: &str = "portrait_reasoned_at";
const KEY_SNAPSHOT: &str = "portrait_snapshot";
/// How far back the portrait looks.
pub const WINDOW_DAYS: i64 = 90;
const MAX_TRAIT_OPS: usize = 14;

pub const TRAIT_KINDS: [&str; 8] = ["rhythm", "habit", "drawn_to", "chore", "focus", "relationship", "say_vs_do", "interest"];

/// One subject of the reader's days and the stretches under it.
struct Group {
    name: String,
    eps: Vec<usize>,
}

pub struct Catalogue {
    pub text: String,
    groups: HashMap<String, Group>,
    eps: Vec<Ep>,
}

fn group_key(e: &Ep) -> String {
    e.subject.as_deref().map(str::trim).filter(|s| !s.is_empty()).map(String::from).unwrap_or_else(|| e.title.trim().to_string())
}

fn is_late(ms: i64) -> bool {
    let h = Local.timestamp_millis_opt(ms).single().map(|t| t.hour()).unwrap_or(12);
    h >= 23 || h < DAY_STARTS_HOUR as u32
}

/// The subjects of the reader's days, biggest first, each with a token.
pub fn catalogue(eps: Vec<Ep>) -> Catalogue {
    let mut by: Vec<(String, Vec<usize>)> = Vec::new();
    let mut index: HashMap<String, usize> = HashMap::new();
    for (i, e) in eps.iter().enumerate() {
        let key = group_key(e);
        if key.is_empty() {
            continue;
        }
        let slot = *index.entry(key.to_lowercase()).or_insert_with(|| {
            by.push((key.clone(), Vec::new()));
            by.len() - 1
        });
        by[slot].1.push(i);
    }
    let minutes = |ix: &[usize]| ix.iter().map(|i| eps[*i].minutes()).sum::<i64>();
    by.sort_by(|a, b| minutes(&b.1).cmp(&minutes(&a.1)));
    let mut text = String::from("THE SUBJECTS OF THEIR DAYS (biggest first; time is what Smart Jelly saw):\n");
    let mut groups = HashMap::new();
    for (n, (name, ix)) in by.into_iter().take(150).enumerate() {
        let token = format!("S{}", n + 1);
        let days: HashSet<String> = ix.iter().map(|i| day_of(eps[*i].start)).collect();
        let late: i64 = ix.iter().filter(|i| is_late(eps[**i].start)).map(|i| eps[*i].minutes()).sum();
        let mut acts: HashMap<&str, i64> = HashMap::new();
        let mut apps: HashMap<&str, i64> = HashMap::new();
        let mut titles: Vec<&str> = Vec::new();
        for i in &ix {
            let e = &eps[*i];
            *acts.entry(e.activity.as_str()).or_default() += e.minutes();
            for a in &e.apps {
                *apps.entry(a.as_str()).or_default() += e.minutes();
            }
            if !e.title.eq_ignore_ascii_case(&name) && titles.len() < 2 && !titles.contains(&e.title.as_str()) {
                titles.push(e.title.as_str());
            }
        }
        let top = |m: HashMap<&str, i64>, k: usize| {
            let mut v: Vec<(&str, i64)> = m.into_iter().collect();
            v.sort_by(|a, b| b.1.cmp(&a.1));
            v.into_iter().take(k).map(|(n, _)| n.to_string()).collect::<Vec<_>>().join(", ")
        };
        text.push_str(&format!(
            "  {token} [{}] {} -- {} on {} day(s){}{}{}\n",
            top(acts, 1),
            name,
            mins(minutes(&ix)),
            days.len(),
            if late > 0 { format!(", {} late at night", mins(late)) } else { String::new() },
            if titles.is_empty() { String::new() } else { format!("; e.g. \"{}\"", titles.join("\", \"")) },
            {
                let a = top(apps, 2);
                if a.is_empty() { String::new() } else { format!(" ({a})") }
            }
        ));
        groups.insert(token, Group { name, eps: ix });
    }
    Catalogue { text, groups, eps }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Project {
    pub name: String,
    pub minutes: i64,
    /// Of all observed time.
    pub pct: i64,
    pub days: usize,
    pub of_days: usize,
    /// Of active days.
    pub day_pct: i64,
    pub usual_time: String,
    pub late_minutes: i64,
    pub longest_minutes: i64,
    pub includes: Vec<String>,
}

/// Measures each merged project from its stretches. The model only said
/// which subjects belong together; every number here is counted.
fn measure_projects(cat: &Catalogue, merged: &[(String, Vec<String>)], active_days: usize) -> Vec<Project> {
    let total: i64 = cat.eps.iter().map(|e| e.minutes()).sum();
    let mut out: Vec<Project> = merged
        .iter()
        .filter_map(|(name, tokens)| {
            let mut ix: Vec<usize> = Vec::new();
            let mut includes = Vec::new();
            for t in tokens {
                if let Some(g) = cat.groups.get(t) {
                    ix.extend(&g.eps);
                    includes.push(g.name.clone());
                }
            }
            ix.sort_unstable();
            ix.dedup();
            if ix.is_empty() {
                return None;
            }
            let eps: Vec<&Ep> = ix.iter().map(|i| &cat.eps[*i]).collect();
            let minutes: i64 = eps.iter().map(|e| e.minutes()).sum();
            let mut first_by_day: BTreeMap<String, i64> = BTreeMap::new();
            for e in &eps {
                let slot = first_by_day.entry(day_of(e.start)).or_insert(i64::MAX);
                *slot = (*slot).min(day_minute(e.start));
            }
            let mut firsts: Vec<i64> = first_by_day.values().copied().collect();
            Some(Project {
                name: name.clone(),
                minutes,
                pct: pct(minutes, total),
                days: first_by_day.len(),
                of_days: active_days,
                day_pct: pct(first_by_day.len() as i64, active_days as i64),
                usual_time: clock(median(&mut firsts)),
                late_minutes: eps.iter().filter(|e| is_late(e.start)).map(|e| e.minutes()).sum(),
                longest_minutes: eps.iter().map(|e| e.minutes()).max().unwrap_or(0),
                includes,
            })
        })
        .collect();
    out.sort_by(|a, b| b.minutes.cmp(&a.minutes));
    out
}

pub const PROJECTS_INSTRUCTIONS: &str = crate::named_prompt!("portrait.projects_instructions", "You group the subjects of one person's days into the real projects and areas of their life. You are given a list of subjects, each with a token (S1, S2, ...), the time spent and examples of what it was.\n\n- Names are often variants of one thing: a product under an old and a new name, its repository, its website, its admin panel, its launch. Put variants and parts of the same effort in ONE project, named the way the person would name it.\n- Running a company or a life has chores: accounts, billing, enrollments, paperwork. Group those as their own area, named plainly.\n- Time with or for one person or client is its own project when the subjects say so; name it for the work, not only the person.\n- Spare time (videos, films, music, sport) goes into one or a few areas by kind.\n- A subject belongs to at most one project. Leave out one-offs that fit nothing.\n- At most 15 projects. Never invent a subject token.\n\nRespond with one JSON object and nothing else:\n{\"projects\": [{\"name\": \"...\", \"includes\": [\"S1\", \"S4\", \"S9\"]}]}");

fn parse_projects(raw: &str, cat: &Catalogue) -> Vec<(String, Vec<String>)> {
    #[derive(Deserialize, Default)]
    #[serde(default)]
    struct P {
        name: String,
        includes: Vec<String>,
    }
    #[derive(Deserialize, Default)]
    #[serde(default)]
    struct Ps {
        projects: Vec<P>,
    }
    let start = raw.find('{').unwrap_or(0);
    let end = raw.rfind('}').map(|i| i + 1).unwrap_or(raw.len());
    let ps: Ps = serde_json::from_str(raw.get(start..end).unwrap_or("")).unwrap_or_default();
    let mut used: HashSet<String> = HashSet::new();
    ps.projects
        .into_iter()
        .take(15)
        .filter_map(|p| {
            let name: String = p.name.trim().chars().take(60).collect();
            let tokens: Vec<String> = p
                .includes
                .iter()
                .map(|t| t.chars().filter(|c| c.is_ascii_alphanumeric()).collect::<String>().to_ascii_uppercase())
                .filter(|t| cat.groups.contains_key(t) && used.insert(t.clone()))
                .collect();
            (!name.is_empty() && !tokens.is_empty()).then_some((name, tokens))
        })
        .collect()
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Snapshot {
    pub at: i64,
    pub measured: Measured,
    pub projects: Vec<Project>,
}

pub fn snapshot(storage: &Storage) -> Option<Snapshot> {
    serde_json::from_str(&storage.get_string_setting(KEY_SNAPSHOT, "")).ok()
}

#[derive(Clone, Debug, Serialize)]
pub struct Trait {
    pub id: String,
    pub kind: String,
    pub statement: String,
    pub detail: String,
    /// strong | moderate | weak, as the reasoning judged it.
    pub strength: String,
    /// inferred | user_confirmed
    pub confidence: String,
    /// active | rejected | retired
    pub status: String,
    pub person_id: Option<String>,
    pub evidence: Vec<String>,
    pub times_seen: i64,
    pub first_seen_at: i64,
    pub last_seen_at: i64,
}

fn traits_where(storage: &Storage, filter: &str) -> Vec<Trait> {
    storage.with_conn(|c| {
        let sql = format!(
            "SELECT id, kind, statement, detail, strength, confidence, status, person_id, evidence, times_seen, first_seen_at, last_seen_at
             FROM portrait_traits {filter} ORDER BY CASE status WHEN 'active' THEN 0 WHEN 'rejected' THEN 1 ELSE 2 END, last_seen_at DESC"
        );
        let Ok(mut stmt) = c.prepare(&sql) else { return Vec::new() };
        stmt.query_map([], |r| {
            let ev: String = r.get(8)?;
            Ok(Trait {
                id: r.get(0)?,
                kind: r.get(1)?,
                statement: r.get(2)?,
                detail: r.get(3)?,
                strength: r.get(4)?,
                confidence: r.get(5)?,
                status: r.get(6)?,
                person_id: r.get(7)?,
                evidence: serde_json::from_str(&ev).unwrap_or_default(),
                times_seen: r.get(9)?,
                first_seen_at: r.get(10)?,
                last_seen_at: r.get(11)?,
            })
        })
        .map(|rows| rows.filter_map(Result::ok).collect())
        .unwrap_or_default()
    })
}

pub fn traits(storage: &Storage) -> Vec<Trait> {
    traits_where(storage, "")
}

pub fn confirm_trait(storage: &Storage, id: &str) -> Result<(), String> {
    let n = storage.with_conn(|c| {
        c.execute(
            "UPDATE portrait_traits SET confidence = 'user_confirmed', status = 'active', updated_at = ?2 WHERE id = ?1",
            rusqlite::params![id, crate::jobs::now_ms()],
        )
        .unwrap_or(0)
    });
    if n == 0 { Err("Jelly does not have that one.".into()) } else { Ok(()) }
}

/// The reader's own wording. Counted as confirmed, so
/// the reasoning pass never revises or retires it.
pub fn edit_trait(storage: &Storage, id: &str, statement: &str, detail: &str) -> Result<(), String> {
    let statement = statement.split_whitespace().collect::<Vec<_>>().join(" ");
    if statement.is_empty() {
        return Err("Write what is true about you.".into());
    }
    let n = storage.with_conn(|c| {
        c.execute(
            "UPDATE portrait_traits SET statement = ?2, detail = ?3, confidence = 'user_confirmed', status = 'active', updated_at = ?4 WHERE id = ?1",
            rusqlite::params![id, statement, detail.trim(), crate::jobs::now_ms()],
        )
        .unwrap_or(0)
    });
    if n == 0 { Err("Jelly does not have that one.".into()) } else { Ok(()) }
}

/// Kept as rejected, so it is never proposed again.
pub fn reject_trait(storage: &Storage, id: &str) -> Result<(), String> {
    let n = storage.with_conn(|c| {
        c.execute(
            "UPDATE portrait_traits SET status = 'rejected', updated_at = ?2 WHERE id = ?1",
            rusqlite::params![id, crate::jobs::now_ms()],
        )
        .unwrap_or(0)
    });
    if n == 0 { Err("Jelly does not have that one.".into()) } else { Ok(()) }
}

/// What the traits pass reads, and what each token in it stands for.
pub struct TraitMaterial {
    pub text: String,
    /// token -> the line it stood for, kept as the trait's evidence.
    pub lines: HashMap<String, String>,
    /// "T3" -> trait id.
    pub current: HashMap<String, String>,
}

fn clip_words(s: &str, max: usize) -> String {
    let t = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if t.chars().count() <= max { t } else { format!("{}…", t.chars().take(max).collect::<String>()) }
}

pub fn trait_material(storage: &Storage, m: &Measured, projects: &[Project], now: i64) -> TraitMaterial {
    let mut lines: HashMap<String, String> = HashMap::new();
    let mut text = String::new();

    // The measurements, with each section tokenised.
    let mut measured = render_with(m, false, false);
    for (token, head) in [
        ("M1", "THE SHAPE OF A DAY"),
        ("M2", "FOCUS"),
        ("M3", "WHERE THE TIME GOES, BY KIND"),
        ("M4", "BY APP"),
        ("M5", "NEVER MISSES (80% of days or more)"),
        ("M6", "MOST DAYS (60–80%)"),
        ("M7", "LATE AT NIGHT (started 23:00–04:00)"),
    ] {
        let needle = format!("\n{head}\n");
        if measured.contains(&needle) {
            measured = measured.replacen(&needle, &format!("\n{token} {head}\n"), 1);
            lines.insert(token.to_string(), format!("Measured: {}", head.to_lowercase()));
        }
    }
    text.push_str(&measured);

    // Projects, merged and measured.
    if !projects.is_empty() {
        text.push_str("\nPROJECTS AND AREAS (merged from the subjects above; every number counted):\n");
        for (n, p) in projects.iter().enumerate() {
            let token = format!("PR{}", n + 1);
            let habit = if p.day_pct >= (NEVER_MISSES * 100.0) as i64 {
                "; never misses it"
            } else if p.day_pct >= (MOST_DAYS * 100.0) as i64 {
                "; most days"
            } else {
                ""
            };
            let line = format!(
                "{} -- {} ({}% of observed time), on {} of {} active days ({}%){habit}, usually first around {}, {} late at night, longest sitting {}",
                p.name,
                mins(p.minutes),
                p.pct,
                p.days,
                p.of_days,
                p.day_pct,
                p.usual_time,
                mins(p.late_minutes),
                mins(p.longest_minutes)
            );
            text.push_str(&format!("  {token} {line}; includes: {}\n", clip_words(&p.includes.join(", "), 200)));
            lines.insert(token, line);
        }
    }

    // People and pace.
    if !m.people.is_empty() {
        text.push_str("\nWHO THEY WRITE TO (direct chats; reply time is during live back-and-forth, not how long someone waited):\n");
        for (n, p) in m.people.iter().enumerate() {
            let token = format!("N{}", n + 1);
            let line = format!(
                "{} ({}): {} messages sent{}",
                p.name,
                p.app,
                p.sent,
                p.median_reply_minutes.map(|r| format!(", replies in about {}", mins(r))).unwrap_or_default()
            );
            text.push_str(&format!("  {token} {line}\n"));
            lines.insert(token, line);
        }
    }

    // What they said: about themselves, to do, and lately to Jelly.
    let mut told: Vec<crate::storage::Instruction> = Vec::new();
    for kind in ["about_me", "emphasize", "ignore"] {
        told.extend(storage.list_instructions(kind));
    }
    if !told.is_empty() {
        text.push_str("\nWHAT THEY TOLD JELLY ABOUT THEMSELVES:\n");
        for (n, i) in told.iter().rev().take(30).enumerate() {
            let token = format!("I{}", n + 1);
            let line = format!("They said ({}): {}", crate::episodes::clock_date(i.created_at), clip_words(&i.text, 200));
            text.push_str(&format!("  {token} {line}\n"));
            lines.insert(token, line);
        }
    }
    let open: Vec<crate::storage::Task> = storage.list_tasks().into_iter().filter(|t| t.status == "open").collect();
    if !open.is_empty() {
        text.push_str("\nTHEIR OPEN LOOPS (what they mean to do):\n");
        for (n, t) in open.iter().take(25).enumerate() {
            let token = format!("L{}", n + 1);
            let line = format!("Open since {}: {}", crate::episodes::clock_date(t.created_at), clip_words(&t.description, 140));
            text.push_str(&format!("  {token} {line}\n"));
            lines.insert(token, line);
        }
    }
    let asked: Vec<(String, i64)> = storage.with_conn(|c| {
        c.prepare(
            "SELECT t.text, t.created_at FROM session_turns t JOIN sessions s ON s.id = t.session_id
             WHERE s.kind IN ('voice', 'chat') AND t.speaker = 'user' AND t.created_at >= ?1 AND length(t.text) >= 12
             ORDER BY t.created_at DESC LIMIT 40",
        )
        .and_then(|mut s| s.query_map([now - 30 * DAY_MS], |r| Ok((r.get(0)?, r.get(1)?))).map(|rows| rows.filter_map(Result::ok).collect()))
        .unwrap_or_default()
    });
    if !asked.is_empty() {
        text.push_str("\nWHAT THEY SAID TO JELLY LATELY (look for stated priorities and plans):\n");
        for (n, (q, at)) in asked.iter().enumerate() {
            let token = format!("Q{}", n + 1);
            let line = format!("They said to Jelly ({}): {}", crate::episodes::clock_date(*at), clip_words(q, 180));
            text.push_str(&format!("  {token} {line}\n"));
            lines.insert(token, line);
        }
    }

    // How they work, as procedural memory already confirmed it.
    let how = crate::procedural::profile_lines(storage);
    if !how.is_empty() {
        text.push_str("\nHOW THEY LIKE THINGS DONE (procedural memory, for context; do not repeat these as traits):\n");
        text.push_str(&how.join("\n"));
        text.push('\n');
    }

    // The traits as they stand.
    let all = traits(storage);
    let mut current = HashMap::new();
    text.push_str("\nTRAITS JELLY ALREADY HOLDS:\n");
    let live: Vec<&Trait> = all.iter().filter(|t| t.status == "active").collect();
    if live.is_empty() {
        text.push_str("  (none yet)\n");
    }
    for (n, t) in live.iter().enumerate() {
        let token = format!("T{}", n + 1);
        current.insert(token.clone(), t.id.clone());
        text.push_str(&format!(
            "  {token} [{}; {}{}] {}{}\n",
            t.kind,
            t.strength,
            if t.confidence == "user_confirmed" { "; they confirmed it" } else { "" },
            t.statement,
            if t.detail.is_empty() { String::new() } else { format!(" -- {}", t.detail) }
        ));
    }
    let rejected: Vec<&Trait> = all.iter().filter(|t| t.status == "rejected").collect();
    if !rejected.is_empty() {
        text.push_str("\nREJECTED BY THEM (never propose these, or anything meaning the same):\n");
        for t in rejected.iter().take(40) {
            text.push_str(&format!("  - [{}] {}\n", t.kind, t.statement));
        }
    }
    TraitMaterial { text, lines, current }
}

pub const TRAITS_INSTRUCTIONS: &str = crate::named_prompt!("portrait.traits_instructions", "You are building Smart Jelly's understanding of one person: how their days actually go, what they are drawn to, what they have to do, who matters, and where what they say and what they do part ways. You are given measurements of their screen time (only the apps they let Smart Jelly read), their projects merged and measured, who they write to, what they told Jelly, their open loops, what they said to Jelly lately, and TRAITS JELLY ALREADY HOLDS (T items). Every item has a token.\n\nKINDS\n- rhythm: the shape of their days and weeks: when they start, peak and stop; weekdays against weekends.\n- habit: something they do on most days or at a set point in the day.\n- drawn_to: work they gravitate to. Minutes alone do not show this. Look for what they choose: long sittings, coming back to it late at night, returning to it day after day, starting it without anyone asking.\n- chore: work they have to do rather than choose: admin, accounts, setup, things that take time but that they never linger on.\n- focus: how they work: long sittings or many short ones, how often they switch.\n- relationship: the shape of their contact with one person, named in `person`: how much, when, on what, how quickly they answer. Describe only their pattern with the person, never the other person's character.\n- say_vs_do: a priority they STATED (an I, L or Q item) set against where their time measurably went. Only when both sides are in the material. Say it plainly and without judgment.\n- interest: what they spend spare time on.\n\nRULES\n- Write `statement` to them, in the second person, one plain sentence: \"You start late and do your best work after 7 in the evening.\" `detail`: one or two sentences on what shows it.\n- Use numbers only as they appear in the material, copied exactly. Never compute a new number, total or percentage.\n- Cite evidence ONLY by tokens shown (M3, PR1, N2, I4, L1, Q7). Never invent a token. Every add, keep and revise needs evidence.\n- `strength`: strong when several measurements agree over many days; moderate when it is clear but rests on one kind of evidence; weak when it is a reasonable reading of thin evidence.\n- Only what helps an assistant help them. Never touch health, mental state, religion, politics, sexuality or money beyond their work. Never diagnose.\n- Never propose anything under REJECTED BY THEM, or anything that means the same.\n- Prefer keeping or revising an existing T item to adding a near-duplicate. Items marked \"they confirmed it\" may be kept but never revised or retired.\n- 6 to 14 operations. Fewer is fine when the evidence is thin.\n\nRespond with one JSON object and nothing else:\n{\"traits\": [\n  {\"op\": \"add\", \"kind\": \"drawn_to\", \"statement\": \"...\", \"detail\": \"...\", \"person\": \"\", \"strength\": \"strong\", \"evidence\": [\"PR1\", \"M7\"]},\n  {\"op\": \"keep\", \"id\": \"T2\", \"evidence\": [\"M1\"]},\n  {\"op\": \"revise\", \"id\": \"T3\", \"statement\": \"...\", \"detail\": \"...\", \"strength\": \"moderate\", \"evidence\": [\"PR2\"]},\n  {\"op\": \"retire\", \"id\": \"T4\", \"reason\": \"...\"}\n]}");

/// Every number a trait states, as written: "11:20", "23%", "457".
pub(crate) fn numbers_in(s: &str) -> Vec<String> {
    let re = regex::Regex::new(r"\d+(?:[:.,]\d+)*%?").unwrap();
    re.find_iter(s).map(|m| m.as_str().trim_end_matches(['.', ',']).to_string()).collect()
}

/// A number the material does not contain was computed by the model, not
/// measured. Returns the first such number.
///
/// Whole numbers only: "14" is not measured just because "14:00" or
/// "14 Sep" is in the material.
pub(crate) fn invented_number(text: &str, material: &str) -> Option<String> {
    let measured: HashSet<String> = numbers_in(material).into_iter().collect();
    numbers_in(text).into_iter().find(|n| !measured.contains(n))
}

fn norm(s: &str) -> String {
    s.to_lowercase().chars().filter(|c| c.is_alphanumeric() || c.is_whitespace()).collect::<String>().split_whitespace().collect::<Vec<_>>().join(" ")
}

#[derive(Debug, Default, Serialize, Clone)]
pub struct ReasonReport {
    pub projects: usize,
    pub added: usize,
    pub kept: usize,
    pub revised: usize,
    pub retired: usize,
    pub dropped: Vec<String>,
}

/// Applies the traits pass. Checked against the material it was given;
/// anything that fails is dropped and named, never half-applied.
pub fn apply_traits(storage: &Storage, tm: &TraitMaterial, raw: &str, now: i64) -> ReasonReport {
    #[derive(Deserialize, Default)]
    #[serde(default)]
    struct Op {
        op: String,
        id: String,
        kind: String,
        statement: String,
        detail: String,
        person: String,
        strength: String,
        evidence: Vec<String>,
        reason: String,
    }
    #[derive(Deserialize, Default)]
    #[serde(default)]
    struct Ops {
        traits: Vec<Op>,
    }
    let mut r = ReasonReport::default();
    let start = raw.find('{').unwrap_or(0);
    let end = raw.rfind('}').map(|i| i + 1).unwrap_or(raw.len());
    let ops: Ops = serde_json::from_str(raw.get(start..end).unwrap_or("")).unwrap_or_default();
    let strength = |s: &str| if matches!(s, "strong" | "moderate" | "weak") { s.to_string() } else { "moderate".to_string() };
    for o in ops.traits.into_iter().take(MAX_TRAIT_OPS) {
        let evidence: Vec<String> = {
            let mut seen = HashSet::new();
            o.evidence
                .iter()
                .map(|t| t.chars().filter(|c| c.is_ascii_alphanumeric()).collect::<String>().to_ascii_uppercase())
                .filter(|t| seen.insert(t.clone()))
                .filter_map(|t| tm.lines.get(&t).cloned())
                .collect()
        };
        let existing = traits(storage);
        let target = tm.current.get(&o.id.chars().filter(|c| c.is_ascii_alphanumeric()).collect::<String>().to_ascii_uppercase()).cloned();
        let theirs = |id: &str| existing.iter().any(|t| t.id == id && t.confidence == "user_confirmed");
        let statement = clip_words(o.statement.trim(), 220);
        let detail = clip_words(o.detail.trim(), 400);
        match o.op.as_str() {
            "add" | "revise" => {
                if evidence.is_empty() {
                    r.dropped.push(format!("\"{statement}\": no evidence it was shown"));
                    continue;
                }
                if statement.is_empty() {
                    r.dropped.push("a trait without a statement".into());
                    continue;
                }
                if let Some(n) = invented_number(&format!("{statement} {detail}"), &tm.text) {
                    r.dropped.push(format!("\"{statement}\": states {n}, which was never measured"));
                    continue;
                }
                if o.op == "revise" {
                    let Some(id) = target else {
                        r.dropped.push(format!("revise of an unknown trait {:?}", o.id));
                        continue;
                    };
                    if theirs(&id) {
                        r.dropped.push(format!("revise of {}: they confirmed it", o.id));
                        continue;
                    }
                    storage.with_conn(|c| {
                        let _ = c.execute(
                            "UPDATE portrait_traits SET statement = ?2, detail = ?3, strength = ?4, evidence = ?5, times_seen = times_seen + 1,
                                    last_seen_at = ?6, updated_at = ?6 WHERE id = ?1",
                            rusqlite::params![id, statement, detail, strength(&o.strength), serde_json::to_string(&evidence).unwrap(), now],
                        );
                    });
                    r.revised += 1;
                    continue;
                }
                let kind = o.kind.trim();
                if !TRAIT_KINDS.contains(&kind) {
                    r.dropped.push(format!("\"{statement}\": unknown kind {kind:?}"));
                    continue;
                }
                if let Some(same) = existing.iter().find(|t| t.status != "retired" && norm(&t.statement) == norm(&statement)) {
                    if same.status == "rejected" {
                        r.dropped.push(format!("\"{statement}\": they rejected this before"));
                    } else {
                        storage.with_conn(|c| {
                            let _ = c.execute(
                                "UPDATE portrait_traits SET times_seen = times_seen + 1, last_seen_at = ?2 WHERE id = ?1",
                                rusqlite::params![same.id, now],
                            );
                        });
                        r.kept += 1;
                    }
                    continue;
                }
                let person_id = (kind == "relationship" && !o.person.trim().is_empty())
                    .then(|| storage.find_person_by_name(o.person.trim()))
                    .flatten();
                let id = format!("tr_{}", &uuid::Uuid::new_v4().simple().to_string()[..12]);
                storage.with_conn(|c| {
                    let _ = c.execute(
                        "INSERT INTO portrait_traits (id, kind, statement, detail, strength, person_id, evidence, first_seen_at, last_seen_at, updated_at)
                         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?8, ?8)",
                        rusqlite::params![id, kind, statement, detail, strength(&o.strength), person_id, serde_json::to_string(&evidence).unwrap(), now],
                    );
                });
                r.added += 1;
            }
            "keep" => {
                let Some(id) = target else {
                    r.dropped.push(format!("keep of an unknown trait {:?}", o.id));
                    continue;
                };
                storage.with_conn(|c| {
                    let _ = c.execute(
                        "UPDATE portrait_traits SET times_seen = times_seen + 1, last_seen_at = ?2,
                                evidence = CASE WHEN ?3 = '[]' THEN evidence ELSE ?3 END WHERE id = ?1",
                        rusqlite::params![id, now, serde_json::to_string(&evidence).unwrap()],
                    );
                });
                r.kept += 1;
            }
            "retire" => {
                let Some(id) = target else {
                    r.dropped.push(format!("retire of an unknown trait {:?}", o.id));
                    continue;
                };
                if theirs(&id) {
                    r.dropped.push(format!("retire of {}: they confirmed it", o.id));
                    continue;
                }
                storage.with_conn(|c| {
                    let _ = c.execute(
                        "UPDATE portrait_traits SET status = 'retired', retired_reason = ?2, updated_at = ?3 WHERE id = ?1 AND status = 'active'",
                        rusqlite::params![id, clip_words(o.reason.trim(), 200), now],
                    );
                });
                r.retired += 1;
            }
            other => r.dropped.push(format!("unknown operation {other:?}")),
        }
    }
    r
}

type ModelFn<'a> = &'a dyn Fn(&str, &str) -> Result<String, String>;

/// The whole pass, with the model passed in so it is testable offline.
/// Nothing runs on fewer than `MIN_DAYS_FOR_HABITS` active days: a
/// portrait of three days is a guess about a person.
pub fn reason_with(storage: &Storage, now: i64, model: ModelFn) -> Result<ReasonReport, String> {
    let from = now - WINDOW_DAYS * DAY_MS;
    let eps = load_episodes(storage, from, now);
    let first = eps.iter().map(|e| e.start).min().unwrap_or(from);
    let measured = measure(&eps, load_pace(storage, from), first, now);
    if measured.active_days < MIN_DAYS_FOR_HABITS {
        return Ok(ReasonReport::default());
    }
    let cat = catalogue(eps);
    let merged = parse_projects(&model(PROJECTS_INSTRUCTIONS, &cat.text)?, &cat);
    let projects = measure_projects(&cat, &merged, measured.active_days);
    let tm = trait_material(storage, &measured, &projects, now);
    let raw = model(TRAITS_INSTRUCTIONS, &tm.text)?;
    let mut report = apply_traits(storage, &tm, &raw, now);
    report.projects = projects.len();
    let snap = Snapshot { at: now, measured, projects };
    storage.set_string_setting(KEY_SNAPSHOT, &serde_json::to_string(&snap).unwrap_or_default());
    storage.set_string_setting(KEY_REASONED_AT, &now.to_string());
    Ok(report)
}

pub fn reason_now(app: &tauri::AppHandle) -> Result<ReasonReport, String> {
    use tauri::Manager;
    let storage = app.state::<Storage>();
    let r = reason_with(&storage, crate::jobs::now_ms(), &|system, material| {
        crate::deliberation::portrait(system, material).map_err(|e| e.0)
    })?;
    println!(
        "[portrait] {} project(s); traits +{} added, {} kept, {} revised, {} retired, {} dropped",
        r.projects,
        r.added,
        r.kept,
        r.revised,
        r.retired,
        r.dropped.len()
    );
    for d in &r.dropped {
        println!("[portrait]   dropped: {d}");
    }
    if r.added + r.revised + r.retired > 0 {
        crate::profile::mark_stale(&storage);
    }
    use tauri::Emitter;
    let _ = app.emit("portrait-changed", ());
    Ok(r)
}

pub fn enqueue_if_due(app: &tauri::AppHandle) {
    use tauri::Manager;
    let storage = app.state::<Storage>();
    let last = storage.get_string_setting(KEY_REASONED_AT, "0").parse::<i64>().unwrap_or(0);
    if crate::jobs::now_ms() - last >= REASON_EVERY_MS {
        enqueue(&storage);
    }
}

pub fn enqueue(storage: &Storage) {
    let payload = serde_json::json!({});
    if !storage.has_queued_job(crate::jobs::KIND_REFRESH_PORTRAIT, &payload.to_string()) {
        storage.enqueue_job(crate::jobs::KIND_REFRESH_PORTRAIT, &payload, None);
    }
}

/// For the profile's material: the measured shape of their days, their
/// projects, and the traits that are strong or that they confirmed. A weak
/// reading stays out: in the profile it would be stated as fact.
pub fn profile_section(storage: &Storage) -> String {
    let Some(s) = snapshot(storage) else { return String::new() };
    let mut o = format!(
        "\nHOW THEIR DAYS GO (measured over {} active days of what Smart Jelly reads):\n  usually starts {}, usually ends {}; most time between {}\n",
        s.measured.active_days, s.measured.rhythm.usual_start, s.measured.rhythm.usual_end, s.measured.rhythm.peak
    );
    for p in s.projects.iter().take(6) {
        o.push_str(&format!("  - {}: {} of observed time, on {} of {} days\n", p.name, format!("{}%", p.pct), p.days, p.of_days));
    }
    let held: Vec<Trait> = traits(storage)
        .into_iter()
        .filter(|t| t.status == "active" && (t.confidence == "user_confirmed" || t.strength == "strong"))
        .take(12)
        .collect();
    if !held.is_empty() {
        o.push_str("WHAT JELLY UNDERSTANDS ABOUT THEM (reasoned from that, strong or confirmed only):\n");
        for t in held {
            o.push_str(&format!("  - {}\n", t.statement));
        }
    }
    o
}

#[derive(Serialize)]
pub struct PortraitView {
    pub snapshot: Option<Snapshot>,
    pub traits: Vec<Trait>,
}

pub fn view(storage: &Storage) -> PortraitView {
    PortraitView { snapshot: snapshot(storage), traits: traits(storage) }
}

/// Every named prompt in this file, for the registry test.
#[cfg(test)]
pub(crate) fn named_prompts() -> Vec<String> {
    vec![PROJECTS_INSTRUCTIONS.to_string(), TRAITS_INSTRUCTIONS.to_string()]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(d: u32, h: u32, m: u32) -> i64 {
        Local.with_ymd_and_hms(2026, 9, d, h, m, 0).unwrap().timestamp_millis()
    }

    fn ep(start: i64, minutes: i64, title: &str, activity: &str, apps: &[&str], ws: Option<&str>) -> Ep {
        Ep {
            start,
            end: start + minutes * MIN_MS,
            title: title.into(),
            activity: activity.into(),
            subject: None,
            apps: apps.iter().map(|a| a.to_string()).collect(),
            workstream: ws.map(String::from),
        }
    }

    /// Six days: mail every morning, code every night past midnight, a
    /// call on two of them.
    fn week() -> Vec<Ep> {
        let mut v = Vec::new();
        for d in 7..=12 {
            v.push(ep(at(d, 9, 30), 20, "Inbox", "comms", &["Mail"], None));
            v.push(ep(at(d, 22, 0), 120, "Building Jelly", "work", &["Code", "Terminal"], Some("Smart Jelly")));
            v.push(ep(at(d + 1, 0, 30), 60, "Building Jelly", "work", &["Code"], Some("Smart Jelly")));
        }
        v.push(ep(at(8, 15, 0), 30, "Client call", "meeting", &["Zoom"], Some("Client")));
        v.push(ep(at(10, 15, 0), 30, "Client call", "meeting", &["Zoom"], Some("Client")));
        v
    }

    #[test]
    fn a_night_past_midnight_belongs_to_the_day_before() {
        let m = measure(&week(), Vec::new(), at(7, 0, 0), at(13, 12, 0));
        assert_eq!(m.active_days, 6, "00:30 is the same day as the evening before");
        assert_eq!(m.rhythm.usual_start, "09:30");
        assert_eq!(m.rhythm.usual_end, "01:30", "the day ends after midnight");
        assert!(m.rhythm.peak.starts_with("22:00") || m.rhythm.peak.starts_with("21:00") || m.rhythm.peak.starts_with("23:00"), "{}", m.rhythm.peak);
    }

    #[test]
    fn what_turns_up_every_day_is_found_and_a_twice_a_week_call_is_not() {
        let m = measure(&week(), Vec::new(), at(7, 0, 0), at(13, 12, 0));
        let never: Vec<&str> = m.never_misses.iter().map(|h| h.what.as_str()).collect();
        assert!(never.contains(&"Mail"), "{never:?}");
        assert!(never.contains(&"Smart Jelly"), "{never:?}");
        assert!(!never.contains(&"Zoom") && !m.most_days.iter().any(|h| h.what == "Zoom"));
        let mail = m.never_misses.iter().find(|h| h.what == "Mail").unwrap();
        assert_eq!(mail.usual_time, "09:30");
        assert_eq!(mail.pct, 100);
    }

    #[test]
    fn time_is_split_across_apps_and_late_night_is_its_own_list() {
        let m = measure(&week(), Vec::new(), at(7, 0, 0), at(13, 12, 0));
        assert_eq!(m.by_project[0].name, "Smart Jelly");
        assert_eq!(m.by_project[0].minutes, 6 * 180);
        // 120 minutes over Code and Terminal is 60 each, plus the 60 alone.
        let code = m.by_app.iter().find(|s| s.name == "Code").unwrap();
        assert_eq!(code.minutes, 6 * 120);
        assert_eq!(m.late_night[0].name, "Smart Jelly");
        assert_eq!(m.late_night[0].minutes, 6 * 60, "only what STARTED after 23:00");
    }

    #[test]
    fn too_few_days_claims_no_habits() {
        let few: Vec<Ep> = week().into_iter().filter(|e| e.start < at(10, 4, 0)).collect();
        let m = measure(&few, Vec::new(), at(7, 0, 0), at(10, 4, 0));
        assert!(m.active_days < MIN_DAYS_FOR_HABITS);
        assert!(m.never_misses.is_empty() && m.most_days.is_empty());
        assert!(render(&m).contains("not enough days yet"));
    }

    #[test]
    fn reply_pace_counts_from_the_first_unanswered_message() {
        let storage = Storage::in_memory_for_tests();
        let t = at(20, 10, 0);
        storage.with_conn(|c| {
            c.execute_batch(&format!(
                "INSERT INTO people (id, display_name, created_at) VALUES ('p1', 'Dana', {t});
                 INSERT INTO conversations (id, app_name, thread_key, title, created_at, updated_at, last_message_at, is_group)
                   VALUES ('c1', 'WhatsApp', 'k1', 'Dana W', {t}, {t}, {t}, 0),
                          ('c2', 'Google Chrome', 'k2', 'Inbox', {t}, {t}, {t}, 0);
                 INSERT INTO messages (conversation_id, sender, direction, text, text_hash, ts_utc, person_id) VALUES
                   ('c1', 'Dana', 'incoming', 'hi', 'a', {t}, 'p1'),
                   ('c1', 'Dana', 'incoming', 'you there?', 'b', {}, 'p1'),
                   ('c1', NULL, 'outgoing', 'yes', 'c', {}, NULL),
                   ('c2', NULL, 'outgoing', 'page text', 'd', {}, NULL);",
                t + 5 * MIN_MS,
                t + 30 * MIN_MS,
                t + 31 * MIN_MS
            ))
            .unwrap();
        });
        let pace = load_pace(&storage, t - DAY_MS);
        assert_eq!(pace.len(), 1, "a browser tab is not someone you write to: {pace:?}");
        assert_eq!(pace[0].name, "Dana");
        assert_eq!(pace[0].median_reply_minutes, Some(30), "from her first message, not her second");
    }

    /// Noon today, local time: the seeds below place episodes 2 and 4
    /// hours into each day, and run at 01:00 those crossed the 4-am day
    /// line and counted a seventh day (the merge check, 2026-10-14).
    fn test_now() -> i64 {
        let today = Local::now().date_naive();
        Local.from_local_datetime(&today.and_hms_opt(12, 0, 0).unwrap()).single().unwrap().timestamp_millis()
    }

    /// Six days of episodes in storage: the product under three names, and
    /// an evening call with one person.
    fn seed_days(storage: &Storage, now: i64) {
        for d in 1..=6i64 {
            let day = now - d * DAY_MS;
            storage.insert_episode(day, day + 90 * MIN_MS, "Building the app", "work", Some("Smart Jelly"), &["Code".into()], None, None);
            storage.insert_episode(day + 2 * 3_600_000, day + 2 * 3_600_000 + 40 * MIN_MS, "Fixing the site", "work", Some("Jellysync"), &["Chrome".into()], None, None);
            storage.insert_episode(day + 4 * 3_600_000, day + 4 * 3_600_000 + 20 * MIN_MS, "Billing dashboard", "admin", Some("OpenAI billing"), &["Chrome".into()], None, None);
        }
    }

    #[test]
    fn variants_merge_into_one_measured_project() {
        let storage = Storage::in_memory_for_tests();
        let now = test_now();
        seed_days(&storage, now);
        let cat = catalogue(load_episodes(&storage, now - 30 * DAY_MS, now));
        assert!(cat.text.contains("Smart Jelly") && cat.text.contains("Jellysync"), "{}", cat.text);
        let tok = |name: &str| cat.groups.iter().find(|(_, g)| g.name == name).map(|(t, _)| t.clone()).unwrap();
        let raw = format!(r#"{{"projects": [{{"name": "Smart Jelly", "includes": ["{}", "{}", "S99"]}}]}}"#, tok("Smart Jelly"), tok("Jellysync"));
        let merged = parse_projects(&raw, &cat);
        assert_eq!(merged[0].1.len(), 2, "an invented token is ignored");
        let p = &measure_projects(&cat, &merged, 6)[0];
        assert_eq!(p.minutes, 6 * (90 + 40), "counted from the stretches, not stated");
        assert_eq!((p.days, p.day_pct), (6, 100));
    }

    #[test]
    fn a_trait_is_kept_only_with_evidence_shown_and_numbers_measured() {
        let storage = Storage::in_memory_for_tests();
        let now = test_now();
        seed_days(&storage, now);
        let m = measure_storage(&storage, now, 30);
        let projects = vec![Project {
            name: "Smart Jelly".into(), minutes: 780, pct: 87, days: 6, of_days: 6, day_pct: 100, usual_time: "09:00".into(),
            late_minutes: 0, longest_minutes: 90, includes: vec!["Smart Jelly".into()],
        }];
        let tm = trait_material(&storage, &m, &projects, now);
        assert!(tm.text.contains("PR1 Smart Jelly"), "{}", tm.text);
        let raw = r#"{"traits": [
            {"op": "add", "kind": "drawn_to", "statement": "Smart Jelly is where your time goes: 87% of it.", "detail": "On 6 of 6 days.", "strength": "strong", "evidence": ["PR1"]},
            {"op": "add", "kind": "rhythm", "statement": "You work 413 hours a week.", "evidence": ["M1"]},
            {"op": "add", "kind": "chore", "statement": "Billing takes your mornings.", "evidence": ["X9"]},
            {"op": "add", "kind": "mood", "statement": "You seem stressed.", "evidence": ["M1"]}
        ]}"#;
        let r = apply_traits(&storage, &tm, raw, now);
        assert_eq!(r.added, 1, "{r:?}");
        // 413: no date, clock time or measured total in six seeded days can
        // contain it. "14" did whenever the days ran through the 14th, and
        // then read as measured (failed 2026-10-15 to 10-20).
        assert!(r.dropped.iter().any(|d| d.contains("413")), "a number nobody measured: {r:?}");
        assert!(r.dropped.iter().any(|d| d.contains("no evidence")), "{r:?}");
        assert!(r.dropped.iter().any(|d| d.contains("unknown kind")), "no reading of mental state: {r:?}");
        let t = &traits(&storage)[0];
        assert!(t.evidence[0].starts_with("Smart Jelly --"), "evidence is kept as the measured line: {:?}", t.evidence);

        // Rejected: never again. Confirmed: never rewritten.
        reject_trait(&storage, &t.id).unwrap();
        let tm = trait_material(&storage, &m, &projects, now);
        assert!(tm.text.contains("REJECTED BY THEM"));
        let again = r#"{"traits": [{"op": "add", "kind": "drawn_to", "statement": "Smart Jelly is where your time goes: 87% of it.", "evidence": ["PR1"]}]}"#;
        assert_eq!(apply_traits(&storage, &tm, again, now).added, 0);
    }

    #[test]
    fn the_whole_pass_runs_offline_and_feeds_the_profile() {
        let storage = Storage::in_memory_for_tests();
        let now = test_now();
        seed_days(&storage, now);
        let model = |system: &str, material: &str| -> Result<String, String> {
            if crate::prompts::plain(system).starts_with("You group") {
                let s = |name: &str| material.lines().find(|l| l.contains(&format!("] {name} --"))).and_then(|l| l.split_whitespace().next()).unwrap().to_string();
                Ok(format!(r#"{{"projects": [{{"name": "Smart Jelly", "includes": ["{}", "{}"]}}, {{"name": "Running the company", "includes": ["{}"]}}]}}"#, s("Smart Jelly"), s("Jellysync"), s("OpenAI billing")))
            } else {
                assert!(material.contains("PR1 Smart Jelly"), "{material}");
                Ok(r#"{"traits": [{"op": "add", "kind": "habit", "statement": "You work on Smart Jelly every day you are at the screen.", "strength": "strong", "evidence": ["PR1"]}]}"#.into())
            }
        };
        let r = reason_with(&storage, now, &model).unwrap();
        assert_eq!((r.projects, r.added), (2, 1), "{r:?}");
        let section = profile_section(&storage);
        assert!(section.contains("Smart Jelly:"), "{section}");
        assert!(section.contains("You work on Smart Jelly every day"), "{section}");
        // Too few days: no call at all.
        let empty = Storage::in_memory_for_tests();
        let never = |_: &str, _: &str| -> Result<String, String> { panic!("no days, no call") };
        assert!(reason_with(&empty, now, &never).is_ok());
    }

    /// One real pass on a COPY of the live database, billed (two calls):
    /// `JELLYSYNC_LIVE_TESTS=1 cargo test --lib db_portrait_live -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn db_portrait_live() {
        if !crate::openai::prime_key_from_settings_for_tests() {
            return;
        }
        let Some(storage) = Storage::open_copy_for_tests() else { return };
        let dir = std::env::var("JELLY_PORTRAIT_OUT").map(std::path::PathBuf::from).unwrap_or_else(|_| std::env::temp_dir());
        let log = std::cell::RefCell::new(String::new());
        let r = reason_with(&storage, crate::jobs::now_ms(), &|system, material| {
            let raw = crate::deliberation::portrait(system, material).map_err(|e| e.0)?;
            log.borrow_mut().push_str(&format!("=== MATERIAL ({} chars)\n{material}\n=== ANSWER\n{raw}\n\n", material.len()));
            Ok(raw)
        })
        .unwrap();
        eprintln!("{r:#?}");
        std::fs::write(dir.join("portrait_calls.txt"), log.borrow().as_str()).unwrap();
        std::fs::write(dir.join("portrait_view.json"), serde_json::to_string_pretty(&view(&storage)).unwrap()).unwrap();
        if let Some(s) = snapshot(&storage) {
            for p in &s.projects {
                eprintln!("PROJECT {} -- {}m ({}%), {} of {} days, first ~{}, late {}m; {}", p.name, p.minutes, p.pct, p.days, p.of_days, p.usual_time, p.late_minutes, p.includes.join(" | "));
            }
        }
        for t in traits(&storage) {
            eprintln!("TRAIT [{} · {}] {}\n      {}\n      evidence: {}", t.kind, t.strength, t.statement, t.detail, t.evidence.join(" || "));
        }
    }

    /// The real numbers, from a copy of this build's database. Free: no
    /// model call. `cargo test --lib db_portrait_measured -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn db_portrait_measured() {
        let Some(storage) = Storage::open_copy_for_tests() else { return };
        let m = measure_storage(&storage, crate::jobs::now_ms(), 90);
        let text = render(&m);
        eprintln!("{text}");
        let dir = std::env::var("JELLY_PORTRAIT_OUT").map(std::path::PathBuf::from).unwrap_or_else(|_| std::env::temp_dir());
        std::fs::write(dir.join("portrait.txt"), &text).unwrap();
        std::fs::write(dir.join("portrait.json"), serde_json::to_string_pretty(&m).unwrap()).unwrap();
    }
}
