//! Replays of Ask Jelly's tool loop (added 2026-10-10,).
//!
//! **Staging builds only**, written to `<data dir>/training-export/`, and no
//! model is called. Ask Jelly (purpose `ask`) is an agent loop: the model
//! may call memory and action tools for up to four rounds before it
//! answers (`openai::generate_with_tools`). The capture keeps one row per
//! answer, on the final round, whose `user_prompt` is the whole exchange
//! rendered as text (`egress::render_messages`): the question, then for
//! each round the model's tool calls as a JSON array and each tool's
//! result. This splits that text back into its parts.
//!
//! The first-round user message is taken as captured, not rebuilt: what
//! `ask_jelly_core_under` puts in it (memory hits, the open loops, the chat
//! so far) depends on the state of the moment, which can't be recovered.
//!
//! Output: `ask.replay.jsonl` (one row per captured answer),
//! `ask.system.txt` (today's instructions, once) and
//! `ask-replay-summary.json` (counts, tools called per row, and how to
//! read it).

use std::collections::BTreeMap;

use serde_json::{json, Value};

use crate::storage::Storage;
use crate::training_export::touches_banking;

fn sha256_hex(s: &str) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(s.as_bytes()).iter().map(|b| format!("{b:02x}")).collect()
}

/// One round of the loop: what the model called, and what came back.
#[derive(Debug, Default, PartialEq)]
pub struct Round {
    pub calls: Vec<Value>,
    pub results: Vec<String>,
}

/// The rendered exchange, split: the first user message, then each round.
/// `None` when the text isn't in the shape `render_messages` writes.
pub fn parse_exchange(rendered: &str) -> Option<(String, Vec<Round>)> {
    let body = rendered.strip_prefix("USER: ")?;
    const ASSISTANT: &str = "\n\nASSISTANT: [";
    const TOOL: &str = "\n\nTOOL: ";
    let Some(first) = body.find(ASSISTANT) else {
        // No tool was called: the whole thing is the question.
        return Some((body.to_string(), Vec::new()));
    };
    let user = body[..first].to_string();
    let mut rounds = Vec::new();
    let mut rest = &body[first + ASSISTANT.len() - 1..];
    loop {
        // The tool calls, as the JSON array the API returned: read exactly
        // one JSON value, wherever it ends.
        let mut it = serde_json::Deserializer::from_str(rest).into_iter::<Value>();
        let calls = match it.next() {
            Some(Ok(Value::Array(a))) => a,
            _ => return None,
        };
        rest = &rest[it.byte_offset()..];
        // One result per call, in order.
        let mut results = Vec::new();
        for i in 0..calls.len() {
            let after = rest.strip_prefix(TOOL)?;
            let end = if i + 1 < calls.len() {
                after.find(TOOL).unwrap_or(after.len())
            } else {
                after.find(ASSISTANT).unwrap_or(after.len())
            };
            results.push(after[..end].to_string());
            rest = &after[end..];
        }
        rounds.push(Round { calls, results });
        match rest.strip_prefix("\n\nASSISTANT: ") {
            Some(next) if next.starts_with('[') => rest = next,
            _ => break,
        }
    }
    Some((user, rounds))
}

/// The exchange from its JSON messages (rows captured since 2026-10-10).
fn from_messages(json: &str) -> Option<(String, Vec<Round>)> {
    let msgs: Vec<Value> = serde_json::from_str(json).ok()?;
    let mut it = msgs.into_iter();
    let user = it.next()?.get("content")?.as_str()?.to_string();
    let mut rounds: Vec<Round> = Vec::new();
    for m in it {
        match m.get("role").and_then(|r| r.as_str()) {
            Some("assistant") => rounds.push(Round { calls: m.get("tool_calls").and_then(|t| t.as_array()).cloned().unwrap_or_default(), results: Vec::new() }),
            Some("tool") => rounds.last_mut()?.results.push(m.get("content").and_then(|c| c.as_str()).unwrap_or("").to_string()),
            _ => {}
        }
    }
    Some((user, rounds))
}

