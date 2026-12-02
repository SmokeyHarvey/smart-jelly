//! How fast Jelly itself has been on this Mac, from its own records.
//!
//! Asked how long its own answers take, Jelly once had nothing to say. The
//! numbers were on the Mac the whole time, in the logs the app writes
//! (meetings.log: "assist: web answer in 18356 ms"), just never readable
//! by the answer. This reads them: each kind of wait, counted over the last
//! 30 days, as the median, the slow one in ten, the range and the latest.

use crate::storage::Storage;

const WINDOW_MS: i64 = 30 * 86_400_000;

/// (log file, pattern with the milliseconds as group 1, what it measures)
const MEASURES: &[(&str, &str, &str)] = &[
    ("meetings.log", r"assist: first words in (\d+) ms", "Live meeting help, first words of an answer card"),
    ("meetings.log", r"assist: answered in (\d+) ms", "Live meeting help, whole answer card"),
    ("meetings.log", r"assist: web answer in (\d+) ms", "Live meeting help, answers that needed the web"),
    ("perf.log", r"\[chat\] answer took (\d+) ms", "Ask Jelly, whole answer in chat"),
    ("perf.log", r"\[chat\] sorting took (\d+) ms", "Ask Jelly, sorting what kind of request it is"),
    ("perf.log", r"\[ask-plan\] decided in (\d+) ms", "Ask Jelly, deciding whether to read memory, the web or neither"),
    ("perf.log", r"\[ask-plan\] web search in (\d+) ms", "Ask Jelly, web searches made for an answer"),
    ("perf.log", r"\[search\] (\d+) ms", "Memory search, for chat, voice and the phone"),
    ("perf.log", r"\[chat\] ready to answer after (\d+) ms", "Ask Jelly, from the question to the answer starting"),
    ("perf.log", r"\[ask\] first words after (\d+) ms", "Ask Jelly, from the answer starting to its first words"),
];

/// One kind of wait: every value in the window, with when it was seen.
fn measure(text: &str, pattern: &str, since_s: i64) -> Vec<(i64, i64)> {
    let Ok(re) = regex::Regex::new(pattern) else { return Vec::new() };
    text.lines()
        .filter_map(|line| {
            let (secs, rest) = line.split_once(' ')?;
            let at: i64 = secs.parse().ok()?;
            if at < since_s {
                return None;
            }
            let ms: i64 = re.captures(rest)?.get(1)?.as_str().parse().ok()?;
            Some((at, ms))
        })
        .collect()
}

fn secs(ms: i64) -> String {
    if ms < 1_000 {
        format!("{ms} ms")
    } else {
        format!("{:.1} s", ms as f64 / 1000.0)
    }
}

/// "Live meeting help, …: 12 times; usually 2.7 s, the slow one in ten
/// 4.1 s, from 1.9 s to 6.0 s; latest 2.6 s on 22 Oct".
fn line(label: &str, mut values: Vec<(i64, i64)>) -> Option<String> {
    if values.is_empty() {
        return None;
    }
    let latest = *values.iter().max_by_key(|(at, _)| *at)?;
    values.sort_by_key(|(_, ms)| *ms);
    let n = values.len();
    let median = values[n / 2].1;
    let p90 = values[((n * 9) / 10).min(n - 1)].1;
    let day = crate::episodes::clock_date(latest.0 * 1000);
    Some(if n == 1 {
        format!("- {label}: once, {} on {day}", secs(latest.1))
    } else {
        format!(
            "- {label}: {n} times; usually {}, the slow one in ten {}, from {} to {}; latest {} on {day}",
            secs(median),
            secs(p90),
            secs(values[0].1),
            secs(values[n - 1].1),
            secs(latest.1)
        )
    })
}

/// Everything measured in the last 30 days, one line per kind of wait.
pub fn report(storage: &Storage, now_ms: i64) -> String {
    let since_s = (now_ms - WINDOW_MS) / 1000;
    let dir = crate::app_paths::logs_dir();
    let mut files: std::collections::HashMap<&str, String> = std::collections::HashMap::new();
    let mut lines: Vec<String> = Vec::new();
    for (file, pattern, label) in MEASURES {
        let text = files.entry(file).or_insert_with(|| std::fs::read_to_string(dir.join(file)).unwrap_or_default());
        if let Some(l) = line(label, measure(text, pattern, since_s)) {
            lines.push(l);
        }
    }
    let voice: Vec<(i64, i64)> = storage.voice_reply_waits(now_ms - WINDOW_MS, now_ms).into_iter().map(|(at, ms)| (at / 1000, ms)).collect();
    if let Some(l) = line("Talk (voice), from the end of a question to the first word of the reply", voice) {
        lines.push(l);
    }
    if lines.is_empty() {
        return "Jelly has no timing records on this Mac for the last 30 days.".to_string();
    }
    format!("Jelly's own measured speed on this Mac, last 30 days:\n{}", lines.join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_kind_of_wait_reads_as_its_usual_time_its_slow_tail_and_its_latest() {
        let log = "1000 assist: web answer in 18356 ms, 3 source(s)\n1001 assist: answered in 2786 ms -- x\n1002 assist: web answer in 22071 ms, 4 source(s)\n1003 assist: web answer in 6365 ms, 1 source(s)\n900 assist: web answer in 1 ms, too old\nnot a line";
        let v = measure(log, r"assist: web answer in (\d+) ms", 1000);
        assert_eq!(v.len(), 3, "only the window, only this kind");
        let l = line("Web", v).unwrap();
        assert!(l.contains("3 times") && l.contains("usually 18.4 s") && l.contains("from 6.4 s to 22.1 s") && l.contains("latest 6.4 s"), "{l}");
        assert!(line("Web", Vec::new()).is_none());
        assert!(line("Once", vec![(1000, 850)]).unwrap().contains("once, 850 ms"));
    }

    /// The report over this Mac's real logs (no model, no database):
    /// `cargo test --lib print_speed_report -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn print_speed_report() {
        eprintln!("{}", report(&Storage::in_memory_for_tests(), crate::jobs::now_ms() as i64));
    }

    #[test]
    fn every_pattern_reads() {
        for (_, p, _) in MEASURES {
            assert!(regex::Regex::new(p).is_ok(), "{p}");
        }
    }
}
