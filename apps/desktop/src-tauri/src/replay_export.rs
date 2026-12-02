//! Replay prompts for extraction and resolution (written 2026-10-05, the replay export spec).
//!
//! **Staging builds only**, written to `<data dir>/training-export/`, and no
//! model is called: this only writes requests down. A replay sends them to the
//! teacher model itself.
//!
//! The history export could not rebuild these two purposes as they were
//! sent. This writes something different: the requests TODAY'S code would
//! send, built from the conversations already stored, at each moment the
//! live job would plausibly have run. Every piece of a request comes from
//! the live job's own functions (`tasks::extraction_thread`,
//! `tasks::build_extraction_prompt`, `deliberation::extraction_context`,
//! `resolution::candidate_evidence`, `resolution::build_prompt`) and
//! passes through `scrub::for_model` the way every request does on its way
//! out. A request is therefore one prompt version, today's.
//!
//! The past moment is rebuilt from what is stored:
//!
//!   * Messages as they stood: those the app had captured by the moment
//!     (a re-capture can store an older message late, so the capture's
//!     time counts, not the send time).
//!   * Tasks as they stood: created at or before it, and not yet done at
//!     it (`completed_at`) or dismissed by it. A dismissal has no time of
//!     its own, so the row's last change (`updated_at`) stands in for it.
//!   * Extraction moments: the live job runs a minute after a capture
//!     brings new messages (`CONVERSATION_EXTRACTION_DELAY_MS`; captures
//!     inside that minute ride along), and reads every message newer than
//!     its watermark less a 30-minute overlap; the watermark then moves to
//!     the newest message it read, gated or not.
//!   * Resolution moments: the live job runs when a capture lands new
//!     messages in a thread with open tasks: one moment per capture.
//!
//! The live jobs' pre-model gates run too, where they can be computed:
//!
//!   * extraction: the relevance and substance gates;
//!   * resolution: the withdrawal shortcut.
//!
//! Three steps can't be re-run without a model or the state of the day,
//! and are counted in the summary:
//!
//!   * the follow-up settling that runs before resolution (a model call);
//!   * the "learned irrelevant" source list (it depends on later
//!     dismissals);
//!   * windows that would have gone to the explicit-command prompt
//!     instead (a different purpose, `command`).
//!
//! Output, one JSON object per line:
//!
//!   * `extraction.replay.jsonl`
//!   * `resolution.replay.jsonl`
//!   * `replay.labels.jsonl`: what the reader did with every task named in
//!     either file.
//!   * `replay-summary.json`: counts and skips.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use crate::storage::{Message, Storage, Task};
use crate::training_export::{touches_banking, Ledger};

/// A task as it stood at a moment: `None` when it did not exist yet or had
/// been dismissed by then, else the status the live job would have read.
fn status_at(t: &Task, updated_at: i64, at: i64) -> Option<&'static str> {
    if t.created_at > at {
        return None;
    }
    if t.completed_at.is_some_and(|c| c <= at) || (t.status == "done" && t.completed_at.is_none() && updated_at <= at) {
        return Some("done");
    }
    if t.status == "dismissed" && updated_at <= at {
        return None;
    }
    Some("open")
}

/// When the app first had a message: the time of the capture that stored
/// it (a re-capture can store an older message late), never before it was
/// sent. Falls back to the send time when the capture is gone.
fn known_at(m: &Message, captured: &HashMap<i64, i64>) -> i64 {
    m.source_event_id.and_then(|e| captured.get(&e).copied()).unwrap_or(m.ts_utc).max(m.ts_utc)
}

/// When the extraction job would have run: a minute after a capture
/// brought new messages, with captures inside that minute riding along
/// (one queued job per thread).
fn extraction_runs(captures: &[i64]) -> Vec<i64> {
    let mut runs: Vec<i64> = Vec::new();
    for &c in captures {
        if runs.last().is_none_or(|&r| c > r) {
            runs.push(c + crate::tasks::CONVERSATION_EXTRACTION_DELAY_MS);
        }
    }
    runs
}

