//! The OpenAI Batch API: the same calls at half price, within 24 hours.
//!
//! Almost nothing this app does is interactive. Extraction, resolution,
//! world digests, fact attribution and mail triage all run from the job
//! queue already, and mail is deliberately staggered by twenty seconds
//! before it is even attempted. Work shaped like that is exactly what the
//! Batch API is for: a flat 50% discount in exchange for a completion
//! window measured in hours rather than seconds.
//!
//! **What this module is not.** It is not a second way to call the model.
//! Submitting is deliberately separated from collecting, because a batch
//! submitted twice is paid for twice, and the failure that produces that
//! is a retry loop believing its work was lost. Every submission records
//! its provider id before anything else happens, so a crash between
//! submitting and recording cannot silently duplicate spend.
//!
//! Shape of the exchange, from OpenAI's documented flow:
//!   1. upload a JSONL file of requests   (`POST /v1/files`, purpose=batch)
//!   2. create the batch                  (`POST /v1/batches`)
//!   3. poll until it finishes            (`GET /v1/batches/{id}`)
//!   4. download the results              (`GET /v1/files/{id}/content`)
//!
//! Each line of the JSONL carries a `custom_id` that is ours, not theirs.
//! That id is how a result finds its way back to the job that asked for
//! it, so it has to survive the round trip unchanged and has to be unique
//! within a batch -- both are asserted in the tests.

use crate::deliberation::DeliberationError;

/// One request destined for a batch.
///
/// `custom_id` is the caller's handle on the answer. Everything else
/// mirrors what a synchronous call would have sent, so a request cannot
/// mean one thing in batch and another live.
#[derive(Debug, Clone)]
pub struct BatchRequest {
    pub custom_id: String,
    pub system: String,
    pub prompt: String,
    pub json_mode: bool,
    /// Same routing hint as the synchronous path, for the same reason:
    /// requests sharing a system prompt share a cache prefix.
    pub purpose: String,
}

/// One answer coming back.
#[derive(Debug, Clone, PartialEq)]
pub struct BatchResult {
    pub custom_id: String,
    /// `Ok(content)` or `Err(reason)` -- a batch completes as a whole even
    /// when individual lines fail, so a per-line error is normal and must
    /// not be mistaken for the batch having failed.
    pub outcome: Result<String, String>,
}

