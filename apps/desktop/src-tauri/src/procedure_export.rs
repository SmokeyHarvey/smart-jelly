//! Replay requests for procedural memory (added 2026-10-10,
//! the procedure replay request).
//!
//! **Staging builds only**, written to `<data dir>/training-export/`, and no
//! model is called. Staging had seven captured `procedure` answers, too few
//! to train or grade on; this writes the request today's code would have
//! sent at the end of each day, built by the live job's own function
//! (`procedural::material_with`) on what was stored by then, and passed
//! through `scrub::for_model` as every request is on its way out.
//!
//! One row per day, from the first day with a full 28-day window to today.
//! Each row carries what a replay needs to run `apply()`'s gates without the
//! database: the request, the sources behind every token, and the playbook
//! the request showed (plus the rejected items).
//!
//! The playbook of a past day can't always be rebuilt exactly (see
//! `procedural::as_of`), so each row says how it was made:
//! `playbook_as_of` is "empty" (before the first learning pass: really
//! empty), "exact" (nothing has changed since that day), or
//! "current-filtered" (today's items that had evidence by then, recounted
//! to that day).
//!
//! Output: `procedure.replay.jsonl` and `procedure-replay-summary.json`.

use std::collections::BTreeMap;

use serde_json::{json, Value};

use crate::storage::Storage;
use crate::training_export::touches_banking;

const DAY_MS: i64 = 86_400_000;
const WINDOW_MS: i64 = 28 * DAY_MS;

#[derive(serde::Serialize)]
pub struct ProcedureReplaySummary {
    pub folder: String,
    pub rows: usize,
    /// Lines left out because they touched banking or payments.
    pub skipped_banking: usize,
    pub matched_captured: usize,
}

/// The request without any line that touches banking or payments, and
/// the tokens those lines carried ("E12", "M3", ...).
fn without_banking(text: &str) -> (String, std::collections::BTreeSet<String>) {
    let mut kept = Vec::new();
    let mut dropped = std::collections::BTreeSet::new();
    for line in text.lines() {
        if touches_banking(line) {
            if let Some(tok) = line.split_whitespace().next().filter(|t| {
                let mut c = t.chars();
                c.next().is_some_and(|f| "EMQTIDP".contains(f)) && c.as_str().chars().all(|d| d.is_ascii_digit()) && t.len() > 1
            }) {
                dropped.insert(tok.to_string());
            } else {
                dropped.insert(format!("line:{}", kept.len()));
            }
            continue;
        }
        kept.push(line);
    }
    let mut out = kept.join("\n");
    if text.ends_with('\n') {
        out.push('\n');
    }
    (out, dropped)
}

/// The end of the local day that `ms` falls in.
fn end_of_day(ms: i64) -> i64 {
    use chrono::{Local, TimeZone};
    let d = Local.timestamp_millis_opt(ms).single().map(|t| t.date_naive()).unwrap_or_default();
    crate::tasks::at_time_ms(d + chrono::Duration::days(1), 0, 0).map(|t| t - 1).unwrap_or(ms)
}

fn sha256_hex(s: &str) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(s.as_bytes()).iter().map(|b| format!("{b:02x}")).collect()
}

/// The earliest moment anything the reflection pass reads was stored.
fn earliest_record(storage: &Storage) -> Option<i64> {
    storage.with_conn(|c| {
        c.query_row(
            "SELECT MIN(t) FROM (
                SELECT MIN(started_at) AS t FROM episodes
                UNION ALL SELECT MIN(ts_utc) FROM messages WHERE direction = 'outgoing'
                UNION ALL SELECT MIN(created_at) FROM session_turns)",
            [],
            |r| r.get::<_, Option<i64>>(0),
        )
        .ok()
        .flatten()
    })
}