#[derive(Default, serde::Serialize)]
struct Count {
    written: usize,
    verified: usize,
    mismatched: usize,
    unverifiable: usize,
    skipped: BTreeMap<String, usize>,
}

impl Count {
    fn skip(&mut self, why: &str) {
        *self.skipped.entry(why.to_string()).or_default() += 1;
    }
    fn tally(&mut self, v: Option<bool>) {
        self.written += 1;
        match v {
            Some(true) => self.verified += 1,
            Some(false) => self.mismatched += 1,
            None => self.unverifiable += 1,
        }
    }
}

/// What the replay wrote, for the Privacy screen.
#[derive(serde::Serialize)]
pub struct ReplaySummary {
    pub folder: String,
    pub extraction: usize,
    pub resolution: usize,
    pub tasks_labelled: usize,
}

/// Runs the replay. Staging builds only; calls no model.
pub fn export(storage: &Storage) -> Result<ReplaySummary, String> {
    if !crate::answers::enabled() {
        return Err("the replay export exists in the staging build only".into());
    }
    let dir = crate::app_paths::db_dir().join("training-export");
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let ledger = Ledger::load(storage);
    let identities = storage.get_self_identities();
    let captured = storage.event_capture_times();
    let ext_system = &*crate::prompts::plain(crate::deliberation::EXTRACTION_INSTRUCTIONS);
    let res_system = &*crate::prompts::plain(crate::deliberation::RESOLUTION_INSTRUCTIONS);
    let mut ext = Count::default();
    let mut res = Count::default();
    let mut ext_lines = Vec::new();
    let mut res_lines = Vec::new();
    let mut named: BTreeSet<String> = BTreeSet::new();

    for c in storage.list_conversations(i64::MAX) {
        let messages = storage.get_conversation_messages(&c.id);
        if messages.is_empty() {
            continue;
        }
        if touches_banking(&c.title) || c.url.as_deref().is_some_and(touches_banking) {
            ext.skip("banking (never to be read)");
            res.skip("banking (never to be read)");
            continue;
        }
        let stored_group = storage.thread_is_group(&c.app_name, &c.title);
        let tasks = storage.thread_tasks_any_status(&c.app_name, &c.title);

        let captured_at: Vec<i64> = messages.iter().map(|m| known_at(m, &captured)).collect();
        let mut captures = captured_at.clone();
        captures.sort_unstable();
        captures.dedup();

        // ---- extraction windows
        let mut watermark = 0i64;
        for end in extraction_runs(&captures) {
            let mut window: Vec<Message> = messages
                .iter()
                .zip(&captured_at)
                .filter(|(m, k)| **k <= end && m.ts_utc > watermark.saturating_sub(crate::tasks::CONVERSATION_EXTRACTION_OVERLAP_MS))
                .map(|(m, _)| m.clone())
                .collect();
            if !window.iter().any(|m| m.ts_utc > watermark) {
                continue;
            }
            let previous = watermark;
            // Gated windows move the watermark too, as they do live.
            watermark = window.iter().map(|m| m.ts_utc).max().unwrap_or(watermark);
            if !crate::relevance::thread_has_anything_for_me_in(&window, &c.app_name, &c.title, stored_group, &identities) {
                ext.skip("relevance gate (nothing addressed to the reader)");
                continue;
            }
            if !crate::tasks::thread_has_substance(&window) {
                ext.skip("substance gate (nothing substantial)");
                continue;
            }
            if window.len() > crate::tasks::MAX_THREAD_MESSAGES {
                window = window.split_off(window.len() - crate::tasks::MAX_THREAD_MESSAGES);
            }
            if window.iter().any(|m| m.direction == "outgoing" && crate::tasks::contains_explicit_jelly_command(&m.text)) {
                ext.skip("explicit @jelly command (purpose `command`, not extraction)");
                continue;
            }
            // ALREADY TRACKED as the job would have read it then: open
            // ones, and done ones from the day before.
            let since = end - crate::tasks::TRACKED_TASKS_CONTEXT_WINDOW_MS;
            let tracked: Vec<(&Task, &'static str)> = tasks
                .iter()
                .filter_map(|(t, u)| status_at(t, *u, end).map(|s| (t, s)))
                .filter(|(t, s)| *s == "open" || t.created_at >= since)
                .collect();
            let tracked_pairs: Vec<(String, String)> = tracked.iter().map(|(t, s)| (s.to_string(), t.description.clone())).collect();
            let thread = crate::tasks::extraction_thread(&c.app_name, &c.title, &window, &identities);
            let content = crate::tasks::tail_truncate(&crate::tasks::build_extraction_prompt(&tracked_pairs, &thread), crate::tasks::MAX_BATCH_CONTENT_CHARS);
            let user = crate::scrub::for_model(&crate::deliberation::extraction_context(&content));
            if touches_banking(&user) {
                ext.skip("banking (never to be read)");
                continue;
            }
            // Tasks this window's messages gave rise to: anchored to the
            // cited message's time, so created inside the window's new part.
            let created: Vec<String> = tasks
                .iter()
                .filter(|(t, _)| t.kind == "task" && t.created_at > previous && t.created_at <= watermark)
                .map(|(t, _)| t.id.clone())
                .collect();
            let existing: Vec<String> = tracked.iter().map(|(t, _)| t.id.clone()).collect();
            named.extend(created.iter().cloned());
            named.extend(existing.iter().cloned());
            let v = ledger.check_user("extraction", &user, end, (0, 30 * 60_000));
            ext.tally(v);
            ext_lines.push(serde_json::json!({
                "purpose": "extraction",
                "at_ms": end,
                "system_sha": crate::answers::sha(ext_system),
                "user_prompt": user,
                "conversation_id": c.id,
                "message_ids": window.iter().map(|m| m.id).collect::<Vec<_>>(),
                "tasks_existing_ids": existing,
                "tasks_created_in_window_ids": created,
                "verified": v,
            }));
        }

        // ---- resolution moments
        if tasks.is_empty() {
            continue;
        }
        let mut last_sent: Option<(Vec<String>, Vec<i64>)> = None;
        for &at in &captures {
            let open: Vec<Task> = tasks
                .iter()
                .filter(|(t, u)| status_at(t, *u, at) == Some("open"))
                .map(|(t, _)| t.clone())
                .collect();
            if open.is_empty() {
                continue;
            }
            let so_far: Vec<Message> = messages.iter().zip(&captured_at).filter(|(_, k)| **k <= at).map(|(m, _)| m.clone()).collect();
            let evidence = crate::resolution::candidate_evidence(&so_far, &open);
            if evidence.is_empty() {
                continue;
            }
            let task_ids: Vec<String> = open.iter().map(|t| t.id.clone()).collect();
            let message_ids: Vec<i64> = evidence.iter().map(|m| m.id).collect();
            // Nothing new since the last moment: the job would not run again.
            if last_sent.as_ref() == Some(&(task_ids.clone(), message_ids.clone())) {
                continue;
            }
            // The live job settles an explicit withdrawal without the model.
            if evidence
                .iter()
                .rev()
                .find(|m| m.direction == "incoming" && crate::resolution::is_withdrawal(&m.text))
                .is_some_and(|w| crate::resolution::withdrawal_target(&open, w.reply_to_text.as_deref()).is_some())
            {
                res.skip("withdrawal (settled without the model)");
                last_sent = Some((task_ids, message_ids));
                continue;
            }
            let user = crate::scrub::for_model(&crate::resolution::build_prompt(&open, &evidence, None));
            if touches_banking(&user) {
                res.skip("banking (never to be read)");
                continue;
            }
            named.extend(task_ids.iter().cloned());
            let v = ledger.check_user("resolution", &user, at, (0, 30 * 60_000));
            res.tally(v);
            res_lines.push(serde_json::json!({
                "purpose": "resolution",
                "at_ms": at,
                "system_sha": crate::answers::sha(res_system),
                "user_prompt": user,
                "conversation_id": c.id,
                "task_ids": task_ids,
                "task_kinds": open.iter().map(|t| t.kind.clone()).collect::<Vec<_>>(),
                "message_ids": message_ids,
                "verified": v,
            }));
            last_sent = Some((task_ids, message_ids));
        }
    }

    // ---- what the reader did with every task named above
    let signals = storage.rows_as_json("SELECT task_id, kind, confirmed, reviewed, created_at FROM review_signals");
    let mut by_task: HashMap<String, Vec<serde_json::Value>> = HashMap::new();
    for s in signals {
        if let Some(t) = s["task_id"].as_str() {
            by_task.entry(t.to_string()).or_default().push(s);
        }
    }
    let label_rows = storage.rows_as_json(
        "SELECT id, kind, description, status, created_at, completed_at, completed_by, completion_evidence,
                dismissal_classification, dismissal_reasoning, updated_at FROM tasks",
    );
    let labels: Vec<serde_json::Value> = label_rows
        .into_iter()
        .filter(|t| t["id"].as_str().is_some_and(|id| named.contains(id)))
        .map(|mut t| {
            let id = t["id"].as_str().unwrap_or_default().to_string();
            t["review_signals"] = serde_json::json!(by_task.remove(&id).unwrap_or_default());
            t
        })
        .collect();

    let write = |name: &str, lines: &[serde_json::Value]| -> Result<(), String> {
        use std::io::Write;
        let path = dir.join(name);
        let mut f = std::fs::File::create(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        for l in lines {
            writeln!(f, "{l}").map_err(|e| e.to_string())?;
        }
        Ok(())
    };
    write("extraction.replay.jsonl", &ext_lines)?;
    write("resolution.replay.jsonl", &res_lines)?;
    write("replay.labels.jsonl", &labels)?;
    let summary = serde_json::json!({
        "exported_at_ms": crate::jobs::now_ms(),
        "ledger_reaches_back_to_ms": ledger.since,
        "extraction": ext,
        "resolution": res,
        "tasks_labelled": labels.len(),
        "not_replayed": {
            "follow-up settling before resolution": "Today's job first asks the model (`reply_settles`) whether a thread's answers settle its follow-up items, and drops those before the resolution call. That cannot run without a model, so follow-up and reply items stay in OPEN TASKS here; `task_kinds` marks them.",
            "learned-irrelevant sources": "The job skips sources the reader keeps dismissing. That list depends on dismissals made later, so it is not applied; those windows are replayed.",
            "explicit @jelly commands": "Those windows go to a different prompt (purpose `command`) and are left out.",
        },
        "how_to_read": "Prompts are today's code on stored inputs, one prompt version per purpose (system_sha). verified=true: the ledger still holds a request with this exact user message (the live job ran this exact window; its instructions may have been an earlier version). false: the ledger holds requests for this purpose at that time, none identical (usually a different window cut). null: older than the ledger's 7 days. tasks_created_in_window_ids is approximate: tasks whose created_at (anchored to the cited message) falls in the window's new part. A dismissal's time is the task row's last change.",
    });
    std::fs::write(dir.join("replay-summary.json"), serde_json::to_string_pretty(&summary).unwrap()).map_err(|e| e.to_string())?;
    // Procedural memory's requests, one per day.
    if let Err(e) = crate::procedure_export::export(storage) {
        println!("[replay] procedure export: {e}");
    }
    // Ask Jelly's tool loop, split back into rounds.
    if let Err(e) = crate::ask_export::export(storage) {
        println!("[replay] ask export: {e}");
    }
    Ok(ReplaySummary { folder: dir.display().to_string(), extraction: ext_lines.len(), resolution: res_lines.len(), tasks_labelled: labels.len() })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Runs the replay on a COPY of this build's database.
    /// `JELLY_ENV=staging cargo test --lib db_replay_export -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn db_replay_export() {
        let Some(storage) = Storage::open_copy_for_tests() else { return };
        match export(&storage) {
            Ok(s) => {
                eprintln!("extraction {} / resolution {} / tasks labelled {} -> {}", s.extraction, s.resolution, s.tasks_labelled, s.folder);
                eprintln!("{}", std::fs::read_to_string(std::path::Path::new(&s.folder).join("replay-summary.json")).unwrap_or_default());
            }
            Err(e) => eprintln!("replay failed: {e}"),
        }
    }

    /// Where replayed requests differ from the closest one the ledger
    /// shows was sent. `JELLY_ENV=staging cargo test --lib db_replay_diff -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn db_replay_diff() {
        let Some(storage) = Storage::open_copy_for_tests() else { return };
        let Ok(s) = export(&storage) else { return };
        let ledger = Ledger::load(&storage);
        for purpose in ["extraction", "resolution"] {
            let text = std::fs::read_to_string(std::path::Path::new(&s.folder).join(format!("{purpose}.replay.jsonl"))).unwrap_or_default();
            let sent: Vec<(i64, String)> = ledger.rows.get(purpose).map(|r| r.iter().filter_map(|(at, _, b)| b.split_once("\n\nUSER: ").map(|(_, u)| (*at, u.to_string()))).collect()).unwrap_or_default();
            eprintln!("\n===== {purpose}: {} sent in the ledger", sent.len());
            let mut shown = 0;
            for l in text.lines() {
                let v: serde_json::Value = serde_json::from_str(l).unwrap();
                if v["verified"] != serde_json::json!(false) || shown >= 6 {
                    continue;
                }
                shown += 1;
                let mine = v["user_prompt"].as_str().unwrap_or_default();
                let at = v["at_ms"].as_i64().unwrap_or_default();
                let near: Vec<&(i64, String)> = sent.iter().filter(|(t, _)| *t >= at && *t <= at + 30 * 60_000).collect();
                let best = near.iter().max_by_key(|(_, u)| u.chars().zip(mine.chars()).take_while(|(a, b)| a == b).count()).unwrap();
                let common = best.1.chars().zip(mine.chars()).take_while(|(a, b)| a == b).count();
                let ctx = |t: &str| t.chars().skip(common.saturating_sub(60)).take(200).collect::<String>().replace('\n', "\\n");
                eprintln!("\n[{purpose}] replayed at {at}, sent {} ms later: same for {common} chars (sent {} / replayed {})\n  SENT:     {}\n  REPLAYED: {}", best.0 - at, best.1.chars().count(), mine.chars().count(), ctx(&best.1), ctx(mine));
            }
        }
    }

    fn msg(id: i64, ts: i64, event: i64) -> Message {
        Message { id, conversation_id: "c".into(), sender: Some("Dana".into()), direction: "incoming".into(), text: format!("m{id}"), ts_utc: ts, source_event_id: Some(event), reply_to_text: None }
    }

    #[test]
    fn a_message_counts_from_its_capture_and_runs_follow_captures() {
        let captured = HashMap::from([(10, 50_000), (11, 300_000)]);
        // Sent at 0, captured at 50s; an older message stored late by a
        // re-capture at 300s; one whose capture is gone keeps its send time.
        assert_eq!(known_at(&msg(1, 0, 10), &captured), 50_000);
        assert_eq!(known_at(&msg(2, 40_000, 11), &captured), 300_000);
        assert_eq!(known_at(&msg(3, 70_000, 99), &captured), 70_000);
        // A capture inside the minute rides along with the queued run.
        assert_eq!(extraction_runs(&[50_000, 90_000, 300_000]), vec![110_000, 360_000]);
    }

    #[test]
    fn a_task_is_read_as_it_stood_at_the_moment() {
        let storage = Storage::in_memory_for_tests();
        let t = storage.insert_task("Send Dana the deck", None, None, "WhatsApp", Some("Dana"), "snip", None, None, "high", None);
        let mut task = storage.get_task(&t.id).unwrap();
        task.created_at = 1_000;
        assert_eq!(status_at(&task, 1_000, 500), None, "not yet created");
        assert_eq!(status_at(&task, 1_000, 2_000), Some("open"));
        task.completed_at = Some(5_000);
        task.status = "done".into();
        assert_eq!(status_at(&task, 5_000, 4_000), Some("open"), "done later, open then");
        assert_eq!(status_at(&task, 5_000, 6_000), Some("done"));
        task.completed_at = None;
        task.status = "dismissed".into();
        assert_eq!(status_at(&task, 7_000, 6_000), Some("open"), "dismissed later, open then");
        assert_eq!(status_at(&task, 7_000, 8_000), None, "gone once dismissed");
    }
}