/// Text without its lines that touch banking or payments, and how many.
fn without_banking(text: &str) -> (String, usize) {
    let mut n = 0;
    let kept: Vec<&str> = text
        .lines()
        .filter(|l| {
            let bank = touches_banking(l);
            n += bank as usize;
            !bank
        })
        .collect();
    (kept.join("\n"), n)
}

#[derive(serde::Serialize)]
pub struct AskReplaySummary {
    pub folder: String,
    pub rows: usize,
    pub unparsed: usize,
}

pub fn export(storage: &Storage) -> Result<AskReplaySummary, String> {
    if !crate::answers::enabled() {
        return Err("the replay export exists in the staging build only".into());
    }
    let dir = crate::app_paths::db_dir().join("training-export");
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    // Today's instructions, as `ask_with_tools` builds them now.
    let system = crate::prompts::plain(&crate::deliberation::ask_system()).into_owned();
    let system_sha = crate::answers::sha(&system);
    std::fs::write(dir.join("ask.system.txt"), &system).map_err(|e| e.to_string())?;

    let rows = storage.rows_as_json(
        "SELECT id, at_ms, model_asked, model_answered, system_sha, user_prompt, response, prompt_tokens, cached_tokens,
                completion_tokens, reasoning_tokens, latency_ms, ok, messages_json, tools_sha
         FROM model_answers WHERE purpose = 'ask' ORDER BY at_ms",
    );
    let mut lines = Vec::new();
    let mut tools_per_row: Vec<Value> = Vec::new();
    let mut tool_counts: BTreeMap<String, usize> = BTreeMap::new();
    let mut unparsed = 0;
    let mut banking_lines = 0;
    for r in &rows {
        let rendered = r["user_prompt"].as_str().unwrap_or("");
        // Rows captured since 2026-10-10 keep the exchange as JSON: exact,
        // nothing parsed. Older rows are split out of the rendering.
        let from_json = r["messages_json"].as_str().and_then(|j| from_messages(j));
        let source = if from_json.is_some() { "messages_json" } else { "rendered" };
        let Some((user, rounds)) = from_json.or_else(|| parse_exchange(rendered)) else {
            unparsed += 1;
            continue;
        };
        let (user, dropped) = without_banking(&user);
        banking_lines += dropped;
        let mut names = Vec::new();
        let exchange: Vec<Value> = rounds
            .iter()
            .enumerate()
            .map(|(i, round)| {
                let calls: Vec<Value> = round
                    .calls
                    .iter()
                    .zip(round.results.iter())
                    .map(|(c, result)| {
                        let name = c.pointer("/function/name").and_then(|n| n.as_str()).unwrap_or("").to_string();
                        // Arguments arrive as a JSON string; parsed when they parse.
                        let raw = c.pointer("/function/arguments").and_then(|a| a.as_str()).unwrap_or("");
                        let args = serde_json::from_str::<Value>(raw).unwrap_or_else(|_| json!(raw));
                        let (result, dropped) = without_banking(result);
                        banking_lines += dropped;
                        names.push(name.clone());
                        *tool_counts.entry(name.clone()).or_default() += 1;
                        json!({ "name": name, "arguments": args, "result": result })
                    })
                    .collect();
                json!({ "round": i + 1, "calls": calls })
            })
            .collect();
        let (answer, dropped) = without_banking(r["response"].as_str().unwrap_or(""));
        banking_lines += dropped;
        tools_per_row.push(json!({ "captured_answer_id": r["id"], "at_ms": r["at_ms"], "tools": names }));
        lines.push(json!({
            "purpose": "ask",
            "captured_answer_id": r["id"],
            "at_ms": r["at_ms"],
            "model_asked": r["model_asked"],
            "model_answered": r["model_answered"],
            "system_sha": r["system_sha"],
            "system_sha_matches_today": r["system_sha"].as_str() == Some(system_sha.as_str()),
            "user_message": user,
            "exchange": exchange,
            "rounds": rounds.len(),
            "source": source,
            "tools_sha": r["tools_sha"],
            "answer": answer,
            "latency_ms": r["latency_ms"],
            "tokens": { "prompt": r["prompt_tokens"], "cached": r["cached_tokens"], "completion": r["completion_tokens"], "reasoning": r["reasoning_tokens"] },
            "ok": r["ok"],
        }));
    }
    {
        use std::io::Write;
        let path = dir.join("ask.replay.jsonl");
        let mut f = std::fs::File::create(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        for l in &lines {
            writeln!(f, "{l}").map_err(|e| e.to_string())?;
        }
    }
    let summary = json!({
        "exported_at_ms": crate::jobs::now_ms(),
        "rows": lines.len(),
        "unparsed": unparsed,
        "banking_lines_left_out": banking_lines,
        "system_sha_today": system_sha,
        "system_file": "ask.system.txt",
        "tool_calls_by_name": tool_counts,
        "tools_per_row": tools_per_row,
        "how_to_read": "One row per captured Ask Jelly answer (staging model_answers, purpose 'ask'). The capture stores only the final round, but its user_prompt renders the whole exchange; this splits it back: user_message is the first user message exactly as sent (not rebuilt -- its memory hits and open loops depend on that moment), exchange lists each round's tool calls with parsed JSON arguments and the tool's result, answer is the final text. A row whose system_sha differs from system_sha_today was answered under earlier instructions; ask.system.txt is today's text (INSTRUCTIONS + self-disclosure rule + product guide + persona clause). The tool schemas offered are not stored per row; today's are memory_tools::schemas_for. Lines touching banking or payments are left out of the user message, results and answer.",
    });
    std::fs::write(dir.join("ask-replay-summary.json"), serde_json::to_string_pretty(&summary).unwrap()).map_err(|e| e.to_string())?;
    Ok(AskReplaySummary { folder: dir.display().to_string(), rows: lines.len(), unparsed })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `JELLY_ENV=staging cargo test --lib db_ask_replay_export -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn db_ask_replay_export() {
        let Some(storage) = Storage::open_copy_for_tests() else { return };
        match export(&storage) {
            Ok(s) => {
                eprintln!("ask rows {} (unparsed {}) -> {}", s.rows, s.unparsed, s.folder);
                eprintln!("{}", std::fs::read_to_string(std::path::Path::new(&s.folder).join("ask-replay-summary.json")).unwrap_or_default());
            }
            Err(e) => eprintln!("ask replay failed: {e}"),
        }
    }

    #[test]
    fn a_rendered_exchange_splits_back_into_rounds() {
        let messages = vec![
            json!({ "role": "user", "content": "NOW: Sat\n\nQUESTION: email Pranav that Monday works" }),
            json!({ "role": "assistant", "content": null, "tool_calls": [
                { "id": "c1", "type": "function", "function": { "name": "lookup_person", "arguments": "{\"name\":\"Pranav\"}" } },
                { "id": "c2", "type": "function", "function": { "name": "search_memory", "arguments": "{\"query\":\"Monday\"}" } }
            ]}),
            json!({ "role": "tool", "tool_call_id": "c1", "content": "Pranav: pranav@x.com" }),
            json!({ "role": "tool", "tool_call_id": "c2", "content": "- Can we review on Monday?" }),
            json!({ "role": "assistant", "content": null, "tool_calls": [
                { "id": "c3", "type": "function", "function": { "name": "draft_email", "arguments": "{\"to\":\"Pranav\",\"subject\":\"Monday\",\"body\":\"Monday works.\"}" } }
            ]}),
            json!({ "role": "tool", "tool_call_id": "c3", "content": "PROPOSED, NOT DONE" }),
        ];
        let rendered = crate::egress::render_messages(&messages);
        let (user, rounds) = parse_exchange(&rendered).expect("parses");
        assert!(user.ends_with("QUESTION: email Pranav that Monday works"));
        assert_eq!(rounds.len(), 2);
        assert_eq!(rounds[0].calls.len(), 2);
        assert_eq!(rounds[0].results, vec!["Pranav: pranav@x.com".to_string(), "- Can we review on Monday?".to_string()]);
        assert_eq!(rounds[1].calls[0]["function"]["name"], "draft_email");
        assert_eq!(rounds[1].results[0], "PROPOSED, NOT DONE");
        // No tools: all question.
        let plain = crate::egress::render_messages(&[json!({ "role": "user", "content": "who is Pranav?" })]);
        assert_eq!(parse_exchange(&plain), Some(("who is Pranav?".to_string(), Vec::new())));
    }
}
