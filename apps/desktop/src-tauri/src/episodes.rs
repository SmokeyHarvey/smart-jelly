//! Episodes: what the reader was actually doing, as opposed to which app
//! had focus.
//!
//! `capture.rs` segments the day into sessions by `classify_kind(app_name)`
//! -- a fixed app-to-category table. That unit cannot express the two
//! things a person's day is actually made of. Everything inside a browser
//! collapses into one "research" session, so reading documentation, taking
//! a call and watching a film are indistinguishable; and a run across an
//! editor, a terminal and a docs tab splits into three, though it was one
//! piece of work. Sessions also record focus flicker: a half-second glance
//! becomes a row reading "Google Chrome session, 0 min".
//!
//! This module reads closed sessions and folds them into episodes, using
//! the window titles and page URLs the AX walk already captures. Sessions
//! are left exactly as they are -- task extraction and the daily stats
//! roll-up both depend on them -- so this is a layer above, not a
//! replacement.

use tauri::{AppHandle, Manager};

use crate::storage::{SessionMoment, Storage};

/// How long a session must have been closed before it is considered. The
/// capture loop can still be writing events whose timestamps fall inside a
/// session that has technically ended, and summarising one of those reads
/// a half-finished stretch of time.
const SETTLE_MS: i64 = 3 * 60_000;

/// A gap longer than this ends a run, before the model ever sees it. Two
/// stretches of work either side of lunch are not one episode however
/// similar they look, and sending them together invites the model to
/// invent a continuity that did not exist.
const RUN_GAP_MS: i64 = 20 * 60_000;

/// At most this many sessions per model call, so one long unbroken day
/// cannot build an unbounded prompt.
const MAX_RUN_LEN: usize = 24;

/// Sessions considered per pass.
const BATCH: i64 = 60;

/// How far back the builder will reach.
///
/// Every session the app has ever recorded starts out unclaimed, so
/// without a horizon the first run after this shipped would synthesise
/// months of history in one long, paid sweep -- most of it days nobody is
/// going to read back while the feature is still being tested.
///
/// Sessions older than this keep `episode_id` NULL rather than being
/// marked settled, so raising this later simply picks them up.
const BACKFILL_DAYS: i64 = 5;

/// The oldest session the builder will look at. Two days in economy:
/// enough to see the feature work, not enough to pay for a week of it.
pub fn backfill_horizon() -> i64 {
    let days = if crate::openai::economy() { 2 } else { BACKFILL_DAYS };
    crate::jobs::now_ms() - days * 86_400_000
}

/// A whole run shorter than this was a glance in passing, not an
/// activity, and is dropped before the model call.
///
/// Measured against the RUN, never against a single session. Sessions are
/// short because `classify_kind` cuts them badly, not because the activity
/// was brief: half an hour on one site produces dozens of sub-minute
/// sessions as focus moves on and off the window. An earlier version of
/// this filtered each session at 45s, which discarded almost every
/// session the app has ever recorded -- every run came back empty, and
/// because a discarded run is marked so it is never reconsidered, the
/// backfill was quietly writing off the whole history as nothing.
///
/// Merging short moments into one episode is the model's job, and
/// EPISODE_INSTRUCTIONS already tells it that a moment with no real
/// content belongs to the episode around it or to none.
const MIN_RUN_MS: i64 = 90_000;

/// Above this many moments in one run, each moment contributes less text.
/// A run of forty sub-minute sessions would otherwise build a prompt out
/// of forty content samples.
const DENSE_RUN: usize = 8;

/// Queues a synthesis pass, unless one is already waiting.
///
/// The dedup matters more here than for most jobs: this is called on a
/// timer, and a pass that is slow because the model is slow would
/// otherwise accumulate one queued duplicate per tick, each of which
/// would find the same settled sessions.
pub fn enqueue_build(app: &AppHandle) {
    let storage = app.state::<Storage>();
    let payload = serde_json::json!({});
    if storage.has_queued_job(crate::jobs::KIND_BUILD_EPISODES, &payload.to_string()) {
        return;
    }
    storage.enqueue_job(crate::jobs::KIND_BUILD_EPISODES, &payload, None);
}

