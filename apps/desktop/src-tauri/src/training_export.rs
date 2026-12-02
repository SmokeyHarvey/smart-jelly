//! A one-time export of what the app already stored, as training examples
//! for on-device models (part two).
//!
//! **Staging builds only**, like `answers.rs`, and written to a folder on
//! this Mac (`<data dir>/training-export/`). Nothing is sent anywhere.
//!
//! Training needs the exact prompt a model saw beside its exact answer;
//! the app kept processed results instead. So each example's prompt is
//! rebuilt with the app's own builder (same function, same system
//! prompt), and paired with the stored result in the purpose's JSON shape.
//! What cannot be rebuilt as it was is skipped, never approximated, and
//! counted in `export-summary.json`.
//!
//! A rebuilt prompt can still differ from what was sent (an input pruned
//! since, a run cut differently by the queue), so every example carries
//! `verified`: `true` when "What left your Mac" still holds the request
//! and it matches byte for byte, `false` when the ledger holds requests
//! for that purpose and time but none matches, `null` when the ledger no
//! longer reaches back that far (it keeps 7 days). The summary gives the
//! match rate per purpose, so the reader of the export can judge the
//! unverifiable rows by the verifiable ones.
//!
//! One file per purpose, one JSON object per line:
//! `{purpose, at_ms, system_sha, user_prompt, response_json, source_ids, feedback, verified}`.

use std::collections::{BTreeMap, HashMap};
use std::io::Write;

use crate::storage::Storage;

/// The ledger's text requests, by purpose, for matching rebuilt prompts.
pub(crate) struct Ledger {
    pub(crate) since: i64,
    pub(crate) rows: HashMap<String, Vec<(i64, i64, String)>>,
}

impl Ledger {
    pub(crate) fn load(storage: &Storage) -> Self {
        let since = crate::jobs::now_ms() as i64 - crate::egress::KEEP_MS;
        let mut rows: HashMap<String, Vec<(i64, i64, String)>> = HashMap::new();
        for (purpose, at, chars, body) in storage.egress_rows_since(since) {
            rows.entry(purpose).or_default().push((at, chars, body));
        }
        Ledger { since, rows }
    }

    /// Whether the ledger shows this exact request, sent within `window`
    /// of `near_ms`. `None` when the ledger cannot say: too old, or no
    /// request for the purpose in that window at all.
    pub(crate) fn check(&self, purpose: &str, system: &str, user: &str, near_ms: i64, window: (i64, i64)) -> Option<bool> {
        if near_ms < self.since {
            return None;
        }
        let sent = crate::egress::render_simple(system, user);
        let sent_chars = sent.chars().count() as i64;
        let candidates: Vec<&(i64, i64, String)> = self
            .rows
            .get(purpose)?
            .iter()
            .filter(|(at, _, _)| *at >= near_ms - window.0 && *at <= near_ms + window.1)
            .collect();
        if candidates.is_empty() {
            return None;
        }
        Some(candidates.iter().any(|(_, chars, body)| {
            // A long body is kept cut, with a note of how much was left
            // out: compare what was kept, and the full length.
            let shown: String = if body.ends_with(" more characters not shown]") {
                body.chars().take(crate::egress::BODY_MAX_CHARS).collect()
            } else {
                body.clone()
            };
            *chars == sent_chars && sent.starts_with(&shown)
        }))
    }
}

impl Ledger {
    /// Like `check`, on the user message alone: whether a request with
    /// exactly this user message went out near `near_ms`, whatever the
    /// instructions were then. For rebuilt requests that are always sent
    /// with today's instructions (`replay_export`).
    pub(crate) fn check_user(&self, purpose: &str, user: &str, near_ms: i64, window: (i64, i64)) -> Option<bool> {
        if near_ms < self.since {
            return None;
        }
        let candidates: Vec<&(i64, i64, String)> = self
            .rows
            .get(purpose)?
            .iter()
            .filter(|(at, _, _)| *at >= near_ms - window.0 && *at <= near_ms + window.1)
            .collect();
        if candidates.is_empty() {
            return None;
        }
        Some(candidates.iter().any(|(_, _, body)| {
            let Some((_, sent)) = body.split_once("\n\nUSER: ") else { return false };
            // A long body is kept cut: "<kept>…\n\n[N more characters not shown]".
            match sent.rsplit_once("…\n\n[") {
                Some((kept, tail)) if tail.ends_with(" more characters not shown]") => user.starts_with(kept),
                _ => sent == user,
            }
        }))
    }
}

