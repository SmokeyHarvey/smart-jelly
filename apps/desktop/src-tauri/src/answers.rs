//! The cloud's own answers, kept on this Mac to train on-device models.
//!
//! **Staging builds only.** `enabled()` reads the build channel compiled
//! into the binary (`storage::build_env`), never a setting, so a
//! production build cannot keep answers however it is configured.
//!
//! Every chat call the app makes to a cloud model (`openai.rs`, the
//! meeting assist's stream) notes here what it sent and what came back:
//! the purpose, both model names, a hash of the system prompt, the exact
//! user message as sent (after scrubbing -- the same text the "What left
//! your Mac" ledger shows), the exact answer, token counts and time.
//! Embeddings are not kept: there is no text answer to learn from.
//!
//! Like the ledger, notes go to a buffer that the job tick writes to the
//! encrypted database (`flush`), so a model call never waits on the
//! database lock. Nothing here is ever sent anywhere: training reads the
//! table from a copy of the database on this Mac.

use std::sync::{Mutex, OnceLock};

/// Whether this build keeps answers at all: staging only.
pub fn enabled() -> bool {
    crate::storage::build_env() == Some("staging")
}

#[derive(Debug, Clone, Default)]
pub struct Answer {
    pub purpose: String,
    pub at_ms: i64,
    pub model_asked: String,
    pub model_answered: String,
    pub system_sha: String,
    pub user_prompt: String,
    pub response: String,
    pub prompt_tokens: i64,
    pub cached_tokens: i64,
    pub completion_tokens: i64,
    pub reasoning_tokens: i64,
    pub latency_ms: i64,
    /// The answer was usable as returned: valid JSON when JSON was asked
    /// for, otherwise not empty. Each purpose's own parser runs later and
    /// elsewhere; this is the check every purpose shares.
    pub ok: bool,
    /// Ask Jelly's loop only: the exact message
    /// list after the system prompt -- question, tool calls with their ids
    /// and arguments, tool results -- as JSON, so nothing has to be parsed
    /// back out of `user_prompt`'s rendering.
    pub messages_json: Option<String>,
    /// sha256 of the tool schemas offered, which feature switches change.
    pub tools_sha: Option<String>,
}

fn buffer() -> &'static Mutex<Vec<Answer>> {
    static B: OnceLock<Mutex<Vec<Answer>>> = OnceLock::new();
    B.get_or_init(|| Mutex::new(Vec::new()))
}

/// sha256 of a system prompt, hex: tells two versions of a purpose's
/// instructions apart without storing the text.
pub fn sha(text: &str) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(text.as_bytes()).iter().map(|b| format!("{b:02x}")).collect()
}

/// Whether an answer is usable as returned, as `Answer::ok` defines it.
pub fn usable(response: &str, json: bool) -> bool {
    let t = response.trim();
    if t.is_empty() {
        return false;
    }
    !json || serde_json::from_str::<serde_json::Value>(t).is_ok()
}

/// Keeps one answer, when this build keeps answers.
pub fn note(a: Answer) {
    if !enabled() {
        return;
    }
    buffer().lock().unwrap().push(a);
}

/// Writes what was noted to the database, and trims what is kept to the
/// retention limits. Called from the job tick, beside the ledger's flush.
pub fn flush(storage: &crate::storage::Storage) {
    if !enabled() {
        return;
    }
    let pending: Vec<Answer> = std::mem::take(&mut *buffer().lock().unwrap());
    if pending.is_empty() {
        return;
    }
    storage.insert_model_answers(&pending);
    storage.prune_model_answers(crate::jobs::now_ms() - KEEP_MS, KEEP_PER_PURPOSE);
}

/// Kept for at most this long, and at most this many per purpose,
/// whichever leaves fewer: enough to train on, never an archive.
pub const KEEP_MS: i64 = 90 * 86_400_000;
pub const KEEP_PER_PURPOSE: i64 = 2_000;

#[cfg(test)]
mod tests {
    use super::*;

    /// What the staging app has kept so far, read from a copy of its
    /// database: `JELLY_ENV=staging cargo test --lib db_model_answers -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn db_model_answers() {
        let Some(storage) = crate::storage::Storage::open_copy_for_tests() else { return };
        for row in storage.rows_as_json("SELECT purpose, COUNT(*) AS n, SUM(ok) AS ok, MAX(at_ms) AS latest, MIN(length(user_prompt)) AS shortest_prompt FROM model_answers GROUP BY purpose ORDER BY n DESC") {
            eprintln!("{row}");
        }
    }

    #[test]
    fn usable_means_json_when_json_was_asked() {
        assert!(usable("{\"a\":1}", true));
        assert!(!usable("{\"a\":", true));
        assert!(!usable("  ", false));
        assert!(usable("Debugging the wallet tests", false));
    }

    #[test]
    fn kept_answers_are_trimmed_by_age_and_by_count_per_purpose() {
        let storage = crate::storage::Storage::in_memory_for_tests();
        let a = |purpose: &str, at_ms: i64| Answer {
            purpose: purpose.into(), at_ms, model_asked: "m".into(), model_answered: "m".into(), system_sha: sha("s"),
            user_prompt: "u".into(), response: "r".into(), prompt_tokens: 1, cached_tokens: 0, completion_tokens: 1,
            reasoning_tokens: 0, latency_ms: 5, ok: true, ..Default::default()
        };
        let rows: Vec<Answer> = (0..5).map(|i| a("episode", 1_000 + i)).chain([a("world", 10), a("world", 2_000)]).collect();
        storage.insert_model_answers(&rows);
        assert_eq!(storage.count_model_answers(), 7);
        // Older than 500 goes; then at most 3 per purpose, the newest kept.
        storage.prune_model_answers(500, 3);
        assert_eq!(storage.count_model_answers(), 4, "3 newest episodes + the recent world answer");
        assert_eq!(storage.clear_model_answers(), 4);
    }

    /// The insert keeps Ask Jelly's exchange and tools hash, one row per
    /// answer.
    #[test]
    fn an_ask_answer_is_kept_once_with_its_exchange() {
        let storage = crate::storage::Storage::in_memory_for_tests();
        let exchange = serde_json::json!([
            {"role": "user", "content": "QUESTION: when is the call with Sinead?"},
            {"role": "assistant", "content": null, "tool_calls": [{"id": "c1", "type": "function", "function": {"name": "search_memory", "arguments": "{\"q\":\"Sinead\"}"}}]},
            {"role": "tool", "tool_call_id": "c1", "content": "Accepted: Sinead Bhatt @ Fri Oct 16, 2026 3:30pm"},
        ]);
        storage.insert_model_answers(&[Answer {
            purpose: "ask".into(), at_ms: 1_000, model_asked: "m".into(), model_answered: "m".into(), system_sha: sha("s"),
            user_prompt: "u".into(), response: "Today at 3:30 PM.".into(), ok: true,
            messages_json: serde_json::to_string(&exchange).ok(), tools_sha: Some(sha("[]")),
            ..Default::default()
        }]);
        let rows = storage.rows_as_json("SELECT purpose, messages_json, tools_sha FROM model_answers");
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["purpose"], "ask");
        let kept: serde_json::Value = serde_json::from_str(rows[0]["messages_json"].as_str().unwrap()).unwrap();
        assert_eq!(kept, exchange);
        assert_eq!(rows[0]["tools_sha"], sha("[]"));
    }

    #[test]
    fn a_system_prompt_hashes_the_same_every_time() {
        assert_eq!(sha("abc"), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
        assert_ne!(sha("abc"), sha("abd"));
    }
}