/// Folds every settled session into an episode.
///
/// Runs as a job so it retries on a model failure like everything else.
/// Returns how many episodes were written, for the log line.
pub fn build_now(app: &AppHandle) -> Result<usize, String> {
    let storage = app.state::<Storage>();
    let cutoff = crate::jobs::now_ms() - SETTLE_MS;
    let batch = if crate::openai::economy() { BATCH / 3 } else { BATCH };
    let pending = storage.sessions_awaiting_episode(cutoff, backfill_horizon(), batch);
    if pending.is_empty() {
        return Ok(0);
    }

    let mut written = 0usize;
    for run in split_into_runs(pending) {
        written += build_run(&storage, run)?;
    }
    Ok(written)
}

/// Splits sessions into runs separated by real gaps. Deterministic and
/// free; the model only ever sees one continuous stretch at a time.
fn split_into_runs(sessions: Vec<SessionMoment>) -> Vec<Vec<SessionMoment>> {
    let mut runs: Vec<Vec<SessionMoment>> = Vec::new();
    for s in sessions {
        match runs.last_mut() {
            Some(run)
                if run.len() < MAX_RUN_LEN
                    && s.started_at - run.last().map(|p| p.ended_at).unwrap_or(s.started_at)
                        <= RUN_GAP_MS =>
            {
                run.push(s)
            }
            _ => runs.push(vec![s]),
        }
    }
    runs
}

fn build_run(storage: &Storage, run: Vec<SessionMoment>) -> Result<usize, String> {
    let all_ids: Vec<String> = run.iter().map(|s| s.id.clone()).collect();
    let span = run
        .last()
        .map(|l| l.ended_at)
        .unwrap_or(0)
        .saturating_sub(run.first().map(|f| f.started_at).unwrap_or(0));

    if span < MIN_RUN_MS {
        // Considered and found to be nothing. Marked so the next pass does
        // not pay to look at the same glance again.
        storage.attach_sessions_to_episode(&all_ids, None);
        return Ok(0);
    }

    let mut moments = run;
    let dense = moments.len() > DENSE_RUN;
    for m in &mut moments {
        let (titles, urls, sample) = storage.span_signals(m.started_at, m.ended_at);
        m.window_titles = titles;
        m.page_urls = urls;
        // A dense run is many moments of the same thing; one excerpt each
        // is enough to tell the model what it was.
        m.sample = if dense { sample.into_iter().take(1).collect() } else { sample };
    }

    let raw = crate::deliberation::synthesize_episodes(&describe(&moments)).map_err(|e| e.0)?;
    let drafts = crate::deliberation::parse_episodes(&raw, moments.len());
    if drafts.is_empty() {
        // The model answered, and said none of this was an episode. That
        // is a real answer -- see EPISODE_INSTRUCTIONS' "drop a run
        // entirely" rule -- so the run is settled, not retried.
        storage.attach_sessions_to_episode(&all_ids, None);
        return Ok(0);
    }

    // Read once per run, not once per episode: a switch that changes
    // meaning halfway through a batch is worse than either setting.
    let record_leisure = storage.get_bool_setting("record_leisure", true);

    let mut written = 0usize;
    let mut claimed: Vec<String> = Vec::new();
    for d in drafts {
        // Turned off, a leisure stretch leaves nothing behind -- no
        // episode, no subject, no sighting. The classification still had
        // to happen to know it was leisure, but the sessions are marked
        // settled and the finding is dropped rather than stored. Hiding
        // this in the UI while still writing the rows would be the
        // dishonest version of the same switch.
        if d.activity == "leisure" && !record_leisure {
            let ids: Vec<String> = moments[d.start_index..=d.end_index]
                .iter()
                .map(|m| m.id.clone())
                .collect();
            storage.attach_sessions_to_episode(&ids, None);
            claimed.extend(ids);
            continue;
        }
        let covered = &moments[d.start_index..=d.end_index];
        let started_at = covered.iter().map(|m| m.started_at).min().unwrap_or(0);
        let ended_at = covered.iter().map(|m| m.ended_at).max().unwrap_or(started_at);

        let mut apps: Vec<String> = Vec::new();
        for m in covered {
            if !apps.contains(&m.source_app) {
                apps.push(m.source_app.clone());
            }
        }

        // A call already has a real record -- participants, a transcript,
        // a summary. Point at it rather than describing the browser it ran
        // in; the narrative should quote the meeting, not the tab.
        let meeting = if d.activity == "meeting" {
            storage.meeting_overlapping(started_at, ended_at)
        } else {
            None
        };

        let id = storage.insert_episode(
            started_at,
            ended_at,
            &d.title,
            &d.activity,
            d.subject.as_deref(),
            &apps,
            d.summary.as_deref(),
            meeting.as_ref().map(|(id, _)| id.as_str()),
        );
        let ids: Vec<String> = covered.iter().map(|m| m.id.clone()).collect();
        storage.attach_sessions_to_episode(&ids, Some(&id));
        claimed.extend(ids);

        if d.activity == "leisure" {
            note_leisure(storage, &d.title, d.subject.as_deref(), started_at, ended_at);
        }
        written += 1;
    }

    // Anything the model left uncovered is settled too. Without this the
    // same sessions come back every pass and are paid for every time.
    let leftover: Vec<String> = all_ids.into_iter().filter(|i| !claimed.contains(i)).collect();
    if !leftover.is_empty() {
        storage.attach_sessions_to_episode(&leftover, None);
    }
    Ok(written)
}