/// Banking must never be read (`guard::is_banking_event`); anything read
/// before that was enforced stays out of training data too. Checked line by
/// line, so a page URL or a banking window anywhere in a prompt counts.
pub(crate) fn touches_banking(text: &str) -> bool {
    text.lines().any(|l| crate::guard::is_never_read_event(Some(l), l.trim_start().trim_start_matches("windows: ").trim_start_matches("pages: ")))
}

#[derive(Default, serde::Serialize)]
struct PurposeCount {
    written: usize,
    verified: usize,
    mismatched: usize,
    unverifiable: usize,
    skipped: BTreeMap<String, usize>,
}

impl PurposeCount {
    fn tally(&mut self, v: Option<bool>) {
        self.written += 1;
        match v {
            Some(true) => self.verified += 1,
            Some(false) => self.mismatched += 1,
            None => self.unverifiable += 1,
        }
    }
}

/// What the export wrote, for the Privacy screen and the summary file.
#[derive(serde::Serialize)]
pub struct ExportSummary {
    pub folder: String,
    pub files: Vec<String>,
    pub examples: usize,
}

fn line(
    purpose: &str,
    at_ms: i64,
    system: &str,
    user: &str,
    response: serde_json::Value,
    source_ids: Vec<String>,
    feedback: serde_json::Value,
    verified: Option<bool>,
    answered_under: Option<String>,
) -> serde_json::Value {
    serde_json::json!({
        "purpose": purpose,
        "at_ms": at_ms,
        "system_sha": crate::answers::sha(system),
        // The instructions that produced `response_json`, which can be
        // older than the prompt rebuilt here: today's sha when the ledger
        // shows the request went out with today's instructions, null when
        // that is unknown (2026-10-05: session titles changed
        // format on 11-12 Sep, and pairing today's prompt with an older
        // answer made an adapter worse).
        "answer_system_sha": answered_under,
        "user_prompt": user,
        "response_json": response,
        "source_ids": source_ids,
        "feedback": feedback,
        "verified": verified,
    })
}