/// Builds the JSONL body for `POST /v1/files`.
///
/// One JSON object per line, no trailing newline required but harmless.
/// The `body` is exactly the chat-completions payload the synchronous path
/// would send, which is what keeps batch and live behaviour identical.
pub fn build_jsonl(model: &str, requests: &[BatchRequest]) -> String {
    requests
        .iter()
        .map(|r| {
            let mut body = serde_json::json!({
                "model": model,
                "messages": [
                    { "role": "system", "content": r.system },
                    { "role": "user", "content": r.prompt },
                ],
                "prompt_cache_key": r.purpose,
            });
            if r.json_mode {
                body["response_format"] = serde_json::json!({ "type": "json_object" });
            }
            serde_json::json!({
                "custom_id": r.custom_id,
                "method": "POST",
                "url": "/v1/chat/completions",
                "body": body,
            })
            .to_string()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Parses the JSONL that comes back from a completed batch.
///
/// Tolerant by design: a malformed line is skipped rather than failing the
/// whole collection, because the alternative is discarding hundreds of
/// good answers over one bad one. A line that parses but carries an error
/// becomes `Err` for that `custom_id` -- visible, attributable, and not
/// confused with a line that never arrived.
pub fn parse_results(body: &str) -> Vec<BatchResult> {
    body.lines()
        .filter(|l| !l.trim().is_empty())
        .filter_map(|line| {
            let v: serde_json::Value = serde_json::from_str(line).ok()?;
            let custom_id = v.get("custom_id")?.as_str()?.to_string();

            // A per-line error from the provider.
            if let Some(err) = v.get("error").and_then(|e| {
                if e.is_null() {
                    None
                } else {
                    Some(e.get("message").and_then(|m| m.as_str()).unwrap_or("batch line failed").to_string())
                }
            }) {
                return Some(BatchResult { custom_id, outcome: Err(err) });
            }

            let status = v
                .get("response")
                .and_then(|r| r.get("status_code"))
                .and_then(|s| s.as_i64())
                .unwrap_or(0);
            if status != 200 {
                return Some(BatchResult {
                    custom_id,
                    outcome: Err(format!("batch line returned HTTP {status}")),
                });
            }

            let content = v
                .get("response")
                .and_then(|r| r.get("body"))
                .and_then(|b| b.get("choices"))
                .and_then(|c| c.get(0))
                .and_then(|c| c.get("message"))
                .and_then(|m| m.get("content"))
                .and_then(|c| c.as_str())
                .map(str::to_string);

            Some(match content {
                Some(c) => BatchResult { custom_id, outcome: Ok(c) },
                None => BatchResult { custom_id, outcome: Err("batch line had no content".to_string()) },
            })
        })
        .collect()
}

/// Where a batch is in its life, as the provider reports it.
///
/// `Failed`, `Expired` and `Cancelled` are terminal and distinct from
/// `Completed`: work has to be re-queued for those, and must NOT be for a
/// completed batch that simply contained some failed lines.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BatchState {
    InProgress,
    Completed,
    Terminal,
}

pub fn classify_state(status: &str) -> BatchState {
    match status {
        "completed" => BatchState::Completed,
        "failed" | "expired" | "cancelled" | "cancelling" => BatchState::Terminal,
        _ => BatchState::InProgress,
    }
}

/// Reads the output file id from a batch object, if it has one yet.
pub fn output_file_id(batch: &serde_json::Value) -> Option<String> {
    batch.get("output_file_id").and_then(|v| v.as_str()).map(str::to_string)
}

/// The upper bound on one submission.
///
/// OpenAI's documented ceiling is far higher, but a smaller batch fails
/// smaller: a rejected file wastes one slice rather than a day of queued
/// work, and the progress is visible rather than binary.
pub const MAX_REQUESTS_PER_BATCH: usize = 200;

pub fn split_into_batches(requests: Vec<BatchRequest>) -> Vec<Vec<BatchRequest>> {
    requests
        .chunks(MAX_REQUESTS_PER_BATCH)
        .map(<[BatchRequest]>::to_vec)
        .collect()
}

/// Guards against the one mistake that costs real money: two identical
/// `custom_id`s in one file mean one answer is silently dropped, and the
/// job behind it waits forever for a reply that was overwritten.
pub fn duplicate_custom_ids(requests: &[BatchRequest]) -> Vec<String> {
    let mut seen = std::collections::HashSet::new();
    let mut dupes = Vec::new();
    for r in requests {
        if !seen.insert(r.custom_id.as_str()) {
            dupes.push(r.custom_id.clone());
        }
    }
    dupes
}

/// Uploads a JSONL body and creates the batch, returning the provider's
/// batch id.
///
/// The two calls are deliberately one function: a file uploaded without a
/// batch created is orphaned spend-in-waiting, and there is no caller who
/// wants one without the other.
pub fn submit(model: &str, requests: &[BatchRequest]) -> Result<String, DeliberationError> {
    if requests.is_empty() {
        return Err(DeliberationError("refusing to submit an empty batch".into()));
    }
    let dupes = duplicate_custom_ids(requests);
    if !dupes.is_empty() {
        // Refusing here rather than deduplicating: a duplicate id means the
        // caller's bookkeeping is wrong, and silently dropping one of them
        // strands a job waiting for an answer that will never arrive.
        return Err(DeliberationError(format!("duplicate custom_id(s) in batch: {dupes:?}")));
    }
    let body = build_jsonl(model, requests);
    let key = crate::openai::api_key_for_batch()?;

    crate::rt::block_on(async move {
        let client = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(120))
            .build()
            .map_err(|e| DeliberationError(e.to_string()))?;

        let form = reqwest::multipart::Form::new()
            .text("purpose", "batch")
            .part(
                "file",
                reqwest::multipart::Part::text(body)
                    .file_name("batch.jsonl")
                    .mime_str("application/jsonl")
                    .map_err(|e| DeliberationError(e.to_string()))?,
            );

        let file: serde_json::Value = client
            .post("https://api.openai.com/v1/files")
            .bearer_auth(&key)
            .multipart(form)
            .send()
            .await
            .map_err(|e| DeliberationError(format!("batch file upload failed: {e}")))?
            .json()
            .await
            .map_err(|e| DeliberationError(format!("batch file upload returned no JSON: {e}")))?;

        let file_id = file
            .get("id")
            .and_then(|v| v.as_str())
            .ok_or_else(|| DeliberationError(format!("batch file upload had no id: {file}")))?;

        let created: serde_json::Value = client
            .post("https://api.openai.com/v1/batches")
            .bearer_auth(&key)
            .json(&serde_json::json!({
                "input_file_id": file_id,
                "endpoint": "/v1/chat/completions",
                "completion_window": "24h",
            }))
            .send()
            .await
            .map_err(|e| DeliberationError(format!("batch create failed: {e}")))?
            .json()
            .await
            .map_err(|e| DeliberationError(format!("batch create returned no JSON: {e}")))?;

        created
            .get("id")
            .and_then(|v| v.as_str())
            .map(str::to_string)
            .ok_or_else(|| DeliberationError(format!("batch create had no id: {created}")))
    })
}

/// Checks one batch. `Ok(None)` means still running.
pub fn collect(batch_id: &str) -> Result<Option<Vec<BatchResult>>, DeliberationError> {
    let key = crate::openai::api_key_for_batch()?;
    let id = batch_id.to_string();
    crate::rt::block_on(async move {
        let client = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(120))
            .build()
            .map_err(|e| DeliberationError(e.to_string()))?;

        let batch: serde_json::Value = client
            .get(format!("https://api.openai.com/v1/batches/{id}"))
            .bearer_auth(&key)
            .send()
            .await
            .map_err(|e| DeliberationError(format!("batch poll failed: {e}")))?
            .json()
            .await
            .map_err(|e| DeliberationError(format!("batch poll returned no JSON: {e}")))?;

        let status = batch.get("status").and_then(|v| v.as_str()).unwrap_or("");
        match classify_state(status) {
            BatchState::InProgress => Ok(None),
            BatchState::Terminal => Err(DeliberationError(format!("batch {id} ended as {status}"))),
            BatchState::Completed => {
                let Some(out) = output_file_id(&batch) else {
                    return Err(DeliberationError(format!("batch {id} completed with no output file")));
                };
                let text = client
                    .get(format!("https://api.openai.com/v1/files/{out}/content"))
                    .bearer_auth(&key)
                    .send()
                    .await
                    .map_err(|e| DeliberationError(format!("batch result download failed: {e}")))?
                    .text()
                    .await
                    .map_err(|e| DeliberationError(format!("batch result was not text: {e}")))?;
                Ok(Some(parse_results(&text)))
            }
        }
    })
}

