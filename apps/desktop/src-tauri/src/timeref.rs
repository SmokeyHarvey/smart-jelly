//! The time a question is about.
//!
//! "What did I work on in August", "kya bheja tha pichle hafte", "who did
//! I meet last Friday" -- each names a window of the past. Until this
//! existed retrieval had one idea of time: a recency decay that halves
//! every day (`retrieval::retrieval_score`), so anything a month old was
//! penalised precisely for being what the question asked for, and the
//! word "august" went into the keyword search as if it were a topic.
//!
//! This reads that window out of the question -- as a RANGE, `[start,
//! end)` in local time -- and hands back the question with the phrase
//! removed, so the words that remain are the subject. `tasks.rs` has a
//! parser for the mirror case (a deadline, always ahead) and this reuses
//! its helpers; the two are kept apart because the same words point the
//! other way: "kal" is tomorrow to a deadline and yesterday to a memory.
//!
//! Closed vocabulary, on purpose. Time expressions are a small grammar
//! like weekdays, not open language; anything not matched here simply
//! gets no range and today's behaviour. `now_ms` is a parameter, not the
//! wall clock: the benchmark asks its questions on a stated date.

use chrono::{Datelike, Duration, NaiveDate, TimeZone};

use crate::tasks::{at_time_ms, month_of, weekday_of};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Granularity {
    PartOfDay,
    Day,
    Week,
    Month,
    Year,
    Span,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TimeRef {
    /// Inclusive, local time, ms since the epoch.
    pub start_ms: i64,
    /// Exclusive.
    pub end_ms: i64,
    /// The words that named it, for the log.
    pub phrase: String,
    pub granularity: Granularity,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedQuestion {
    pub time: Option<TimeRef>,
    /// The question with the time phrase (and a dangling "in"/"on"/
    /// "during"/"from" before it) removed and whitespace collapsed.
    pub rest: String,
}

/// Words that mean the question looks back, for the Hinglish words that
/// point either way. A deadline reads "kal" as tomorrow; a memory reads it
/// as yesterday. When neither cue is present the past wins, since this
/// parser is only reached by questions about what happened.
const PAST_CUES: &[&str] = &[
    "what did", "what happened", "did", "was", "were", "had", "kya hua", "kya kiya", "kya bheja", "kya bola", "tha",
    "thi", "kiya", "bheja", "bola", "hua",
];
const FUTURE_CUES: &[&str] = &[
    "will", "should", "tomorrow", "karna", "hai kya", "hoga", "remind", "deadline", "by", "before",
];

/// A cue is a whole word, or a run of whole words -- never a substring,
/// which is how "the" once read as the Hindi "the" and "by" as "baby".
fn has_cue(words: &[String], cues: &[&str]) -> bool {
    let joined = format!(" {} ", words.join(" "));
    cues.iter().any(|c| joined.contains(&format!(" {c} ")))
}

/// Hinglish forms rewritten to the English phrase the tables know.
/// Longest first, so "kal subah" is taken before "kal".
const HINGLISH: &[(&str, &str)] = &[
    ("pichle hafte", "last week"),
    ("pichhle hafte", "last week"),
    ("pichle week", "last week"),
    ("last hafte", "last week"),
    ("pichle mahine", "last month"),
    ("pichle month", "last month"),
    ("pichle saal", "last year"),
    ("pichle year", "last year"),
    ("is hafte", "this week"),
    ("is week", "this week"),
    ("is mahine", "this month"),
    ("is month", "this month"),
    ("kal subah", "yesterday morning"),
    ("kal shaam", "yesterday evening"),
    ("kal sham", "yesterday evening"),
    ("kal raat", "yesterday evening"),
    ("aaj subah", "this morning"),
    ("aj subah", "this morning"),
    ("aaj shaam", "this evening"),
    ("aaj raat", "this evening"),
    ("parso", "day before yesterday"),
    ("parson", "day before yesterday"),
    ("kal", "yesterday"),
    ("kl", "yesterday"),
    ("aaj", "today"),
    ("aj", "today"),
    ("subah", "morning"),
    ("shaam", "evening"),
    ("sham", "evening"),
    ("raat", "evening"),
    ("din pehle", "days ago"),
    ("din pahle", "days ago"),
    ("hafte pehle", "weeks ago"),
    ("hafte pahle", "weeks ago"),
    ("mahine pehle", "months ago"),
    ("mahine pahle", "months ago"),
    ("saal pehle", "years ago"),
    ("saal pahle", "years ago"),
    ("pichle", "last"),
    ("pichhle", "last"),
    ("din", "days"),
    ("hafte", "weeks"),
    ("mahine", "months"),
    ("saal", "years"),
    (" mein", ""),
    (" me ", " "),
    (" ko ", " "),
];

const NUMBER_WORDS: &[(&str, i64)] = &[
    ("a", 1), ("an", 1), ("one", 1), ("two", 2), ("three", 3), ("four", 4), ("five", 5), ("six", 6),
    ("seven", 7), ("eight", 8), ("nine", 9), ("ten", 10),
    ("ek", 1), ("do", 2), ("teen", 3), ("char", 4), ("paanch", 5), ("panch", 5), ("chhe", 6), ("che", 6),
    ("saat", 7), ("aath", 8), ("nau", 9), ("das", 10),
];

/// Reads the window a question is about. `now_ms` is the moment the
/// question is asked -- what "yesterday" is relative to.
pub fn parse_time_reference(question: &str, now_ms: i64) -> ParsedQuestion {
    let Some(now) = chrono::Local.timestamp_millis_opt(now_ms).single() else {
        return ParsedQuestion { time: None, rest: question.trim().to_string() };
    };
    let today = now.date_naive();

    // Tokens keep their original spelling for the `rest`; matching runs
    // on a normalised copy of the same length.
    let original: Vec<&str> = question.split_whitespace().collect();
    let normalised: Vec<String> = original
        .iter()
        .map(|w| w.to_lowercase().trim_matches(|c: char| matches!(c, '?' | '!' | '.' | ',' | ';' | ':' | '(' | ')')).to_string())
        .collect();

    // A deadline-shaped question is not a memory question: "by friday"
    // and "next week" belong to the other parser.
    let looks_past = has_cue(&normalised, PAST_CUES);
    let looks_future = has_cue(&normalised, FUTURE_CUES);
    if !looks_past && looks_future {
        return ParsedQuestion { time: None, rest: question.trim().to_string() };
    }
    // Hinglish rewrites can change the token count ("pichle hafte" -> "last
    // week" keeps it; "din pehle" -> "days ago" keeps it; "kal" ->
    // "yesterday" keeps it). Rewrites are chosen so token counts never
    // change, which is what lets a match map back to the original span.
    let joined = format!(" {} ", normalised.join(" "));
    let mut rewritten = joined.clone();
    for (from, to) in HINGLISH {
        let from_sp = format!(" {from} ");
        let to_sp = format!(" {to} ");
        if from.starts_with(' ') || to.is_empty() {
            rewritten = rewritten.replace(from, to);
        } else {
            rewritten = rewritten.replace(&from_sp, &to_sp);
        }
    }
    let words: Vec<String> = rewritten.split_whitespace().map(String::from).collect();
    if words.len() != original.len() {
        // A rewrite that moved token boundaries; match on the rewritten
        // words and give up on removing the phrase rather than remove the
        // wrong words.
        let found = find_range(&words, today, now_ms);
        return ParsedQuestion {
            time: found.map(|(r, _, _)| r),
            rest: question.trim().to_string(),
        };
    }

    match find_range(&words, today, now_ms) {
        Some((time, from, to)) => {
            let mut keep: Vec<&str> = Vec::new();
            for (i, w) in original.iter().enumerate() {
                if i >= from && i < to {
                    continue;
                }
                // A preposition left hanging before the removed span
                // ("in the last 3 days"). Not "on": "what did I work on
                // yesterday" keeps its "on".
                if i + 1 == from && matches!(normalised[i].as_str(), "in" | "during" | "from" | "since") {
                    continue;
                }
                keep.push(w);
            }
            let mut rest = keep.join(" ");
            // Trailing punctuation the removed span carried.
            if let Some(last) = original.get(to - 1) {
                if let Some(p) = last.chars().last().filter(|c| matches!(c, '?' | '!' | '.')) {
                    if !rest.ends_with(p) {
                        rest.push(p);
                    }
                }
            }
            ParsedQuestion { time: Some(time), rest }
        }
        None => ParsedQuestion { time: None, rest: question.trim().to_string() },
    }
}

/// The longest window named anywhere in the question, leftmost on a tie.
/// Returns the range and the `[from, to)` token span.
///
/// Longest over the whole sentence, not first from the left: "the
/// Wednesday two months ago" names one day by way of "two months ago",
/// and taking "wednesday" on its own -- the first match reading left to
/// right -- pointed at last Wednesday (LongMemEval, 2026-09-27).
fn find_range(words: &[String], today: NaiveDate, now_ms: i64) -> Option<(TimeRef, usize, usize)> {
    let mut best: Option<(TimeRef, usize, usize)> = None;
    for start in 0..words.len() {
        for len in (1..=5.min(words.len() - start)).rev() {
            if best.as_ref().is_some_and(|(_, f, t)| t - f >= len) {
                break;
            }
            let span = &words[start..start + len];
            if let Some(mut r) = range_of(span, today, now_ms) {
                r.phrase = span.join(" ");
                best = Some((r, start, start + len));
                break;
            }
        }
    }
    best
}

fn day_range(d: NaiveDate) -> Option<(i64, i64)> {
    Some((at_time_ms(d, 0, 0)?, at_time_ms(d + Duration::days(1), 0, 0)?))
}

fn week_range(monday: NaiveDate) -> Option<(i64, i64)> {
    Some((at_time_ms(monday, 0, 0)?, at_time_ms(monday + Duration::days(7), 0, 0)?))
}

fn month_range(year: i32, month: u32) -> Option<(i64, i64)> {
    let first = NaiveDate::from_ymd_opt(year, month, 1)?;
    let (ny, nm) = if month == 12 { (year + 1, 1) } else { (year, month + 1) };
    let next = NaiveDate::from_ymd_opt(ny, nm, 1)?;
    Some((at_time_ms(first, 0, 0)?, at_time_ms(next, 0, 0)?))
}

fn year_range(year: i32) -> Option<(i64, i64)> {
    Some((at_time_ms(NaiveDate::from_ymd_opt(year, 1, 1)?, 0, 0)?, at_time_ms(NaiveDate::from_ymd_opt(year + 1, 1, 1)?, 0, 0)?))
}

fn monday_of(d: NaiveDate) -> NaiveDate {
    d - Duration::days(d.weekday().num_days_from_monday() as i64)
}

fn part_of_day(d: NaiveDate, part: &str, now_ms: i64) -> Option<(i64, i64)> {
    let (from, to) = match part {
        "morning" => (5, 12),
        "afternoon" => (12, 17),
        "evening" | "night" | "tonight" => (17, 24),
        _ => return None,
    };
    let start = at_time_ms(d, from, 0)?;
    let end = if to == 24 { at_time_ms(d + Duration::days(1), 0, 0)? } else { at_time_ms(d, to, 0)? };
    // A part of today that has not finished yet ends now.
    Some((start, end.min(now_ms.max(start + 1))))
}

fn number(word: &str) -> Option<i64> {
    word.parse::<i64>().ok().filter(|n| (1..=365).contains(n)).or_else(|| NUMBER_WORDS.iter().find(|(w, _)| *w == word).map(|(_, n)| *n))
}

fn unit(word: &str) -> Option<&'static str> {
    Some(match word {
        "day" | "days" => "day",
        "week" | "weeks" => "week",
        "month" | "months" => "month",
        "year" | "years" => "year",
        _ => return None,
    })
}

fn shift_months(d: NaiveDate, months: i64) -> NaiveDate {
    let total = d.year() as i64 * 12 + d.month0() as i64 - months;
    let (y, m0) = (total.div_euclid(12) as i32, total.rem_euclid(12) as u32);
    NaiveDate::from_ymd_opt(y, m0 + 1, 1).unwrap_or(d)
}

fn make(range: (i64, i64), g: Granularity) -> TimeRef {
    TimeRef { start_ms: range.0, end_ms: range.1, phrase: String::new(), granularity: g }
}

/// What a span of words names, if anything.
fn range_of(span: &[String], today: NaiveDate, now_ms: i64) -> Option<TimeRef> {
    let w: Vec<&str> = span.iter().map(String::as_str).collect();
    let g = Granularity::Day;
    match w.as_slice() {
        ["yesterday"] => Some(make(day_range(today - Duration::days(1))?, g)),
        ["today"] | ["earlier", "today"] => {
            let (s, _) = day_range(today)?;
            Some(make((s, now_ms.max(s + 1)), g))
        }
        ["day", "before", "yesterday"] => Some(make(day_range(today - Duration::days(2))?, g)),
        ["this", part] | ["earlier", "this", part] if matches!(*part, "morning" | "afternoon" | "evening") => {
            Some(make(part_of_day(today, part, now_ms)?, Granularity::PartOfDay))
        }
        ["tonight"] => Some(make(part_of_day(today, "evening", now_ms)?, Granularity::PartOfDay)),
        ["yesterday", part] if matches!(*part, "morning" | "afternoon" | "evening" | "night") => {
            Some(make(part_of_day(today - Duration::days(1), part, now_ms)?, Granularity::PartOfDay))
        }
        ["last", "night"] => Some(make(part_of_day(today - Duration::days(1), "evening", now_ms)?, Granularity::PartOfDay)),
        ["last", "week"] | ["past", "week"] | ["previous", "week"] => Some(make(week_range(monday_of(today) - Duration::days(7))?, Granularity::Week)),
        ["this", "week"] => {
            let (s, _) = week_range(monday_of(today))?;
            Some(make((s, now_ms.max(s + 1)), Granularity::Week))
        }
        ["last", "month"] | ["past", "month"] | ["previous", "month"] => {
            let prev = shift_months(today, 1);
            Some(make(month_range(prev.year(), prev.month())?, Granularity::Month))
        }
        ["this", "month"] => {
            let (s, _) = month_range(today.year(), today.month())?;
            Some(make((s, now_ms.max(s + 1)), Granularity::Month))
        }
        ["last", "year"] | ["past", "year"] | ["previous", "year"] => Some(make(year_range(today.year() - 1)?, Granularity::Year)),
        ["this", "year"] => {
            let (s, _) = year_range(today.year())?;
            Some(make((s, now_ms.max(s + 1)), Granularity::Year))
        }
        // "3 days ago": the whole unit around that moment.
        [n, u, "ago"] | [n, u, "back"] | [n, u, "earlier"] => {
            let n = number(n)?;
            match unit(u)? {
                "day" => Some(make(day_range(today - Duration::days(n))?, g)),
                "week" => Some(make(week_range(monday_of(today - Duration::days(7 * n)))?, Granularity::Week)),
                "month" => {
                    let m = shift_months(today, n);
                    Some(make(month_range(m.year(), m.month())?, Granularity::Month))
                }
                _ => Some(make(year_range(today.year() - n as i32)?, Granularity::Year)),
            }
        }
        // "last 3 days": from then to now.
        ["last", n, u] | ["past", n, u] | ["previous", n, u] => {
            let n = number(n)?;
            let from = match unit(u)? {
                "day" => today - Duration::days(n),
                "week" => today - Duration::days(7 * n),
                "month" => shift_months(today, n),
                _ => NaiveDate::from_ymd_opt(today.year() - n as i32, today.month(), today.day()).unwrap_or(today),
            };
            Some(make((at_time_ms(from, 0, 0)?, now_ms), Granularity::Span))
        }
        // "last friday", "on friday": the most recent one before today. A
        // bare weekday has to be the full word -- "sat", "sun" and "wed"
        // are ordinary words too.
        ["last", d] | ["on", d] | ["this", d] if weekday_of(d).is_some() => Some(make(day_range(last_weekday(today, d)?)?, g)),
        [d] if d.len() >= 6 && weekday_of(d).is_some() => Some(make(day_range(last_weekday(today, d)?)?, g)),
        // "in august", "august", "in august 2025", "august 2025". Bare, a
        // month has to be the full name and not "may".
        ["in", m] | ["during", m] if month_exact(m).is_some() => Some(make(past_month(month_exact(m)?, today)?, Granularity::Month)),
        [m] if m.len() >= 4 && month_exact(m).is_some() => Some(make(past_month(month_exact(m)?, today)?, Granularity::Month)),
        ["in", m, y] | ["during", m, y] | [m, y] if month_exact(m).is_some() && year_of(y).is_some() => {
            Some(make(month_range(year_of(y)?, month_exact(m)?)?, Granularity::Month))
        }
        ["in", y] | ["during", y] | ["back", "in", y] if year_of(y).is_some() => Some(make(year_range(year_of(y)?)?, Granularity::Year)),
        // "on 12 sep", "on sep 12", "12th september", "12/09", "2026-09-12".
        ["on", a, b] | [a, b] if explicit_past_date(&[a, b], today).is_some() => Some(make(day_range(explicit_past_date(&[a, b], today)?)?, g)),
        ["on", a] | [a] if explicit_past_date(&[a], today).is_some() => Some(make(day_range(explicit_past_date(&[a], today)?)?, g)),
        _ => None,
    }
}

fn is_number(w: &str) -> bool {
    w.chars().all(|c| c.is_ascii_digit())
}

fn last_weekday(today: NaiveDate, word: &str) -> Option<NaiveDate> {
    let wd = weekday_of(word)?;
    (1..=7).map(|i| today - Duration::days(i)).find(|x| x.weekday() == wd)
}

/// The month a name refers to -- the whole name or the usual three
/// letters, never a prefix: `tasks::month_of` reads "marketing" as March,
/// which is fine for a deadline label and not for a word in a question.
fn month_exact(w: &str) -> Option<u32> {
    const NAMES: &[&str] = &[
        "january", "february", "march", "april", "may", "june", "july", "august", "september", "october", "november", "december",
    ];
    const SHORT: &[&str] = &["jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "sept", "oct", "nov", "dec"];
    if NAMES.contains(&w) || SHORT.contains(&w) {
        month_of(w)
    } else {
        None
    }
}

/// A month with no year is the most recent one that has already
/// started: asked in September, "august" is this year and "october" is
/// last year.
fn past_month(month: u32, today: NaiveDate) -> Option<(i64, i64)> {
    let year = if month <= today.month() { today.year() } else { today.year() - 1 };
    month_range(year, month)
}

fn year_of(w: &str) -> Option<i32> {
    w.parse::<i32>().ok().filter(|y| (1990..=2099).contains(y))
}

fn day_of(w: &str) -> Option<u32> {
    let t = w.strip_suffix("st").or_else(|| w.strip_suffix("nd")).or_else(|| w.strip_suffix("rd")).or_else(|| w.strip_suffix("th")).unwrap_or(w);
    t.parse::<u32>().ok().filter(|d| (1..=31).contains(d))
}

/// "12 sep", "sep 12", "12/09", "12-09-2026", "2026-09-12". A date with no
/// year is the most recent one that has already happened -- the inverse
/// of `tasks::parse_explicit_date`, which rolls forward for a deadline.
fn explicit_past_date(words: &[&str], today: NaiveDate) -> Option<NaiveDate> {
    if words.len() == 1 {
        let w = words[0];
        // ISO first: "2026-09-12" / "2026/09/12".
        let parts: Vec<&str> = w.split(['/', '-']).collect();
        if parts.len() == 3 && parts[0].len() == 4 {
            let (y, m, d) = (parts[0].parse::<i32>().ok()?, parts[1].parse::<u32>().ok()?, parts[2].parse::<u32>().ok()?);
            return NaiveDate::from_ymd_opt(y, m, d).filter(|x| *x < today);
        }
        // "12/09", "12-09-2026".
        if (2..=3).contains(&parts.len()) {
            let d = day_of(parts[0])?;
            let m = parts[1].parse::<u32>().ok().filter(|m| (1..=12).contains(m))?;
            return match parts.get(2).and_then(|y| y.parse::<i32>().ok()) {
                Some(y) => NaiveDate::from_ymd_opt(if y < 100 { 2000 + y } else { y }, m, d),
                None => most_recent(m, d, today),
            };
        }
        return None;
    }
    let month = words.iter().find_map(|w| month_exact(w))?;
    let day = words.iter().find_map(|w| (!is_number(w) || w.len() <= 2).then(|| day_of(w)).flatten())?;
    most_recent(month, day, today)
}

fn most_recent(month: u32, day: u32, today: NaiveDate) -> Option<NaiveDate> {
    let this_year = NaiveDate::from_ymd_opt(today.year(), month, day);
    match this_year {
        Some(d) if d < today => Some(d),
        _ => NaiveDate::from_ymd_opt(today.year() - 1, month, day),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{Local, NaiveDate, TimeZone};

    /// Sunday 27 September 2026, 14:00 local.
    fn sunday_afternoon() -> i64 {
        Local.with_ymd_and_hms(2026, 9, 27, 14, 0, 0).single().unwrap().timestamp_millis()
    }

    fn day(y: i32, m: u32, d: u32) -> (i64, i64) {
        day_range(NaiveDate::from_ymd_opt(y, m, d).unwrap()).unwrap()
    }

    fn range(q: &str) -> Option<(i64, i64)> {
        parse_time_reference(q, sunday_afternoon()).time.map(|t| (t.start_ms, t.end_ms))
    }

    #[test]
    fn yesterday_is_the_previous_local_day() {
        assert_eq!(range("what did I work on yesterday?"), Some(day(2026, 9, 26)));
    }

    #[test]
    fn kal_in_a_past_question_means_yesterday_and_in_a_future_one_is_left_alone() {
        assert_eq!(range("kal kya kiya tha maine?"), Some(day(2026, 9, 26)));
        assert_eq!(range("kal kya karna hai?"), None, "a deadline-shaped question is not a memory question");
        assert_eq!(range("remind me kal"), None);
    }

    #[test]
    fn pichle_hafte_equals_last_week_which_is_monday_to_monday() {
        let english = range("what did I send last week");
        assert_eq!(english, range("pichle hafte kya bheja"));
        assert_eq!(english, Some((day(2026, 9, 14).0, day(2026, 9, 21).0)));
    }

    #[test]
    fn a_month_already_past_is_this_year_and_one_still_ahead_is_last_year() {
        assert_eq!(range("what did I work on in august"), Some((day(2026, 8, 1).0, day(2026, 9, 1).0)));
        assert_eq!(range("what did I work on in october"), Some((day(2025, 10, 1).0, day(2025, 11, 1).0)));
        assert_eq!(range("what happened in august 2025"), Some((day(2025, 8, 1).0, day(2025, 9, 1).0)));
    }

    #[test]
    fn an_explicit_day_rolls_back_not_forward() {
        assert_eq!(range("what did I do on 12 sep"), Some(day(2026, 9, 12)));
        assert_eq!(range("what did I do on sep 30"), Some(day(2025, 9, 30)), "30 Sep has not happened yet this year");
        assert_eq!(range("what was on 2026-09-12"), Some(day(2026, 9, 12)));
        assert_eq!(range("what was on 12/09"), Some(day(2026, 9, 12)));
    }

    #[test]
    fn n_units_ago_is_the_whole_unit_and_hinglish_matches() {
        let english = range("what did I do two months ago");
        assert_eq!(english, Some((day(2026, 7, 1).0, day(2026, 8, 1).0)));
        assert_eq!(english, range("do mahine pehle kya kiya"));
        assert_eq!(range("what happened 3 days ago"), Some(day(2026, 9, 24)));
    }

    #[test]
    fn last_n_units_runs_up_to_now() {
        let r = range("what did I do in the last 3 days").unwrap();
        assert_eq!(r.0, day(2026, 9, 24).0);
        assert_eq!(r.1, sunday_afternoon());
    }

    #[test]
    fn this_morning_ends_at_now_not_noon_when_it_is_afternoon() {
        let r = range("what did I do this morning").unwrap();
        let today = NaiveDate::from_ymd_opt(2026, 9, 27).unwrap();
        assert_eq!(r.0, at_time_ms(today, 5, 0).unwrap());
        assert_eq!(r.1, at_time_ms(today, 12, 0).unwrap());
        let early = Local.with_ymd_and_hms(2026, 9, 27, 9, 30, 0).single().unwrap().timestamp_millis();
        let r = parse_time_reference("what did I do this morning", early).time.unwrap();
        assert_eq!(r.end_ms, early, "a morning still in progress ends now");
    }

    #[test]
    fn last_friday_is_strictly_before_today() {
        assert_eq!(range("who did I meet last friday"), Some(day(2026, 9, 25)));
        // Asked on a Sunday, "sunday" is last Sunday, not today.
        assert_eq!(range("what did I do on sunday"), Some(day(2026, 9, 20)));
    }

    #[test]
    fn the_phrase_and_its_preposition_leave_the_rest() {
        let p = parse_time_reference("what did I work on in August?", sunday_afternoon());
        assert!(p.time.is_some());
        assert_eq!(p.rest, "what did I work on?");
        let p = parse_time_reference("Pichle hafte Ravi ne kya bheja", sunday_afternoon());
        assert_eq!(p.rest, "Ravi ne kya bheja");
    }

    #[test]
    fn a_deadline_phrase_and_a_bare_question_get_no_range() {
        assert_eq!(range("send the deck by friday"), None);
        assert_eq!(range("what should I do next week"), None);
        assert_eq!(range("what is the payment settlement about"), None);
        assert_eq!(range("who is my co-founder"), None);
    }

    /// "The Wednesday two months ago" is a day inside "two months ago",
    /// not last Wednesday: the longest phrase wins wherever it sits.
    #[test]
    fn the_longest_phrase_in_the_sentence_wins_over_an_earlier_short_one() {
        let asked = Local.with_ymd_and_hms(2023, 4, 1, 16, 8, 0).single().unwrap().timestamp_millis();
        let p = parse_time_reference("What did I do with Rachel on the Wednesday two months ago?", asked);
        let t = p.time.unwrap();
        assert_eq!(t.phrase, "two months ago");
        assert_eq!((t.start_ms, t.end_ms), (day(2023, 2, 1).0, day(2023, 3, 1).0));
    }

    #[test]
    fn a_benchmark_date_is_the_clock_not_the_wall() {
        // LongMemEval asks on 2023-05-20 02:21; "last week" is May 2023.
        let asked = Local.with_ymd_and_hms(2023, 5, 20, 2, 21, 0).single().unwrap().timestamp_millis();
        let r = parse_time_reference("what did I buy last week", asked).time.unwrap();
        assert_eq!((r.start_ms, r.end_ms), (day(2023, 5, 8).0, day(2023, 5, 15).0));
    }
}