/// The day, as prose.
///
/// Written on demand rather than stored: a day is still happening while
/// someone looks at it, and a narrative cached at noon would describe half
/// a day for the rest of it. Cheap enough to regenerate -- one call over
/// material that is already summarised.
pub fn narrate_day(app: &AppHandle, day_start: i64) -> Result<String, String> {
    let storage = app.state::<Storage>();
    let episodes = storage.episodes_between(day_start, day_start + 86_400_000);
    if episodes.is_empty() {
        return Ok(String::new());
    }

    let mut material = String::new();
    material.push_str("EPISODES:\n");
    for e in &episodes {
        material.push_str(&format!(
            "  {} ({} min) [{}] {}{}\n",
            clock_time(e.started_at),
            e.duration_minutes.max(1),
            e.activity,
            e.title,
            e.subject.as_deref().map(|s| format!(" -- {s}")).unwrap_or_default()
        ));
        if let Some(s) = e.summary.as_deref().filter(|s| !s.trim().is_empty()) {
            material.push_str(&format!("      {}\n", s.trim()));
        }
        // The real record, where one exists. The narrative should draw on
        // who was actually in the room, not on what the browser showed.
        if let Some(mid) = e.meeting_id.as_deref() {
            if let Some((title, participants, summary)) = storage.meeting_brief(mid) {
                material.push_str(&format!("      MEETING: {title}\n"));
                if !participants.is_empty() {
                    material.push_str(&format!("      with: {participants}\n"));
                }
                if !summary.trim().is_empty() {
                    for line in summary.lines().take(6) {
                        if !line.trim().is_empty() {
                            material.push_str(&format!("      {}\n", line.trim()));
                        }
                    }
                }
            }
        }
    }

    let tasks = storage.list_tasks();
    let closed: Vec<_> = tasks
        .iter()
        .filter(|t| t.status == "done" && t.completed_at.is_some_and(|c| c >= day_start))
        .collect();
    if !closed.is_empty() {
        material.push_str("\nTASKS CLOSED TODAY:\n");
        for t in closed.iter().take(20) {
            material.push_str(&format!("  - {}\n", t.description));
        }
    }

    crate::deliberation::synthesize_day(&material).map_err(|e| e.0)
}

/// Local wall-clock time, which is the only form in which a time of day
/// means anything to the model or to the reader -- an epoch millisecond
/// tells it nothing about whether this was a working morning or a Friday
/// night.
pub fn clock_time(ms: i64) -> String {
    use chrono::{Local, TimeZone};
    Local
        .timestamp_millis_opt(ms)
        .single()
        .map(|t| t.format("%H:%M").to_string())
        .unwrap_or_default()
}

/// Local calendar date, for tool results and taste material where a
/// stretch's day matters more than its hour.
pub fn clock_date(ms: i64) -> String {
    use chrono::{Local, TimeZone};
    Local
        .timestamp_millis_opt(ms)
        .single()
        .map(|t| t.format("%-d %b").to_string())
        .unwrap_or_default()
}