#[allow(dead_code)]
pub fn unused(_: DeliberationError) {}

#[cfg(test)]
mod tests {
    use super::*;

    fn req(id: &str) -> BatchRequest {
        BatchRequest {
            custom_id: id.to_string(),
            system: "You classify email.".to_string(),
            prompt: "Northwind: your invoice is ready.".to_string(),
            json_mode: true,
            purpose: "classify_mail".to_string(),
        }
    }

    /// Every line must be valid JSON on its own, carry our id, and mirror
    /// what the synchronous path would have sent.
    ///
    /// The last part is the one that matters: if batch and live build
    /// different prompts, a result measured one way is not evidence about
    /// the other, and the whole point of batching is that it is the same
    /// work at half price.
    #[test]
    fn jsonl_is_one_valid_request_per_line_matching_the_live_shape() {
        let body = build_jsonl("gpt-5.6-terra", &[req("a"), req("b")]);
        let lines: Vec<&str> = body.lines().collect();
        assert_eq!(lines.len(), 2, "one line per request");

        for (line, expected_id) in lines.iter().zip(["a", "b"]) {
            let v: serde_json::Value = serde_json::from_str(line).expect("each line must parse alone");
            assert_eq!(v["custom_id"], expected_id);
            assert_eq!(v["method"], "POST");
            assert_eq!(v["url"], "/v1/chat/completions");
            assert_eq!(v["body"]["messages"][0]["role"], "system");
            assert_eq!(v["body"]["messages"][1]["role"], "user");
            assert_eq!(
                v["body"]["prompt_cache_key"], "classify_mail",
                "batch must keep the cache routing hint, or it loses the prefix discount the live path gets"
            );
            assert_eq!(v["body"]["response_format"]["type"], "json_object");
        }
    }