fn write_lines(path: &std::path::Path, lines: &[serde_json::Value]) -> Result<(), String> {
    let mut f = std::fs::File::create(path).map_err(|e| format!("{}: {e}", path.display()))?;
    for l in lines {
        writeln!(f, "{l}").map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// Runs the export. Staging builds only.
pub fn export(storage: &Storage) -> Result<ExportSummary, String> {
    if !crate::answers::enabled() {
        return Err("the training export exists in the staging build only".into());
    }
    let dir = crate::app_paths::db_dir().join("training-export");
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let ledger = Ledger::load(storage);
    let mut counts: BTreeMap<String, PurposeCount> = BTreeMap::new();
    let mut files = Vec::new();
    let mut total = 0usize;

    // ---- session titles: the session's content sample, as the title
    // pass joins it, and the title it kept.
    {
        let system = &*crate::prompts::plain(crate::deliberation::SESSION_TITLE_INSTRUCTIONS);
        let c = counts.entry("session_title".into()).or_default();
        let mut lines = Vec::new();
        for (s, _) in storage.closed_sessions_for_export() {
            let skip = |c: &mut PurposeCount, why: &str| *c.skipped.entry(why.into()).or_default() += 1;
            if s.kind == "voice" || s.source_app == "Jelly Voice" {
                skip(c, "voice (titled from the conversation, not a sample)");
                continue;
            }
            if s.title.trim().is_empty() || s.title == format!("{} session", s.source_app) {
                skip(c, "fallback title (no model answer kept)");
                continue;
            }
            let sample = storage.get_session_content_sample(s.started_at, s.ended_at);
            if sample.is_empty() {
                skip(c, "no content left to rebuild the sample");
                continue;
            }
            let user = crate::scrub::for_model(&sample.join("\n---\n"));
            if touches_banking(&user) || touches_banking(&s.title) {
                skip(c, "banking (never to be read)");
                continue;
            }
            // Titled as the session closes.
            let v = ledger.check("session_title", system, &user, s.ended_at, (60_000, 30 * 60_000));
            c.tally(v);
            // A byte-for-byte ledger match includes the instructions'
            // length, so the title came from today's instructions.
            let under = (v == Some(true)).then(|| crate::answers::sha(system));
            lines.push(line("session_title", s.ended_at, system, &user, serde_json::json!(s.title), vec![s.id.clone()], serde_json::Value::Null, v, under));
        }
        write_lines(&dir.join("session_title.jsonl"), &lines)?;
        total += lines.len();
        files.push("session_title.jsonl".to_string());
    }

    // ---- episodes: the prompts exactly as sent, from the ledger, paired
    // with the episodes written from them (`episodes::recover_from_sent`).
    // Older runs are not exported: their run boundaries cannot be rebuilt
    // (none of the rebuilt runs the ledger could check matched).
    {
        let system = &*crate::prompts::plain(crate::deliberation::EPISODE_INSTRUCTIONS);
        // Each sent request's instructions, as the ledger recorded them:
        // their length, which is all it keeps of them.
        let mut sent_with: HashMap<String, bool> = HashMap::new();
        let today = format!("[Jelly's own instructions to the model: {} characters", system.chars().count());
        let sent: Vec<(i64, String)> = ledger
            .rows
            .get("episode")
            .map(|rows| {
                rows.iter()
                    .filter(|(_, _, body)| !body.ends_with(" more characters not shown]"))
                    .filter_map(|(at, _, body)| {
                        let (head, user) = body.split_once("\n\nUSER: ")?;
                        sent_with.insert(user.to_string(), head.starts_with(&today));
                        Some((*at, user.to_string()))
                    })
                    .collect()
            })
            .unwrap_or_default();
        let (runs, skipped) = crate::episodes::recover_from_sent(storage, &sent);
        let c = counts.entry("episode".into()).or_default();
        for (k, n) in skipped {
            *c.skipped.entry(k.into()).or_default() += n;
        }
        let mut lines = Vec::new();
        for r in runs {
            if touches_banking(&r.user_prompt) || touches_banking(&r.response.to_string()) {
                *c.skipped.entry("banking (never to be read)".into()).or_default() += 1;
                continue;
            }
            // The ledger's own copy: exact by construction.
            c.tally(Some(true));
            let under = (sent_with.get(&r.user_prompt) == Some(&true)).then(|| crate::answers::sha(system));
            lines.push(line("episode", r.at_ms, system, &r.user_prompt, r.response, r.session_ids, serde_json::Value::Null, Some(true), under));
        }
        write_lines(&dir.join("episode.jsonl"), &lines)?;
        total += lines.len();
        files.push("episode.jsonl".to_string());
    }

    // ---- the training examples the app already kept: exact inputs and
    // outputs, written as they are.
    {
        let rows = storage.rows_as_json("SELECT * FROM training_examples ORDER BY id");
        counts.entry("training_examples".into()).or_default().written = rows.len();
        write_lines(&dir.join("training_examples.jsonl"), &rows)?;
        total += rows.len();
        files.push("training_examples.jsonl".to_string());
    }

    // ---- the reader's own verdicts on tasks: labels without prompts.
    // The thread the extraction model saw cannot be rebuilt exactly (the
    // window and the dedup at the time were not kept), so these are not
    // examples; they are what the reader did with each task, for grading
    // and for joining to captured answers later.
    {
        let tasks = storage.rows_as_json(
            "SELECT id, description, source_app_name, source_session_id, source_snippet, source_window_title, status, origin,
                    reasoning, confidence, created_at, completed_at, dismissal_classification, dismissal_reasoning
             FROM tasks ORDER BY created_at",
        );
        let signals = storage.rows_as_json("SELECT task_id, kind, confirmed, reviewed, created_at FROM review_signals");
        let mut by_task: HashMap<String, Vec<serde_json::Value>> = HashMap::new();
        for s in signals {
            if let Some(t) = s["task_id"].as_str() {
                by_task.entry(t.to_string()).or_default().push(s);
            }
        }
        let lines: Vec<serde_json::Value> = tasks
            .into_iter()
            .map(|t| {
                let id = t["id"].as_str().unwrap_or_default().to_string();
                serde_json::json!({
                    "purpose": "extraction",
                    "task": t,
                    "feedback": {
                        "status": t["status"], "completed_at": t["completed_at"],
                        "dismissal_classification": t["dismissal_classification"],
                        "dismissal_reasoning": t["dismissal_reasoning"],
                        "review_signals": by_task.remove(&id).unwrap_or_default(),
                    },
                })
            })
            .collect();
        counts.entry("extraction (labels only)".into()).or_default().written = lines.len();
        write_lines(&dir.join("extraction.labels.jsonl"), &lines)?;
        files.push("extraction.labels.jsonl".to_string());
    }

    let summary = serde_json::json!({
        "exported_at_ms": crate::jobs::now_ms(),
        "ledger_reaches_back_to_ms": ledger.since,
        "purposes": counts,
        "not_exported": {
            "episode (older than the ledger)": "Live runs were cut wherever the episode job happened to wake, and those cut points were not stored; a rebuild by the same gap rules matched none of the runs the ledger could check, so only runs whose exact prompt is still in the ledger are exported.",
            "world": "The prompt carries the KNOWN ENTITIES as they stood before each digest, and only the merged result was kept, so neither side can be rebuilt as it was.",
            "fact_canonical": "The value groups the model returned are not stored separately from the facts they rewrote.",
            "extraction": "Exported as labels only (extraction.labels.jsonl): the thread window and the deduplication at the time were not kept.",
        },
        "answer_system_sha": "The instructions that produced each stored answer. Today's system_sha when the ledger shows the request went out with instructions of today's length (it keeps their length, not their text); null when unknown -- older than the ledger, or sent with different instructions. Train only on rows where it equals system_sha.",
        "how_to_read": "verified=true: the ledger holds this exact request. false: the ledger holds requests for this purpose and time, none matching. null: older than the ledger's 7 days. Judge the null rows by the verified rate of the same purpose.",
    });
    std::fs::write(dir.join("export-summary.json"), serde_json::to_string_pretty(&summary).unwrap()).map_err(|e| e.to_string())?;
    files.push("export-summary.json".to_string());
    Ok(ExportSummary { folder: dir.display().to_string(), files, examples: total })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Runs the export on a COPY of this build's database and prints the
    /// summary. `JELLY_ENV=staging cargo test --lib db_training_export -- --ignored --nocapture`
    /// (macOS asks once for the Keychain, to open the copy).
    #[test]
    #[ignore]
    fn db_training_export() {
        let Some(storage) = Storage::open_copy_for_tests() else {
            eprintln!("skipping: no database for this build");
            return;
        };
        match export(&storage) {
            Ok(s) => {
                eprintln!("exported {} examples to {}", s.examples, s.folder);
                let summary = std::fs::read_to_string(std::path::Path::new(&s.folder).join("export-summary.json")).unwrap_or_default();
                eprintln!("{summary}");
            }
            Err(e) => eprintln!("export failed: {e}"),
        }
    }

    /// Where rebuilt session-title prompts first differ from what the
    /// ledger shows was sent: `JELLY_ENV=staging cargo test --lib db_export_diff -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn db_export_diff() {
        let Some(storage) = Storage::open_copy_for_tests() else { return };
        let ledger = Ledger::load(&storage);
        let show = |purpose: &str, system: &str, user: &str, at: i64, window: (i64, i64)| {
            let sent = crate::egress::render_simple(system, user);
            let Some(rows) = ledger.rows.get(purpose) else { return };
            let near: Vec<&(i64, i64, String)> = rows.iter().filter(|(t, _, _)| *t >= at - window.0 && *t <= at + window.1).collect();
            if near.is_empty() || near.iter().any(|(_, c, b)| *c == sent.chars().count() as i64 && sent.starts_with(b.as_str())) {
                return;
            }
            // The closest by shared prefix.
            let best = near.iter().max_by_key(|(_, _, b)| b.chars().zip(sent.chars()).take_while(|(x, y)| x == y).count()).unwrap();
            let common = best.2.chars().zip(sent.chars()).take_while(|(x, y)| x == y).count();
            let ctx = |t: &str| t.chars().skip(common.saturating_sub(80)).take(220).collect::<String>().replace('\n', "\\n");
            eprintln!("\n[{purpose}] at {at}: same for {common} chars (sent {} / rebuilt {})\n  SENT:    {}\n  REBUILT: {}", best.1, sent.chars().count(), ctx(&best.2), ctx(&sent));
        };
        let mut n = 0;
        for (s, _) in storage.closed_sessions_for_export().into_iter().rev() {
            if n >= 3 || s.ended_at < ledger.since || s.kind == "voice" || s.title == format!("{} session", s.source_app) {
                continue;
            }
            let sample = storage.get_session_content_sample(s.started_at, s.ended_at);
            if sample.is_empty() {
                continue;
            }
            let user = crate::scrub::for_model(&sample.join("\n---\n"));
            let sent = crate::egress::render_simple(crate::deliberation::SESSION_TITLE_INSTRUCTIONS, &user);
            if ledger.check("session_title", crate::deliberation::SESSION_TITLE_INSTRUCTIONS, &user, s.ended_at, (60_000, 30 * 60_000)) == Some(false) {
                n += 1;
                show("session_title", crate::deliberation::SESSION_TITLE_INSTRUCTIONS, &user, s.ended_at, (60_000, 30 * 60_000));
                let _ = sent;
            }
        }
    }

    #[test]
    fn a_replayed_user_message_is_checked_whatever_the_instructions_were() {
        let now = crate::jobs::now_ms() as i64;
        let body = crate::egress::render_simple("OLDER INSTRUCTIONS", "CONTEXT: hello");
        let long = format!("{}…\n\n[40 more characters not shown]", crate::egress::render_simple("X", "CONTEXT: a long one"));
        let mut rows = HashMap::new();
        rows.insert("extraction".to_string(), vec![(now, 0, body), (now, 0, long)]);
        let ledger = Ledger { since: now - crate::egress::KEEP_MS, rows };
        assert_eq!(ledger.check_user("extraction", "CONTEXT: hello", now, (0, 60_000)), Some(true));
        assert_eq!(ledger.check_user("extraction", "CONTEXT: a long one, and the rest", now, (0, 60_000)), Some(true), "a cut body matches what it kept");
        assert_eq!(ledger.check_user("extraction", "CONTEXT: bye", now, (0, 60_000)), Some(false));
    }

    #[test]
    fn a_rebuilt_prompt_is_checked_against_the_ledger_exactly() {
        let system = "SYSTEM PROMPT";
        let user = "MOMENT 0\n  app: Figma\n";
        let now = crate::jobs::now_ms() as i64;
        let body = crate::egress::render_simple(system, user);
        let mut rows = HashMap::new();
        rows.insert("episode".to_string(), vec![(now, body.chars().count() as i64, body.clone())]);
        let ledger = Ledger { since: now - crate::egress::KEEP_MS, rows };
        assert_eq!(ledger.check("episode", system, user, now, (60_000, 60_000)), Some(true));
        assert_eq!(ledger.check("episode", system, "MOMENT 0\n  app: Arc\n", now, (60_000, 60_000)), Some(false));
        // Older than the ledger: it cannot say.
        assert_eq!(ledger.check("episode", system, user, now - crate::egress::KEEP_MS - 1, (60_000, 60_000)), None);
        // No request for the purpose near that time: it cannot say either.
        assert_eq!(ledger.check("session_title", system, user, now, (60_000, 60_000)), None);
    }
}