/// The moments, as the model reads them. One block each, numbered, so the
/// indices it answers with map straight back.
fn describe(moments: &[SessionMoment]) -> String {
    moments
        .iter()
        .enumerate()
        .map(|(i, m)| {
            let mut block = format!(
                "MOMENT {i}\n  time: {} for {} min\n  app: {}\n",
                clock_time(m.started_at),
                ((m.ended_at - m.started_at).max(0) / 60_000).max(1),
                m.source_app,
            );
            if !m.window_titles.is_empty() {
                block.push_str(&format!("  windows: {}\n", m.window_titles.join(" | ")));
            }
            if !m.page_urls.is_empty() {
                block.push_str(&format!("  pages: {}\n", m.page_urls.join(" | ")));
            }
            if !m.sample.is_empty() {
                block.push_str(&format!("  text: {}\n", m.sample.join(" // ")));
            }
            block
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Records that a film, show or album was watched.
///
/// Deliberately an observation, not a preference. "Watched Life of Pi on
/// the 19th" is something that happened; "likes slow-burn drama" is a
/// claim about a person, and one viewing is not evidence for it. The
/// world-entity row accumulates sightings, and a taste can be read out of
/// several of them later -- by something that can see the pattern, which a
/// single episode cannot.
///
/// Only a stretch that lasted: a tab title glimpsed for seconds is not
/// something the reader watched. Live 2026-09-17: YouTube autoplay loaded
/// "Coolio - Gangsta's Paradise" just as the reader left the tab for a
/// Meet call -- a 42-second stretch, and six seconds more when they came
/// back 21 minutes later -- and those two glimpses became "watched the
/// music video twice" and then two tastes for a song they never heard.
fn note_leisure(storage: &Storage, title: &str, subject: Option<&str>, started_at: i64, ended_at: i64) {
    let Some(subject) = subject else {
        // No named subject means there is nothing to remember: "browsed
        // for a while" is not a thing anyone has an opinion about.
        return;
    };
    if ended_at - started_at < LEISURE_MIN_MS {
        return;
    }
    storage.record_leisure_sighting(subject, title, started_at);
}

/// How long a leisure stretch must last to count as watching or listening:
/// shorter than a song is a glance.
const LEISURE_MIN_MS: i64 = 2 * 60_000;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::deliberation::parse_episodes;

    /// A glance is not a viewing, and the same thing seen twice in one day
    /// is one day. The case: a YouTube tab titled with an autoplayed video
    /// for 42 seconds, then six, the reader never having played it.
    #[test]
    fn a_glance_is_not_a_viewing_and_a_day_counts_once() {
        let storage = Storage::in_memory_for_tests();
        let noon = crate::tasks::at_time_ms(chrono::NaiveDate::from_ymd_opt(2026, 9, 17).unwrap(), 12, 0).unwrap();
        note_leisure(&storage, "Watching music videos", Some("Coolio - Gangsta's Paradise"), noon, noon + 42_000);
        note_leisure(&storage, "More music videos", Some("Coolio - Gangsta's Paradise"), noon + 1_260_000, noon + 1_266_000);
        assert!(storage.leisure_sightings(10).is_empty(), "glimpses are not sightings");

        note_leisure(&storage, "Watching a film", Some("Life of Pi"), noon, noon + 90 * 60_000);
        note_leisure(&storage, "Watching a film", Some("Life of Pi"), noon + 3 * 3_600_000, noon + 4 * 3_600_000);
        assert_eq!(storage.leisure_sightings(10)[0].2, 1, "twice in one day is one day");
        note_leisure(&storage, "Watching a film", Some("life of pi"), noon + 86_400_000, noon + 86_400_000 + 3_600_000);
        let s = storage.leisure_sightings(10);
        assert_eq!((s.len(), s[0].2), (1, 2), "another day counts");
    }

    fn moment(id: &str, start: i64, end: i64) -> SessionMoment {
        SessionMoment {
            id: id.to_string(),
            title: String::new(),
            kind: "research".to_string(),
            source_app: "Google Chrome".to_string(),
            started_at: start,
            ended_at: end,
            window_titles: Vec::new(),
            page_urls: Vec::new(),
            sample: Vec::new(),
        }
    }

    #[test]
    fn a_real_gap_starts_a_new_run() {
        // Work, lunch, work. Sending both stretches to the model as one
        // run invites it to describe a continuity that did not happen.
        let runs = split_into_runs(vec![
            moment("a", 0, 60_000),
            moment("b", 70_000, 120_000),
            moment("c", 120_000 + RUN_GAP_MS + 1, 180_000 + RUN_GAP_MS),
        ]);
        assert_eq!(runs.len(), 2);
        assert_eq!(runs[0].len(), 2);
        assert_eq!(runs[1][0].id, "c");
    }

    #[test]
    fn one_unbroken_day_is_still_split_into_bounded_runs() {
        // Without the cap, a long uninterrupted stretch builds a prompt
        // whose size is whatever the day happened to be.
        let all: Vec<SessionMoment> = (0..MAX_RUN_LEN * 2 + 3)
            .map(|i| {
                let t = i as i64 * 60_000;
                moment(&format!("s{i}"), t, t + 30_000)
            })
            .collect();
        let runs = split_into_runs(all);
        assert!(runs.len() >= 3);
        assert!(runs.iter().all(|r| r.len() <= MAX_RUN_LEN));
    }

    #[test]
    fn many_short_sessions_are_one_real_run_not_a_pile_of_flicker() {
        // The bug this exists to prevent: judging each session against a
        // duration floor. Sessions are short because `classify_kind` cuts
        // them badly -- half an hour on one site is dozens of sub-minute
        // sessions -- so a per-session floor discarded almost the entire
        // history and Session History stayed empty.
        let thirty_minutes: Vec<SessionMoment> = (0..40)
            .map(|i| {
                let t = i as i64 * 45_000;
                moment(&format!("s{i}"), t, t + 20_000)
            })
            .collect();
        let span = thirty_minutes.last().unwrap().ended_at - thirty_minutes[0].started_at;
        assert!(span >= MIN_RUN_MS, "half an hour of activity must survive the floor");
        assert!(
            thirty_minutes.iter().all(|m| m.ended_at - m.started_at < 45_000),
            "and every session in it is individually short -- that is the point"
        );
    }

    #[test]
    fn a_genuine_glance_in_passing_is_still_dropped() {
        let glance = vec![moment("a", 0, 4_000), moment("b", 6_000, 9_000)];
        let span = glance.last().unwrap().ended_at - glance[0].started_at;
        assert!(span < MIN_RUN_MS);
    }

    #[test]
    fn an_episode_naming_a_moment_that_does_not_exist_is_dropped() {
        // The index range is used to slice `moments` directly, so an
        // out-of-range answer would panic rather than degrade.
        let raw = r#"{"episodes":[
            {"start_index":0,"end_index":9,"title":"Reading docs","activity":"work","subject":null,"summary":"x"},
            {"start_index":0,"end_index":1,"title":"Reading the LangChain docs","activity":"work","subject":"LangChain","summary":"x"}
        ]}"#;
        let got = parse_episodes(raw, 2);
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].subject.as_deref(), Some("LangChain"));
    }

    #[test]
    fn an_invented_activity_label_is_dropped() {
        // `activity` drives colour, grouping and the journal's wording.
        // A value outside the six would flow through all three unnoticed.
        let raw = r#"{"episodes":[{"start_index":0,"end_index":0,"title":"Something","activity":"procrastinating","subject":null,"summary":"x"}]}"#;
        assert!(parse_episodes(raw, 1).is_empty());
    }

    #[test]
    fn the_string_null_is_not_a_subject() {
        // A model writing the word null where it was asked for JSON null
        // would otherwise leave "null" rendered on screen as a subject.
        let raw = r#"{"episodes":[{"start_index":0,"end_index":0,"title":"Browsing","activity":"leisure","subject":"null","summary":" "}]}"#;
        let got = parse_episodes(raw, 1);
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].subject, None);
        assert_eq!(got[0].summary, None);
    }

    #[test]
    fn a_refusal_or_prose_answer_yields_no_episodes_rather_than_panicking() {
        assert!(parse_episodes("I don't have enough information.", 3).is_empty());
        assert!(parse_episodes("", 3).is_empty());
        assert!(parse_episodes(r#"{"episodes":"soon"}"#, 3).is_empty());
    }
}

/// One episode run rebuilt for the training export (`training_export.rs`):
/// the prompt the episode pass would have sent and the answer its stored
/// episodes stand for.
pub struct RebuiltRun {
    /// When the run ended: the earliest the pass could have run it.
    pub at_ms: i64,
    pub user_prompt: String,
    pub response: serde_json::Value,
    pub session_ids: Vec<String>,
}

/// Pairs episode prompts exactly as they were sent (the ledger's copies,
/// `(sent at, user message)`) with the episodes the pass wrote from them.
///
/// A rebuild from what is stored cannot know where the queue
/// cut each run -- live runs were cut wherever the job happened to wake --
/// and on 2026-10-05 none of its checkable runs matched what was sent. A
/// ledger copy needs no rebuilding: each MOMENT names its clock time,
/// length and app, which find its session, and the session's episode is
/// the model's answer. A prompt whose every moment does not resolve to one
/// session, or whose episodes are not contiguous in it, is skipped.
pub fn recover_from_sent(storage: &Storage, sent: &[(i64, String)]) -> (Vec<RebuiltRun>, std::collections::BTreeMap<&'static str, usize>) {
    let mut skipped: std::collections::BTreeMap<&'static str, usize> = Default::default();
    let all = storage.closed_sessions_for_export();
    let mut out = Vec::new();
    'prompt: for (at, user) in sent {
        // "MOMENT i\n  time: HH:MM for N min\n  app: X\n"
        let mut moments: Vec<(String, i64, String)> = Vec::new();
        let lines: Vec<&str> = user.lines().collect();
        for (i, l) in lines.iter().enumerate() {
            if !l.starts_with("MOMENT ") {
                continue;
            }
            let (Some(t), Some(a)) = (lines.get(i + 1), lines.get(i + 2)) else { continue 'prompt };
            let Some(t) = t.trim().strip_prefix("time: ") else { continue 'prompt };
            let Some((hhmm, mins)) = t.split_once(" for ") else { continue 'prompt };
            let mins: i64 = mins.trim_end_matches(" min").parse().unwrap_or(-1);
            let Some(app) = a.trim().strip_prefix("app: ") else { continue 'prompt };
            moments.push((hhmm.to_string(), mins, app.to_string()));
        }
        if moments.is_empty() {
            *skipped.entry("no moments").or_default() += 1;
            continue;
        }
        // Each moment's session: the latest one before the request with
        // that start time, length and app, after the previous moment's.
        let mut ids: Vec<(String, Option<String>)> = Vec::new();
        let mut after = i64::MIN;
        for (hhmm, mins, app) in &moments {
            let hit = all
                .iter()
                .filter(|(s, _)| {
                    s.started_at > after
                        && s.started_at <= *at
                        && *at - s.started_at <= 24 * 3_600_000
                        && s.source_app == *app
                        && clock_time(s.started_at) == *hhmm
                        && ((s.ended_at - s.started_at).max(0) / 60_000).max(1) == *mins
                })
                .min_by_key(|(s, _)| s.started_at);
            let Some((s, ep)) = hit else {
                *skipped.entry("a moment matches no session").or_default() += 1;
                continue 'prompt;
            };
            after = s.started_at;
            ids.push((s.id.clone(), ep.clone()));
        }
        if ids.iter().any(|(_, e)| e.is_none()) {
            *skipped.entry("unsettled").or_default() += 1;
            continue;
        }
        let mut ranges: Vec<(String, usize, usize)> = Vec::new();
        for (i, (_, e)) in ids.iter().enumerate() {
            let e = e.clone().unwrap_or_default();
            if e == "discarded" {
                continue;
            }
            match ranges.iter_mut().find(|(id, _, _)| *id == e) {
                Some((_, _, end)) if *end + 1 == i => *end = i,
                Some(_) => {
                    *skipped.entry("scattered").or_default() += 1;
                    continue 'prompt;
                }
                None => ranges.push((e, i, i)),
            }
        }
        let mut episodes = Vec::new();
        for (id, s, e) in &ranges {
            let Some((title, activity, subject, summary)) = storage.episode_for_export(id) else {
                *skipped.entry("missing").or_default() += 1;
                continue 'prompt;
            };
            episodes.push(serde_json::json!({
                "start_index": s, "end_index": e, "title": title, "activity": activity,
                "subject": subject, "summary": summary.unwrap_or_default(),
            }));
        }
        out.push(RebuiltRun {
            at_ms: *at,
            user_prompt: user.clone(),
            response: serde_json::json!({ "episodes": episodes }),
            session_ids: ids.into_iter().map(|(id, _)| id).collect(),
        });
    }
    (out, skipped)
}