    #[test]
    fn json_mode_is_omitted_when_not_requested() {
        let mut r = req("a");
        r.json_mode = false;
        let v: serde_json::Value = serde_json::from_str(&build_jsonl("m", &[r])).unwrap();
        assert!(v["body"].get("response_format").is_none());
    }

    /// Results must find their way back to the right caller, and a failed
    /// line must be distinguishable from a missing one.
    #[test]
    fn results_map_back_by_custom_id_and_keep_failures_visible() {
        let body = r#"
{"custom_id":"one","response":{"status_code":200,"body":{"choices":[{"message":{"content":"{\"items\":[]}"}}]}},"error":null}
{"custom_id":"two","response":{"status_code":400,"body":{}},"error":null}
{"custom_id":"three","response":null,"error":{"message":"context length exceeded"}}
not json at all
"#;
        let got = parse_results(body);
        assert_eq!(got.len(), 3, "a malformed line is skipped, the good ones survive");

        assert_eq!(got[0].custom_id, "one");
        assert_eq!(got[0].outcome.as_deref(), Ok("{\"items\":[]}"));

        assert_eq!(got[1].custom_id, "two");
        assert!(got[1].outcome.is_err(), "a non-200 line is a failure, not an empty answer");

        assert_eq!(got[2].custom_id, "three");
        assert!(
            got[2].outcome.as_ref().unwrap_err().contains("context length"),
            "the provider's reason must survive, or the same batch fails again for the same unknown cause"
        );
    }

    /// A duplicate id silently loses an answer and strands the job behind
    /// it. Cheaper to refuse than to debug.
    #[test]
    fn duplicate_custom_ids_are_caught_before_submission() {
        assert!(duplicate_custom_ids(&[req("a"), req("b")]).is_empty());
        assert_eq!(duplicate_custom_ids(&[req("a"), req("b"), req("a")]), vec!["a".to_string()]);
    }

    /// Only "completed" yields results. The other terminal states mean the
    /// work never ran and must be re-queued -- treating them as completed
    /// would silently drop it.
    #[test]
    fn batch_states_separate_completed_from_merely_finished() {
        assert_eq!(classify_state("completed"), BatchState::Completed);
        for s in ["failed", "expired", "cancelled"] {
            assert_eq!(classify_state(s), BatchState::Terminal, "{s} must be re-queued, not harvested");
        }
        for s in ["validating", "in_progress", "finalizing"] {
            assert_eq!(classify_state(s), BatchState::InProgress, "{s} is not done yet");
        }
    }

    #[test]
    fn batches_are_split_into_bounded_slices() {
        let many: Vec<BatchRequest> = (0..450).map(|i| req(&format!("id-{i}"))).collect();
        let slices = split_into_batches(many);
        assert_eq!(slices.len(), 3);
        assert!(slices.iter().all(|s| s.len() <= MAX_REQUESTS_PER_BATCH));
        assert_eq!(slices.iter().map(Vec::len).sum::<usize>(), 450, "no request may be dropped in splitting");
    }
}