pub fn export(storage: &Storage) -> Result<ProcedureReplaySummary, String> {
    if !crate::answers::enabled() {
        return Err("the replay export exists in the staging build only".into());
    }
    let dir = crate::app_paths::db_dir().join("training-export");
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let now = crate::jobs::now_ms();
    let system_sha = sha256_hex(crate::procedural::PROCEDURE_INSTRUCTIONS);
    let first_pass = crate::procedural::first_pass(storage);

    // The answers captured for this purpose, by the exact prompt sent.
    let captured_rows: Vec<(i64, i64, String)> = storage
        .rows_as_json("SELECT id, at_ms, user_prompt FROM model_answers WHERE purpose = 'procedure' ORDER BY at_ms")
        .into_iter()
        .filter_map(|r| Some((r["id"].as_i64()?, r["at_ms"].as_i64()?, r["user_prompt"].as_str()?.to_string())))
        .collect();
    let captured: BTreeMap<String, i64> = captured_rows.iter().map(|(id, _, p)| (p.clone(), *id)).collect();

    let Some(earliest) = earliest_record(storage) else {
        return Err("nothing stored yet to rebuild requests from".into());
    };
    let mut day = end_of_day(earliest + WINDOW_MS);
    let last = end_of_day(now);
    let mut lines: Vec<Value> = Vec::new();
    let mut skipped_banking = 0usize;
    let mut kinds: BTreeMap<&'static str, usize> = BTreeMap::new();

    // Every day's end, and the moment of each captured answer: the second
    // kind is a fidelity check, the rebuilt request set against the one
    // that was really sent.
    let mut moments: Vec<(i64, Option<i64>)> = Vec::new();
    while day <= last {
        moments.push((day.min(now), None));
        day += DAY_MS;
    }
    for (id, at_ms, _) in &captured_rows {
        moments.push((*at_ms, Some(*id)));
    }
    let mut fidelity: Vec<Value> = Vec::new();
    for (at, captured_moment) in moments {
        let (playbook_items, how) = crate::procedural::as_of(storage, at, first_pass);
        let m = crate::procedural::material_with(storage, at, &playbook_items);
        // Banking and payments are never read: a line that touches them is
        // left out, with the token it carried, rather than the whole day.
        let (text, dropped) = without_banking(&m.text);
        let prompt = crate::scrub::for_model(&text);
        if !dropped.is_empty() {
            skipped_banking += dropped.len();
        }
        if let Some(id) = captured_moment {
            let sent = captured_rows.iter().find(|(i, _, _)| *i == id).map(|(_, _, p)| p.as_str()).unwrap_or("");
            let same_prefix = prompt.chars().zip(sent.chars()).take_while(|(a, b)| a == b).count();
            fidelity.push(json!({
                "captured_answer_id": id, "at_ms": at, "identical": prompt == sent,
                "rebuilt_chars": prompt.chars().count(), "sent_chars": sent.chars().count(), "same_until_char": same_prefix,
            }));
        }
        let sources: serde_json::Map<String, Value> = m
            .sources
            .iter()
            .filter(|(token, s)| !dropped.contains(token.as_str()) && !touches_banking(&s.excerpt))
            .map(|(token, s)| {
                (
                    token.clone(),
                    json!({ "kind": s.kind, "id": s.id, "person_id": s.person_id, "excerpt": s.excerpt, "at_ms": s.at }),
                )
            })
            .collect();
        let by_id: BTreeMap<&str, &crate::procedural::Procedure> = playbook_items.iter().map(|p| (p.id.as_str(), p)).collect();
        let item = |p: &crate::procedural::Procedure| {
            json!({
                "id": p.id, "kind": p.kind, "scope": p.scope, "person_id": p.person_id, "title": p.title, "body": p.body,
                "steps": p.steps, "trigger": p.trigger, "origin": p.origin, "confidence": p.confidence, "status": p.status,
                "support": p.support, "against": p.against, "days_seen": p.days_seen,
            })
        };
        let playbook: serde_json::Map<String, Value> =
            m.playbook.iter().filter_map(|(token, id)| by_id.get(id.as_str()).map(|p| (token.clone(), item(p)))).collect();
        let rejected: Vec<Value> = playbook_items.iter().filter(|p| p.status == "rejected").map(|p| item(p)).collect();
        *kinds.entry(how).or_default() += 1;
        lines.push(json!({
            "purpose": "procedure",
            "moment": if captured_moment.is_some() { "captured" } else { "day" },
            "at_ms": at,
            "day": chrono::DateTime::from_timestamp_millis(at).map(|t| t.with_timezone(&chrono::Local).format("%Y-%m-%d").to_string()),
            "system_sha": system_sha,
            "user_prompt": prompt,
            "sources": sources,
            "playbook": playbook,
            "rejected": rejected,
            "playbook_as_of": how,
            "lines_left_out_banking": dropped.len(),
            "captured_answer_id": captured_moment.or_else(|| captured.get(&prompt).copied()),
        }));
    }

    let matched = lines.iter().filter(|l| !l["captured_answer_id"].is_null()).count();
    {
        use std::io::Write;
        let path = dir.join("procedure.replay.jsonl");
        let mut f = std::fs::File::create(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        for l in &lines {
            writeln!(f, "{l}").map_err(|e| e.to_string())?;
        }
    }
    let summary = json!({
        "exported_at_ms": now,
        "rows": lines.len(),
        "playbook_as_of": kinds,
        "banking_lines_left_out": skipped_banking,
        "matched_captured_answers": matched,
        "fidelity_at_captured_moments": fidelity,
        "captured_answers_for_purpose": captured.len(),
        "first_learning_pass_ms": first_pass,
        "system_sha": system_sha,
        "how_to_read": "One request per local day, at 23:59:59 (today: now), built by procedural::material_with on what was stored by then and scrubbed as sent. The window is 28 days, so rows start on the first day with a full window. playbook_as_of: 'empty' = before the first learning pass (first_learning_pass_ms, estimated as the earliest time any procedure was written or used), so the playbook really was empty; 'exact' = no procedure changed after that day; 'current-filtered' = today's procedures whose earliest evidence is by that day, counts and confidence recounted from evidence seen by then, an item rejected or retired after that day shown as live. first_seen_at is the earliest evidence, not when an item was learned, so a current-filtered row can show an item a few days before the pass that learned it. A line that touches banking or payments is left out of the request, with its token and source (lines_left_out_banking per row), so such a row is not byte-identical to what the app would have sent. Rows with moment 'captured' are rebuilt at the exact time of each captured answer and carry its captured_answer_id; fidelity_at_captured_moments says how close each rebuild is to what was really sent (it differs where the playbook of that moment can't be rebuilt, where a banking line was left out, or where the instructions changed since). Day rows carry captured_answer_id only when byte-identical.",
    });
    std::fs::write(dir.join("procedure-replay-summary.json"), serde_json::to_string_pretty(&summary).unwrap()).map_err(|e| e.to_string())?;
    Ok(ProcedureReplaySummary { folder: dir.display().to_string(), rows: lines.len(), skipped_banking, matched_captured: matched })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Runs the export on a COPY of this build's database.
    /// `JELLY_ENV=staging cargo test --lib db_procedure_replay_export -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn db_procedure_replay_export() {
        let Some(storage) = Storage::open_copy_for_tests() else { return };
        match export(&storage) {
            Ok(s) => {
                eprintln!("procedure rows {} (banking skipped {}, matched captured {}) -> {}", s.rows, s.skipped_banking, s.matched_captured, s.folder);
                eprintln!("{}", std::fs::read_to_string(std::path::Path::new(&s.folder).join("procedure-replay-summary.json")).unwrap_or_default());
            }
            Err(e) => eprintln!("procedure replay failed: {e}"),
        }
    }

    #[test]
    fn a_past_day_reads_nothing_after_it_and_an_unlearned_playbook_is_empty() {
        let s = Storage::in_memory_for_tests();
        let day = 1_791_000_000_000;
        // Nothing learned yet: the playbook of any day is empty.
        let (items, how) = crate::procedural::as_of(&s, day, None);
        assert!(items.is_empty());
        assert_eq!(how, "empty");
        // A pass after the day: still empty for that day.
        assert_eq!(crate::procedural::as_of(&s, day, Some(day + DAY_MS)).1, "empty");
        // The request for the day says so.
        let m = crate::procedural::material_with(&s, day, &items);
        assert!(m.text.contains("(empty)"));
        assert!(m.playbook.is_empty());
        assert_eq!(end_of_day(day) % 1000, 999, "the last millisecond of the day");
        // A banking line goes, with its token; the rest stays.
        let (t, gone) = without_banking("THEIR DAYS:\n    E1 09:00 20m [work] Pitch deck\n    E2 10:00 5m [admin] IDFC FIRST Bank netbanking\n");
        assert!(t.contains("E1 09:00") && !t.contains("IDFC"), "{t}");
        assert!(gone.contains("E2"));
    }
}
