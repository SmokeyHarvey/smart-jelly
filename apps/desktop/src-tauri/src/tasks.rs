//! Tasks (open-loops) engine -- detects implicit commitments in captured
//! activity, tracks them, and (via `lib.rs`'s reminder scheduler) proactively
//! surfaces the time-sensitive ones. See `commands.rs`'s CRUD surface and
//! `storage.rs`'s `tasks` table for the rest of the pipeline; this module
//! owns extraction: turning raw captured content into a candidate task.
//!
//! Deliberately Deliberation-only (`deliberation::extract_task`), with no
//! on-device Reflex tier the way `ask_jelly_core`'s Q&A routing has one --
//! `reflex.swift`'s five grounding rules are hard-won and empirically
//! validated specifically for open-ended "answer a question from context"
//! Q&A (see that file's doc comments), and its instructions are baked in
//! at compile time, not swappable per call. Reusing them for a
//! structurally different job -- classify + structured-extract, not answer
//! a question -- risks tripping behavior nobody has actually tested (see
//! `capture.rs`'s `spawn_title_generation` doc comment for the same
//! concern in a different feature). A purpose-built instruction set in
//! Deliberation (mirroring `clean_transcript`'s existing precedent) is the
//! safer choice, at the real, honest cost that task extraction requires
//! Ollama running -- there is no degraded-but-working fallback for this
//! specific capability the way there is for `ask_jelly`.
//!
//! Precision over recall throughout: extraction is scoped to a
//! configurable comms-app allow-list (`Storage::get_task_source_apps`),
//! biased toward silence (`deliberation::NO_TASK_FOUND`), and deadlines
//! are only ever parsed deterministically in Rust (`parse_deadline_label`)
//! -- never trusted from the model, which is unreliable at date
//! arithmetic.

use crate::deliberation;
use crate::guard::{GuardState, PrivacyGuard};
use crate::jobs;
use crate::notify;
use crate::storage::Storage;
use crate::vector_store::VectorStore;
use chrono::Datelike;
use std::sync::Mutex;
use tauri::{AppHandle, Emitter, Manager};

/// How often the catch-all periodic pass (for long-running sessions that
/// never close, e.g. Slack left open all day) is allowed to run --
/// extraction only needs to catch up roughly, not on every capture-loop
/// checkpoint tick, same throttling philosophy as `capture.rs`'s
/// `AUTO_PURGE_THROTTLE_MS`.
const EXTRACTION_PASS_THROTTLE_MS: i64 = 30 * 60_000;

/// Cap on events scanned per catch-all pass -- bounds both the number of
/// Deliberation calls one pass can trigger and how long the background
/// thread it runs on stays alive.
const EXTRACTION_BATCH_EVENT_LIMIT: i64 = 60;

/// Cap on joined content sent to the model per batch, mirroring
/// `commands.rs`'s `MAX_CONTEXT_CHARS_PER_SOURCE` reasoning -- bounds
/// prompt size for one unusually chatty contiguous run without starving
/// the model of the earlier, often more relevant, part of the batch.
/// Raised from an original 4000 after a real capture (a WhatsApp Web tab
/// with a long chat list sidebar) came in at 5700+ characters on its own,
/// before even accounting for `dedupe_near_identical_batch_content`
/// letting several distinct-but-related captures accumulate in one batch.
pub(crate) const MAX_BATCH_CONTENT_CHARS: usize = 9000;

const MAX_DESCRIPTION_CHARS: usize = 300;

pub struct ExtractedTask {
    pub description: String,
    pub deadline_label: Option<String>,
    pub deadline_ts: Option<i64>,
    pub confidence: String,
    pub reasoning: Option<String>,
    /// The exact CONTEXT line (`EXTRACTION_INSTRUCTIONS` rule 5/9) the
    /// model says shows the reader is a party to this task. `None` from
    /// an older response or the legacy `TASK:` block format that never
    /// asked for one -- see `source_line_names_reader`'s doc comment for
    /// how a missing citation is handled.
    pub source_line: Option<String>,
}

/// Hard cap on tasks accepted from one model response -- the prompt asks
/// for at most 5; anything past that is the model rambling, not signal.
const MAX_TASKS_PER_BATCH: usize = 5;

/// Runs one batch of captured content through Deliberation and parses
/// every task block in the result. `Ok(vec![])` is the normal "nothing
/// here" outcome (a clean `NO_TASK_FOUND`, or a malformed response); `Err`
/// is only a transport/model failure -- callers use that distinction to
/// stop a pass and hold the watermark rather than skipping content forever
/// (see `run_extraction_pass`).
fn extract_from_content(content: &str, relative_to_ts: i64) -> Result<Vec<ExtractedTask>, deliberation::DeliberationError> {
    if content.trim().is_empty() {
        return Ok(Vec::new());
    }
    let raw = deliberation::extract_task(&tail_truncate(content, MAX_BATCH_CONTENT_CHARS))?;
    Ok(parse_extraction_responses(&raw, relative_to_ts))
}

/// Whether `text` (one of the reader's own outgoing messages) explicitly
/// addresses Jelly by name -- "@jelly", case-insensitive, word-bounded so
/// "@jellyfish" or an email-ish "somebody@jellybeans.com" don't match.
/// The signal `extract_conversation_now` uses to route a window through
/// the dedicated bundling prompt instead of normal commitment extraction
/// -- see `deliberation::extract_command_task`'s doc comment for why that
/// needs to be a separate prompt, not a rule bolted onto
/// `EXTRACTION_INSTRUCTIONS`.
pub fn contains_explicit_jelly_command(text: &str) -> bool {
    let lower = text.to_lowercase();
    let needle = "@jelly";
    let mut from = 0;
    while let Some(pos) = lower[from..].find(needle) {
        let start = from + pos;
        let end = start + needle.len();
        // Boundary on BOTH sides: the char after must not extend the word
        // ("@jellyfish"), and the char before the '@' must not be part of
        // an email local part ("me@jelly", "me@jelly.com") -- only a real
        // address like "@jelly" or "hey @jelly" is a command.
        let after_ok = end >= lower.len() || !lower[end..].chars().next().is_some_and(|c| c.is_alphanumeric());
        let before_ok = start == 0 || !lower[..start].chars().next_back().is_some_and(|c| c.is_alphanumeric());
        if after_ok && before_ok {
            return true;
        }
        from = start + 1;
    }
    false
}

/// Same parsing as `extract_from_content`, routed through the dedicated
/// bundling prompt instead. Truncated to a single result in code, not
/// just asked for in prose -- the same discipline `assigned_to_reader`
/// already applies to rule 5 elsewhere in this file: a model rambling
/// past its own instruction would otherwise reintroduce the per-item
/// splitting this path exists specifically to avoid.
fn extract_command_task_from_content(content: &str, relative_to_ts: i64) -> Result<Vec<ExtractedTask>, deliberation::DeliberationError> {
    if content.trim().is_empty() {
        return Ok(Vec::new());
    }
    let raw = deliberation::extract_command_task(&tail_truncate(content, MAX_BATCH_CONTENT_CHARS))?;
    let mut tasks = parse_extraction_responses(&raw, relative_to_ts);
    tasks.truncate(1);
    Ok(tasks)
}

/// Keeps the *last* `max_chars` of `content`, cut at a line boundary. A
/// batch is chronological, so when it's over budget the newest messages
/// -- the ones most likely to hold a still-open ask -- are at the end; the
/// old head-first truncation silently dropped exactly those.
pub(crate) fn tail_truncate(content: &str, max_chars: usize) -> String {
    let total = content.chars().count();
    if total <= max_chars {
        return content.to_string();
    }
    let skip = total - max_chars;
    let tail: String = content.chars().skip(skip).collect();
    match tail.find('\n') {
        Some(nl) if nl + 1 < tail.len() => tail[nl + 1..].to_string(),
        _ => tail,
    }
}

/// Reconstructs one conversation from consecutive captures of it. Chat
/// and mail windows get re-captured on every scroll/poll tick, and each
/// capture overlaps the previous one by most of its lines -- naive
/// concatenation (the previous approach) fed the model the same messages
/// 3-4 times in a row and buried anything new. Lines are unioned in
/// first-seen order, so the output reads as the thread once, oldest to
/// newest, with each message appearing where it was first observed. Only
/// the first `URL:` line is kept. Whole-capture near-duplicate skipping
/// is unnecessary on top of this, since a near-duplicate contributes
/// almost no new lines.
pub fn build_conversation(captures: &[&str]) -> String {
    let mut seen = std::collections::HashSet::new();
    let mut out: Vec<&str> = Vec::new();
    let mut have_url = false;
    for capture in captures {
        for line in capture.lines() {
            let line = line.trim();
            if line.is_empty() || line == "---" {
                continue;
            }
            if line.starts_with("URL:") {
                if have_url {
                    continue;
                }
                have_url = true;
            }
            if seen.insert(line.to_lowercase()) {
                out.push(line);
            }
        }
    }
    out.join("\n")
}

/// Parses every `TASK:` block in a model response (blank-line separated,
/// per `EXTRACTION_INSTRUCTIONS` rule 8). A response containing the
/// `NO_TASK_FOUND` marker anywhere yields nothing -- see that constant's
/// doc comment for why it's `contains`, not `==`.
#[derive(serde::Deserialize)]
struct JsonTask {
    #[serde(alias = "description")]
    task: Option<String>,
    #[serde(alias = "assigned_to")]
    owner: Option<String>,
    #[serde(alias = "source")]
    source_line: Option<String>,
    deadline: Option<String>,
    /// When it is due, worked out by the model from the whole
    /// conversation in a fixed form ("tomorrow 11:00", "friday", "23
    /// oct 15:30"). Meaning is the model's; only the arithmetic is ours.
    due: Option<String>,
    confidence: Option<String>,
    reason: Option<String>,
}

#[derive(serde::Deserialize)]
struct JsonTasks {
    tasks: Vec<JsonTask>,
}

/// The JSON contract (`EXTRACTION_INSTRUCTIONS` rule 8): `{"tasks":[...]}`
/// or a bare array. `None` = not JSON at all (fall back to the legacy
/// `TASK:` block format below).
///
/// A response that clearly *attempts* JSON (has a `{`/`[`) but fails to
/// parse used to fall into that same `None`, silently -- indistinguishable
/// from a local model correctly using the older text format. That
/// silently drops real content: the caller falls through to the legacy
/// parser, which finds no `TASK:` line either, and reports "0 tasks
/// found" with no error, no different from the model genuinely finding
/// nothing there. Logged only in this branch (an actual malformed-JSON
/// attempt), not when there's no `{`/`[` at all -- that case is the
/// legacy format working as intended and would otherwise spam this on
/// every ordinary local-model response.
fn parse_json_tasks(raw: &str, relative_to_ts: i64) -> Option<Vec<ExtractedTask>> {
    let trimmed = raw.trim();
    let start = trimmed.find(['{', '['])?;
    let body = &trimmed[start..];
    let parse_failed = |e: serde_json::Error| {
        println!("[tasks] extraction response looked like JSON but failed to parse -- {e}: {body:?}");
        e
    };
    let items: Vec<JsonTask> = if body.starts_with('[') {
        serde_json::from_str(body).map_err(parse_failed).ok()?
    } else {
        serde_json::from_str::<JsonTasks>(body).map_err(parse_failed).ok()?.tasks
    };
    let mut tasks: Vec<ExtractedTask> = Vec::new();
    for item in items {
        let description = item.task.map(|d| crate::openai::plain_dashes(d.trim())).unwrap_or_default();
        if description.is_empty() || description.chars().count() > MAX_DESCRIPTION_CHARS {
            continue;
        }
        if tasks.iter().any(|e| e.description.eq_ignore_ascii_case(&description)) {
            continue;
        }
        // Rule 5 enforced in code, not trusted to prose: a task the model
        // itself says belongs to someone else is never the reader's.
        // Missing/blank `assigned_to` is treated as "me" (older responses,
        // or a one-to-one chat where the model saw no reason to name
        // anyone) -- the field only ever *removes* tasks.
        if !assigned_to_reader(item.owner.as_deref()) {
            continue;
        }
        let confidence = if item.confidence.as_deref().map(str::to_lowercase).as_deref() == Some("high") {
            "high".to_string()
        } else {
            "low".to_string()
        };
        let deadline_label = item
            .deadline
            .map(|d| d.trim().to_string())
            .filter(|d| !d.is_empty() && d.to_lowercase() != "none");
        // The model's own reading of when, in the fixed form, first: it
        // saw the whole conversation, in whatever language (live
        // 2026-10-21: "Kal 9 am milte hain" then "At 11 am" was labelled
        // "11 am" and dated the 11th of next month). The words, for old
        // replies without it.
        let due = item.due.map(|d| d.trim().to_string()).filter(|d| !d.is_empty() && d.to_lowercase() != "none");
        let deadline_ts = due
            .as_deref()
            .and_then(|d| parse_deadline_label(d, relative_to_ts))
            .or_else(|| deadline_label.as_deref().and_then(|d| parse_deadline_label(d, relative_to_ts)));
        let reasoning = item.reason.map(|r| r.trim().to_string()).filter(|r| !r.is_empty());
        let source_line = item.source_line.map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
        tasks.push(ExtractedTask { description, deadline_label, deadline_ts, confidence, reasoning, source_line });
        if tasks.len() >= MAX_TASKS_PER_BATCH {
            break;
        }
    }
    Some(tasks)
}

/// Descriptions the pipeline would actually keep from a model response:
/// parsed, owner-checked, and with the reader's own requests dropped.
/// Exists so `evals` measures what a user would see rather than raw model
/// output.
#[cfg(test)]
pub fn extracted_descriptions(raw: &str, messages: &[crate::storage::Message]) -> Vec<String> {
    parse_extraction_responses(raw, 1_756_300_000_000)
        .into_iter()
        .filter(|t| t.confidence == "high")
        .filter(|t| !echoes_a_request_the_reader_sent(&t.description, messages))
        .map(|t| t.description)
        .collect()
}

/// Content words of a description, for comparing what two lines are about.
pub fn content_words(text: &str) -> std::collections::HashSet<String> {
    const FILLER: &[&str] = &[
        "the", "a", "an", "to", "for", "of", "and", "or", "my", "your", "our", "their", "his",
        "her", "its", "me", "you", "please", "pls", "kindly", "can", "could", "would", "will",
        "shall", "with", "in", "on", "at", "by", "is", "are", "be", "this", "that", "it",
        // Urgency, not topic -- "asap" already reads as a deadline phrase
        // elsewhere (`parse_deadline_label`), never a subject. A bug
        // found 2026-09-05: the reader's own "Call me asap" (2 content
        // words, one of them this) came back inverted as "Call Kamran
        // Mehra" -- `echoes_a_request_the_reader_sent`'s overlap against
        // the message's word count landed at 1/2 = 0.5, just under the
        // 0.6 bar, purely because "asap" doesn't appear in the (correctly
        // topic-only) description. Dropping it here is the same fix
        // `content_words` already applies to "please"/"kindly".
        "asap",
    ];
    text.to_lowercase()
        .split_whitespace()
        .map(|w| w.trim_matches(|c: char| !c.is_alphanumeric()).to_string())
        .filter(|w| w.len() > 1 && !FILLER.contains(&w.as_str()))
        .collect()
}

pub fn overlap(a: &std::collections::HashSet<String>, b: &std::collections::HashSet<String>) -> f64 {
    if a.is_empty() {
        return 0.0;
    }
    a.intersection(b).count() as f64 / a.len() as f64
}

/// In a group, does an extracted task's own cited `source_line`
/// (`EXTRACTION_INSTRUCTIONS` rule 5/9) actually place the reader in it?
///
/// A bug this closes, found 2026-09-03: a 3-person WhatsApp group had
/// "Harbour Cafe: @Kamran Mehra please fix trade issue" followed by
/// "Harbour Cafe: And schedule a meet to discuss the same" -- the
/// second line names nobody at all, yet the model attributed it to the
/// reader anyway, apparently defaulting to the one identity ("You") it
/// had a grounded signal for anywhere nearby. `mark_self_mentions` fixed
/// the *opposite* miss (a real address to the reader going unrecognized)
/// but does nothing for this one -- Kamran's name was already fully
/// visible in the text and the model still lost the thread by the very
/// next line.
///
/// The model no longer gets the last word on its own "owner" field: it
/// has to name the exact line that shows it, and this independently
/// verifies that line -- not fuzzy trust in the citation's wording --
/// actually supports the reader being a party: an outgoing line they
/// wrote, or an incoming line that (after `mark_self_mentions`) names
/// them as "You" directly.
///
/// Matching is fuzzy (word overlap, `>= 0.6`, `.max()` of both
/// directions the same way `quote_names_task` already handles a
/// citation that paraphrases rather than quotes verbatim) so a model
/// lightly rewording its own citation doesn't fail this for no reason.
/// A citation that cannot be matched to any real message at all is
/// refused -- the same "ambiguous, so do nothing" discipline
/// `evidence_matches_task` and `withdrawal_target` already use elsewhere
/// in this codebase, not a guess in either direction. `source_line: None`
/// (an older response, or the legacy `TASK:` block format that never
/// asked for one) is treated the same as an unmatchable citation:
/// nothing to verify against, so nothing is trusted.
///
/// If the matched line itself doesn't show the reader, a same-sender
/// consecutive run leading up to it is checked too -- a bug found
/// 2026-09-03: "Harbour Cafe: @Arnav Dhawan can you check
/// something" immediately followed by "Harbour Cafe: Please review
/// the new pricing sheet" is one continued ask from one person (the
/// model correctly extracted it as a single task), but the model cited
/// only the second line -- the one with the actual content, not the one
/// naming the reader -- and this refused it outright. Mirrors
/// `resolution::update_reply_items`'s identical reasoning for the same
/// shape of split-across-two-bubbles address, stopped the same way at a
/// sender or direction change so a genuinely separate, disconnected
/// remark several messages back can't reach forward and wrongly cover
/// something that isn't part of the same run.
///
/// Which real message a `source_line` citation actually points at, if
/// any -- shared by `source_line_names_reader` (does that message name
/// the reader?) and `extract_conversation_now` (anchoring a new task's
/// `created_at` to the message that actually spawned it, rather than to
/// the whole extraction batch's newest message -- see that call site's
/// comment for the bug this fixes).
fn best_source_line_index(source_line: Option<&str>, messages: &[crate::storage::Message], identities: &[String]) -> Option<usize> {
    const THRESHOLD: f64 = 0.6;
    let source_line = source_line?;
    let cited_words = content_words(source_line);
    if cited_words.is_empty() {
        return None;
    }
    let mut best: Option<(usize, f64)> = None;
    for (i, m) in messages.iter().enumerate() {
        let rendered = mark_self_mentions(&m.text, identities).0;
        let words = content_words(&rendered);
        let score = overlap(&cited_words, &words).max(overlap(&words, &cited_words));
        if best.is_none_or(|(_, b)| score > b) {
            best = Some((i, score));
        }
    }
    let (idx, score) = best?;
    (score >= THRESHOLD).then_some(idx)
}

/// Runs for every thread, group or 1:1. A group has ownership ambiguity
/// over *who* a line addresses (needs an explicit mention/"you"); a 1:1
/// has no addressee ambiguity but has a distinct one over *direction* --
/// an incoming line can be the other party's own commitment ("I'll send
/// it") rather than anything asked of the reader, so it still needs to
/// read as a genuine request (`needs_reply`) to count as naming the reader.
/// A task whose action is aimed at the reader themselves -- "call
/// @my_handle", "reply to <my name>" -- is not a task. Matches a
/// contact-verb followed (soon) by one of the reader's identities.
fn task_targets_self(description: &str, identities: &[String]) -> bool {
    if identities.is_empty() {
        return false;
    }
    let d = description.to_lowercase();
    const CONTACT_VERBS: &[&str] = &["call", "reply to", "message", "text", "contact", "ping", "email", "dm", "get back to", "respond to"];
    let names_self = identities.iter().any(|id| {
        let id = id.trim().to_lowercase();
        id.len() >= 3 && (d.contains(&format!("@{id}")) || d.split(|c: char| !c.is_alphanumeric()).any(|w| w == id))
    });
    if !names_self {
        return false;
    }
    CONTACT_VERBS.iter().any(|v| d.contains(v))
}

fn source_line_names_reader(source_line: Option<&str>, messages: &[crate::storage::Message], identities: &[String], is_group: bool) -> bool {
    let Some(idx) = best_source_line_index(source_line, messages, identities) else { return false };
    let names_reader = |m: &crate::storage::Message| {
        if m.direction == "outgoing" {
            return true;
        }
        if is_group {
            mark_self_mentions(&m.text, identities).1
        } else {
            crate::resolution::needs_reply(&m.text)
        }
    };
    let matched = &messages[idx];
    if names_reader(matched) {
        return true;
    }
    messages[..idx]
        .iter()
        .rev()
        .take_while(|m| m.sender == matched.sender && m.direction == matched.direction)
        .any(names_reader)
}

/// Does this evidence concern the task it claims to close?
///
/// A model asked "did anything here finish this?" reaches for the most
/// recent delivery even when it settles a different request: asked for a
/// resume and a notion link, the reader sends the resume, and the notion
/// link gets closed too (eval, 2026-08-31).
///
/// The test is whether the evidence names a *subject at all*. Strip the
/// words that only signal handing something over, and the filenames and
/// links that carry no wording of their own, and see what is left:
///
/// - "here you go, attached" leaves nothing. It says delivery happened
///   and names no topic, so it cannot be about the wrong one.
/// - "Jellysync_AI_Business_Model_GTM.docx" leaves nothing either -- a
///   file name rarely echoes the task's phrasing, and the attachment is
///   itself the delivery.
/// - "here is my resume, resume.pdf" leaves "resume", a real subject. It
///   must then overlap the task, and against "share the notion link" it
///   does not.
///
/// `single_candidate`: whether this task is the *only* one open in its
/// thread right now. A bug found 2026-08-31: with a subject-less
/// "here you go, attached" + a delivered file, the empty-subject branch
/// below used to match unconditionally -- fine with one open task, a coin
/// flip with two or more ("Share your resume" got auto-completed by a
/// delivered file that was actually the answer to an unrelated
/// "workflow" task in the same thread). Same discipline
/// `resolve_thread_now`'s deterministic withdrawal shortcut already uses
/// for the identical shape of ambiguity: safe to guess only when there is
/// nothing else it could be.
///
/// `counterparty`: the thread's contact name (a WhatsApp conversation
/// title, "Kamran Mehra"), stripped from the evidence's subject before
/// comparing. A name identifies *who*, never *what* -- but it trivially
/// appears in nearly every message in a thread with that person, so the
/// bare `overlap() > 0.0` test below would count it as real topical
/// agreement between any two messages that both simply mention them. A
/// bug found 2026-09-06: a task titled "Reply to Kamran Mehra" (about a
/// product demo) was auto-closed by unrelated evidence that happened to
/// contain the word "Kamran" too -- the two texts shared no real subject,
/// only the person's own name.
pub fn evidence_matches_task(description: &str, evidence: &str, single_candidate: bool, counterparty: &str) -> bool {
    const HANDOVER: &[&str] = &[
        "here", "go", "goes", "attached", "attaching", "attach", "sent", "send", "sending",
        "shared", "sharing", "share", "forwarded", "forwarding", "uploaded", "done", "finished",
        "completed", "enclosed", "find", "above", "below", "just", "now", "ok", "okay", "thanks",
        "thank", "yes", "sure", "link", "file", "doc", "document",
    ];
    let task_words = content_words(description);
    if task_words.is_empty() {
        return true;
    }
    let name_words = content_words(counterparty);
    let subject: std::collections::HashSet<String> = content_words(evidence)
        .into_iter()
        .filter(|w| !HANDOVER.contains(&w.as_str()))
        .filter(|w| !name_words.contains(w))
        .filter(|w| !crate::retrieval::is_attachment_filename(w) && !w.contains("://"))
        .collect();
    // Named no topic: it reports delivery without claiming which -- only
    // a safe guess when there is only one task it could possibly be.
    if subject.is_empty() {
        return single_candidate;
    }
    overlap(&subject, &task_words) > 0.0
}

/// Is this "task" just the reader's own request read back to them?
///
/// The model confuses who owes what when the reader is the one asking.
/// Found 2026-08-30: the reader sent "Send me your email id" to Arnav
/// and it came back as a to-do reading "Share your email id" -- as though
/// the reader owed Arnav their own address. It is backwards: the reader
/// is waiting, not working.
///
/// Decided on structure rather than the model's `owner` field, which is
/// exactly what got this wrong. A description that echoes an *outgoing*
/// request, and matches it better than anything the other side said, came
/// from the reader's own ask. The follow-up item already covers that case
/// properly ("Get an update from Arnav"), so dropping it here loses
/// nothing.
fn echoes_a_request_the_reader_sent(description: &str, messages: &[crate::storage::Message]) -> bool {
    let desc = content_words(description);
    if desc.is_empty() {
        return false;
    }
    // `.max()` of both overlap directions -- the same length-mismatch
    // tolerance `quote_names_task`/`source_line_names_reader` already use
    // elsewhere in this codebase, applied here for the identical reason.
    // A bug found 2026-09-05: the reader's own "Send me your linkedin"
    // (2 content words) came back inverted as "Send Kamran Mehra your
    // LinkedIn" (4 words, naming the counterparty -- which every
    // extraction worked example instructs the model to do). One-
    // directional overlap (shared words over the *description's* word
    // count) came out to 2/4 = 0.5, under the 0.6 bar, purely because the
    // task named who it was about -- expected, required phrasing that has
    // nothing to do with whether the direction is right. Checking the
    // other direction too (shared words over the *reader's own message's*
    // word count) gives 2/2 = 1.0: the reader's whole request is
    // contained in the task description, which is exactly what "the
    // model just echoed this back" looks like, regardless of what
    // additional (correct, expected) context got added around it.
    let best = |direction: &str, require_request: bool| {
        messages
            .iter()
            .filter(|m| m.direction == direction)
            .filter(|m| !require_request || crate::resolution::needs_reply(&m.text))
            .map(|m| {
                let words = content_words(&m.text);
                overlap(&desc, &words).max(overlap(&words, &desc))
            })
            .fold(0.0f64, f64::max)
    };
    let mine = best("outgoing", true);
    let theirs = best("incoming", false);
    mine >= 0.6 && mine > theirs
}

fn assigned_to_reader(assigned_to: Option<&str>) -> bool {
    match assigned_to.map(|a| a.trim().to_lowercase()) {
        None => true,
        Some(a) => {
            a.is_empty()
                || matches!(
                    a.trim_end_matches(':'),
                    "me" | "you" | "user" | "the user" | "reader" | "the reader" | "myself" | "self" | "i"
                )
        }
    }
}

pub(crate) fn parse_extraction_responses(raw: &str, relative_to_ts: i64) -> Vec<ExtractedTask> {
    if let Some(tasks) = parse_json_tasks(raw, relative_to_ts) {
        return tasks;
    }
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.contains(deliberation::NO_TASK_FOUND) || !trimmed.contains("TASK:") {
        return Vec::new();
    }
    // Models sometimes flatten a block onto one line ("TASK: x, DEADLINE:
    // y, CONFIDENCE: high, REASON: z") -- normalize those separators to
    // newlines so the line-based field parser below sees the same shape.
    let normalized = trimmed
        .replace(", DEADLINE:", "\nDEADLINE:")
        .replace(", CONFIDENCE:", "\nCONFIDENCE:")
        .replace(", REASON:", "\nREASON:")
        .replace("; DEADLINE:", "\nDEADLINE:")
        .replace("; CONFIDENCE:", "\nCONFIDENCE:")
        .replace("; REASON:", "\nREASON:");
    let mut blocks: Vec<String> = Vec::new();
    for line in normalized.lines() {
        let line = line.trim();
        if line.starts_with("TASK:") {
            blocks.push(String::new());
        }
        if let Some(current) = blocks.last_mut() {
            current.push_str(line);
            current.push('\n');
        }
    }
    let mut tasks: Vec<ExtractedTask> = Vec::new();
    for block in blocks {
        if let Some(t) = parse_extraction_response(&block, relative_to_ts) {
            let dup = tasks.iter().any(|e| e.description.eq_ignore_ascii_case(&t.description));
            if !dup {
                tasks.push(t);
            }
        }
        if tasks.len() >= MAX_TASKS_PER_BATCH {
            break;
        }
    }
    tasks
}

fn parse_extraction_response(raw: &str, relative_to_ts: i64) -> Option<ExtractedTask> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.contains(deliberation::NO_TASK_FOUND) || !trimmed.contains("TASK:") {
        return None;
    }

    let mut description = None;
    let mut deadline_label: Option<String> = None;
    let mut confidence = None;
    let mut reasoning = None;

    for line in trimmed.lines() {
        let line = line.trim();
        if let Some(v) = line.strip_prefix("TASK:") {
            description = Some(v.trim().to_string());
        } else if let Some(v) = line.strip_prefix("DEADLINE:") {
            deadline_label = Some(v.trim().to_string());
        } else if let Some(v) = line.strip_prefix("CONFIDENCE:") {
            confidence = Some(v.trim().to_lowercase());
        } else if let Some(v) = line.strip_prefix("REASON:") {
            reasoning = Some(v.trim().to_string());
        }
    }

    let description = description?;
    // Empty, or suspiciously long -- a real task is a sentence, not a
    // paragraph; an over-length response is a sign the model ignored the
    // requested format (e.g. echoed a chunk of CONTEXT back), the same
    // failure class `ask_jelly_core` already guards against for garbled
    // responses.
    if description.is_empty() || description.chars().count() > MAX_DESCRIPTION_CHARS {
        return None;
    }

    // Missing/unrecognized confidence defaults to "low", not "high" --
    // conservative in the direction that shows the "possibly a task"
    // badge rather than silently overclaiming certainty.
    let confidence = if confidence.as_deref() == Some("high") { "high".to_string() } else { "low".to_string() };

    let deadline_label = deadline_label.filter(|d| !d.is_empty() && d.to_lowercase() != "none");
    let deadline_ts = deadline_label.as_deref().and_then(|d| parse_deadline_label(d, relative_to_ts));

    // This legacy block format predates rule 5's owner field too -- never
    // asked for a citation, so there's none to verify against.
    Some(ExtractedTask { description, deadline_label, deadline_ts, confidence, reasoning, source_line: None })
}

/// Deterministic, Rust-side deadline parsing -- deliberately never trusts
/// the model's own date arithmetic (LLMs are unreliable at it). Anchored
/// to `relative_to_ts` (the *source event's* capture time, not wall-clock
/// "now" at extraction time), so "tomorrow" in a message captured
/// yesterday resolves correctly even if extraction itself runs hours
/// later. Returns `None` for anything it can't confidently parse -- the
/// UI then shows "no deadline mentioned" even though `deadline_label`
/// still has the model's raw phrase, per the plan's explicit design.
/// Re-resolve deadlines the parser could not read when the task was made.
///
/// Every improvement to `parse_deadline_label` used to apply only to
/// tasks extracted afterwards, so a user's existing list kept whatever
/// the parser understood on the day it ran. That is invisible in a list
/// -- "no deadline mentioned" looks like a property of the message -- but
/// a calendar makes it glaring: live on 2026-08-27 all 24 to-dos sat
/// under "No date" while their own labels read "6pm today" and "Thursday
/// 30".
///
/// Resolved relative to when the task was created, not now: "tomorrow"
/// meant the day after the message arrived.
pub fn backfill_deadlines(storage: &Storage) {
    reread_spaced_times_once(storage);
    let pending = storage.tasks_missing_deadline_ts();
    if pending.is_empty() {
        return;
    }
    let mut repaired = 0usize;
    for (id, label, created_at) in &pending {
        if let Some(ts) = parse_deadline_label(label, *created_at) {
            storage.set_task_deadline_ts(id, ts);
            repaired += 1;
        }
    }
    println!("[tasks] deadline backfill: {repaired}/{} resolved", pending.len());
}

/// Once: open loops whose label the parser misread before 2026-10-21 --
/// a time written with a space ("11 am", read as the 11th) or a bare time
/// already past when it was said -- are read
/// again from their label and the day they were said.
fn reread_spaced_times_once(storage: &Storage) {
    const DONE: &str = "deadline_reread_v1";
    if storage.get_bool_setting(DONE, false) {
        return;
    }
    let mut fixed = 0usize;
    for (id, label, created_at, old) in storage.open_task_deadline_labels() {
        // Only labels the old reading got wrong, so a time set from the
        // calendar is never replaced by one read from words.
        let words: Vec<String> = label.to_lowercase().split_whitespace().map(str::to_string).collect();
        let spaced_time = words.windows(2).any(|w| {
            w[0].chars().next().is_some_and(|c| c.is_ascii_digit())
                && matches!(w[1].trim_end_matches([',', '.', '!']), "am" | "pm" | "a.m" | "p.m")
        });
        if let Some(ts) = parse_deadline_label(&label, created_at) {
            let rolled = old == Some(ts - 86_400_000);
            if Some(ts) != old && (spaced_time || rolled) {
                storage.set_task_deadline_ts(&id, ts);
                fixed += 1;
            }
        }
    }
    println!("[tasks] deadlines read again: {fixed} changed");
    storage.set_bool_setting(DONE, true);
}

/// Resolve a deadline label to an instant.
///
/// Wraps the exact-match parser with a prefix fallback: people qualify a
/// date after stating it ("tomorrow my time or evening", "friday if
/// possible"), and matching only the whole label threw those away --
/// on 2026-08-27 a task labelled "tomorrow my time or evening" was filed
/// under "No date" on the calendar. Longest prefix first, so "thursday
/// 30" still beats "thursday", and only prefixes are tried, so a date
/// mentioned in passing later in the sentence is never promoted to the
/// deadline.
pub(crate) fn parse_deadline_label(label: &str, relative_to_ts: i64) -> Option<i64> {
    if let Some(ts) = parse_deadline_exact(label, relative_to_ts) {
        return Some(ts);
    }
    let words: Vec<&str> = label.split_whitespace().collect();
    (1..words.len())
        .rev()
        .find_map(|take| parse_deadline_exact(&words[..take].join(" "), relative_to_ts))
}

pub(crate) fn parse_deadline_exact(label: &str, relative_to_ts: i64) -> Option<i64> {
    let mut normalized = label.trim().to_lowercase();
    // Collapse whitespace so "by   5 pm" behaves like "by 5pm".
    normalized = normalized.split_whitespace().collect::<Vec<_>>().join(" ");
    if normalized.is_empty()
        || matches!(
            normalized.as_str(),
            // Every way the model has actually said "they didn't give
            // one", counted off the live table on 2026-09-26. Kept
            // together because `deadline_label` is now shown to the
            // reader when it does not parse, and `said "Not specified"`
            // is a worse card than the one it replaced.
            "none" | "n/a" | "na" | "unspecified" | "unknown" | "no deadline"
                | "not specified" | "none mentioned" | "no deadline mentioned"
                | "not mentioned" | "no date" | "-"
        )
    {
        return None;
    }
    // Strip the prepositions people put in front of a date, repeatedly:
    // "due by end of day", "by the 30th". Without this, `by friday` and
    // `before 6pm today` fell through and were reported as "no deadline
    // mentioned" while the bare forms parsed (found 2026-08-26).
    const LEAD: &[&str] = &[
        "due by ", "due on ", "due ", "by the ", "by end of ", "before the ", "by ", "before ",
        "on or before ", "no later than ", "latest by ", "on ", "till ", "until ", "til ", "at ",
        "the ",
    ];
    let mut changed = true;
    while changed {
        changed = false;
        for lead in LEAD {
            if let Some(rest) = normalized.strip_prefix(lead) {
                // "by end of " must keep its noun ("day"/"week"/"month").
                normalized = if *lead == "by end of " { format!("end of {rest}") } else { rest.to_string() };
                changed = true;
                break;
            }
        }
    }
    let normalized = normalized.trim_end_matches(['.', '!', ',']).trim().to_string();
    // "11 am" is "11am". Split by a space, the number was read as a day
    // of the month and the meeting moved to the 11th: live 2026-10-21,
    // Sinead's "At 11 am" coffee became "due 11 Nov".
    let normalized = {
        let words: Vec<&str> = normalized.split(' ').collect();
        let mut out: Vec<String> = Vec::with_capacity(words.len());
        let mut i = 0;
        while i < words.len() {
            let w = words[i];
            let next = words.get(i + 1).map(|n| n.trim_end_matches([',', '!', '?']));
            let is_number = !w.is_empty() && w.chars().all(|c| c.is_ascii_digit() || c == ':') && w.chars().next().is_some_and(|c| c.is_ascii_digit());
            match next {
                Some("am" | "a.m." | "a.m") if is_number => {
                    out.push(format!("{w}am"));
                    i += 2;
                }
                Some("pm" | "p.m." | "p.m") if is_number => {
                    out.push(format!("{w}pm"));
                    i += 2;
                }
                _ => {
                    out.push(w.to_string());
                    i += 1;
                }
            }
        }
        out.join(" ")
    };
    // "tomoroow at 8pm" is tomorrow at 8pm. Typed in a chat, the word is
    // misspelt often enough that the clock branch below read it as
    // today, which was already past, and the meeting lost its time
    // (2026-09-22).
    let normalized = normalized
        .split(' ')
        .map(|w| {
            let (core, tail) = w.split_at(w.trim_end_matches(['.', ',', '!', '?']).len());
            if looks_like_tomorrow(core) { format!("tomorrow{tail}") } else { w.to_string() }
        })
        .collect::<Vec<_>>()
        .join(" ");

    let base = chrono::DateTime::from_timestamp_millis(relative_to_ts)?.with_timezone(&chrono::Local);
    let today = base.date_naive();

    // Hinglish relative days, rewritten before the table below reads them.
    //
    // A deadline in this data is as likely to be said in Hindi as in
    // English -- 2026-09-26, "Call Dev Kumar Sharma tomorrow" was
    // stored with `deadline_label = "kal"`, which is exactly what the
    // extraction prompt asks for (the deadline in the words used) and
    // which this parser then could not read, so the task landed under "No
    // date" with the card claiming no deadline was mentioned.
    //
    // A word list here, rather than a model call, for one reason: this is
    // not a judgement about meaning, it is the same closed vocabulary as
    // `monday`/`tuesday` above it in a second language. `kal` means both
    // tomorrow and yesterday in Hindi, and it is safe to read it as
    // tomorrow HERE specifically because a deadline is a thing in the
    // future -- nobody commits to a date that has passed. The same word
    // anywhere else would need the context to decide.
    let normalized = match normalized.as_str() {
        "kal" | "kl" => "tomorrow".to_string(),
        "aaj" | "aj" => "today".to_string(),
        "abhi" | "turant" => "now".to_string(),
        "parso" | "parson" => "in 2 days".to_string(),
        // Hindi counts, for "N din mein". Only as far as anyone says out
        // loud; past that people give a date.
        "do din me" | "do din mein" => "in 2 days".to_string(),
        "teen din me" | "teen din mein" => "in 3 days".to_string(),
        "char din me" | "char din mein" => "in 4 days".to_string(),
        "ek hafte me" | "ek hafte mein" | "ek week me" => "in 7 days".to_string(),
        "kal subah" | "kal morning" => "tomorrow morning".to_string(),
        "kal shaam" | "kal sham" | "kal evening" | "kal raat" => "tomorrow evening".to_string(),
        "aaj raat" | "aj raat" | "aaj ratri" | "aj ratri" | "raat tak" => "tonight".to_string(),
        // "in a little while" -- today, not a moment anyone can name.
        "thodi der me" | "thodi der mein" | "thodi der" => "today".to_string(),
        "is hafte" | "is week" => "this week".to_string(),
        "agle hafte" | "next hafte" => "next week".to_string(),
        "mahine ke end" | "month ke end" => "end of month".to_string(),
        _ => normalized,
    };

    // ---- whole-phrase forms -------------------------------------------
    match normalized.as_str() {
        "today" | "tonight" | "eod" | "end of day" | "end of the day" | "end of today" | "asap"
        | "right away" | "immediately" | "urgent" | "urgently" | "now" => return end_of_day_ms(today),
        "tomorrow" | "tmrw" | "tmr" | "end of tomorrow" => return end_of_day_ms(today + chrono::Duration::days(1)),
        "first thing tomorrow" | "tomorrow morning" => {
            return at_time_ms(today + chrono::Duration::days(1), 9, 0);
        }
        "tomorrow evening" | "tomorrow night" => return at_time_ms(today + chrono::Duration::days(1), 18, 0),
        "eow" | "end of week" | "end of the week" | "this week" | "end of this week" => {
            return end_of_day_ms(next_weekday(today, chrono::Weekday::Fri));
        }
        // "next week" reads as "by the end of next week" far more often
        // than "on Monday" -- a deadline, not an appointment.
        "next week" | "end of next week" => {
            return end_of_day_ms(next_weekday(today, chrono::Weekday::Fri) + chrono::Duration::days(7));
        }
        "this weekend" | "weekend" | "the weekend" => return end_of_day_ms(next_weekday(today, chrono::Weekday::Sun)),
        "month end" | "end of month" | "end of the month" | "eom" => return end_of_day_ms(last_day_of_month(today)),
        _ => {}
    }

    // "within N <unit>" is the same offset as "in N <unit>".
    //
    // Without this it fell through to the day-of-month rule and "within
    // 30 days" resolved to *the 30th of this month* -- 16 days out when
    // read on the 14th, and in the past when read on the 31st. Live
    // 2026-09-13: the mail classifier returns exactly this phrasing for
    // statutory deadlines ("within 30 days of incorporation"), where the
    // date decides when the item stops being shown, so a silently wrong
    // one either hides an obligation early or never shows it at all.
    //
    // Deliberately narrow: only the explicit "within" prefix is
    // rewritten. A bare "30 days" stays day-of-month, because this parser
    // is shared with task deadlines and changing that reading would alter
    // how existing task phrasing resolves.
    let normalized = match normalized.strip_prefix("within ") {
        Some(rest) => format!("in {rest}"),
        None => normalized,
    };

    // ---- "in N <unit>" -------------------------------------------------
    if let Some(rest) = normalized.strip_prefix("in ") {
        let mut parts = rest.split_whitespace();
        let (Some(count), Some(unit)) = (parts.next(), parts.next()) else { return None };
        let n: i64 = match count {
            "a" | "an" | "one" => 1,
            "two" => 2,
            "three" => 3,
            other => other.parse().ok()?,
        };
        let unit = unit.trim_end_matches('s');
        return match unit {
            "minute" | "min" | "mins" => Some((base + chrono::Duration::minutes(n)).timestamp_millis()),
            "hour" | "hr" | "hrs" => Some((base + chrono::Duration::hours(n)).timestamp_millis()),
            "day" => match parts.find_map(parse_clock) {
                Some((h, m)) => at_time_ms(today + chrono::Duration::days(n), h, m),
                None => end_of_day_ms(today + chrono::Duration::days(n)),
            },
            "week" => end_of_day_ms(today + chrono::Duration::weeks(n)),
            "month" => end_of_day_ms(today + chrono::Duration::days(30 * n)),
            _ => None,
        };
    }

    // ---- weekday, optionally with a time ("friday", "next friday 5pm")
    let words: Vec<&str> = normalized.split_whitespace().collect();
    if let Some((idx, wd)) = words.iter().enumerate().find_map(|(i, w)| weekday_of(w).map(|d| (i, d))) {
        // "next friday" means the Friday of next week, not this one.
        let next_week = words.first().is_some_and(|w| *w == "next");
        let mut date = next_weekday(today, wd);
        if next_week && date == next_weekday(today, wd) && (date - today).num_days() < 7 {
            date += chrono::Duration::days(7);
        }
        let time = words.iter().skip(idx + 1).find_map(|w| parse_clock(w));
        return match time {
            Some((h, m)) => at_time_ms(date, h, m),
            None => end_of_day_ms(date),
        };
    }

    // ---- "<time> today/tomorrow", or a bare time ----------------------
    if let Some((h, m)) = words.iter().find_map(|w| parse_clock(w)) {
        // "23 oct 11:00": that date at that time.
        let date_words: Vec<&str> = words.iter().copied().filter(|w| parse_clock(w).is_none()).collect();
        if !date_words.is_empty() && !normalized.contains("today") && !normalized.contains("tomorrow") && !normalized.contains("tonight") {
            if let Some(date) = parse_explicit_date(&date_words, today) {
                return at_time_ms(date, h, m);
            }
        }
        let day = if normalized.contains("tomorrow") {
            today + chrono::Duration::days(1)
        } else {
            today
        };
        // A bare time already gone when it was said is the next one:
        // "at 11 am" written in the evening is tomorrow morning. Only
        // when no day was named -- "11am today" stays today.
        let named_a_day = normalized.contains("tomorrow") || normalized.contains("today") || normalized.contains("tonight");
        if !named_a_day && at_time_ms(day, h, m).is_some_and(|t| t < relative_to_ts) {
            return at_time_ms(day + chrono::Duration::days(1), h, m);
        }
        return at_time_ms(day, h, m);
    }

    // ---- explicit dates: "aug 30", "30 august", "30/08", "30th" -------
    if let Some(date) = parse_explicit_date(&words, today) {
        return end_of_day_ms(date);
    }

    None
}

/// A misspelling of "tomorrow": the same letters, the same start and
/// end, roughly the same length ("tomoroow", "tommorow", "tomorow",
/// "tommorrow"). Nothing else in a deadline label is spelt from these
/// letters alone, so this cannot catch a real other word.
fn looks_like_tomorrow(word: &str) -> bool {
    let w = word.to_lowercase();
    w != "tomorrow"
        && (6..=10).contains(&w.len())
        && w.starts_with("tom")
        && w.ends_with('w')
        && w.chars().all(|c| matches!(c, 't' | 'o' | 'm' | 'r' | 'w'))
}

pub(crate) fn weekday_of(word: &str) -> Option<chrono::Weekday> {
    Some(match word.trim_end_matches(['.', ',']) {
        "monday" | "mon" => chrono::Weekday::Mon,
        "tuesday" | "tue" | "tues" => chrono::Weekday::Tue,
        "wednesday" | "wed" => chrono::Weekday::Wed,
        "thursday" | "thu" | "thurs" => chrono::Weekday::Thu,
        "friday" | "fri" => chrono::Weekday::Fri,
        "saturday" | "sat" => chrono::Weekday::Sat,
        "sunday" | "sun" => chrono::Weekday::Sun,
        _ => return None,
    })
}

/// The next occurrence of `wd`, counting today. "Send it by Friday" said
/// on a Friday means today, not a week away.
fn next_weekday(from: chrono::NaiveDate, wd: chrono::Weekday) -> chrono::NaiveDate {
    (0..7)
        .map(|offset| from + chrono::Duration::days(offset))
        .find(|d| d.weekday() == wd)
        .unwrap_or(from)
}

fn last_day_of_month(date: chrono::NaiveDate) -> chrono::NaiveDate {
    let (y, m) = (date.year(), date.month());
    let (ny, nm) = if m == 12 { (y + 1, 1) } else { (y, m + 1) };
    chrono::NaiveDate::from_ymd_opt(ny, nm, 1)
        .map(|d| d - chrono::Duration::days(1))
        .unwrap_or(date)
}

/// "5pm", "5:30pm", "17:30", "9am". `None` for anything else, including a
/// bare number -- "30" is a day of the month, not 30 o'clock.
pub(crate) fn parse_clock(word: &str) -> Option<(u32, u32)> {
    let w = word.trim_end_matches(['.', ',']);
    let (body, meridiem) = if let Some(b) = w.strip_suffix("pm") {
        (b, Some(true))
    } else if let Some(b) = w.strip_suffix("am") {
        (b, Some(false))
    } else {
        (w, None)
    };
    let body = body.trim();
    if body.is_empty() {
        return None;
    }
    let (h_str, m_str) = body.split_once(':').unwrap_or((body, "0"));
    let mut hour: u32 = h_str.parse().ok()?;
    let minute: u32 = m_str.parse().ok()?;
    match meridiem {
        Some(is_pm) => {
            if hour == 0 || hour > 12 {
                return None;
            }
            if hour == 12 {
                hour = 0;
            }
            if is_pm {
                hour += 12;
            }
        }
        // No am/pm: only a colon makes it a time ("17:30"), never a bare
        // number, which is a day of the month.
        None => {
            if !body.contains(':') {
                return None;
            }
        }
    }
    (hour <= 23 && minute <= 59).then_some((hour, minute))
}

pub(crate) fn month_of(word: &str) -> Option<u32> {
    // Trim first, then take three characters, not bytes: "q4," and Cyrillic
    // words panicked the slice and lost the to-do (found 2026-11-28).
    let head: String = word.trim_end_matches(['.', ',']).chars().take(3).collect();
    Some(match head.as_str() {
        "jan" => 1, "feb" => 2, "mar" => 3, "apr" => 4, "may" => 5, "jun" => 6,
        "jul" => 7, "aug" => 8, "sep" => 9, "oct" => 10, "nov" => 11, "dec" => 12,
        _ => return None,
    })
}

/// "aug 30", "30 august", "30th", "30/08", "30-08-2026". A date already
/// past is read as next year / next month, since a deadline is ahead.
fn parse_explicit_date(words: &[&str], today: chrono::NaiveDate) -> Option<chrono::NaiveDate> {
    let day_of = |w: &str| -> Option<u32> {
        let t = w.trim_end_matches(['.', ',']);
        let t = t.strip_suffix("st").or_else(|| t.strip_suffix("nd")).or_else(|| t.strip_suffix("rd")).or_else(|| t.strip_suffix("th")).unwrap_or(t);
        t.parse::<u32>().ok().filter(|d| (1..=31).contains(d))
    };

    // "30/08", "30-08-2026"
    for w in words {
        let parts: Vec<&str> = w.split(['/', '-']).collect();
        if (2..=3).contains(&parts.len()) {
            if let (Some(d), Some(m)) = (day_of(parts[0]), parts[1].parse::<u32>().ok()) {
                let year = parts.get(2).and_then(|y| y.parse::<i32>().ok()).unwrap_or(today.year());
                let year = if year < 100 { 2000 + year } else { year };
                if let Some(date) = chrono::NaiveDate::from_ymd_opt(year, m, d) {
                    return Some(date);
                }
            }
        }
    }

    // "aug 30" / "30 august"
    let month = words.iter().find_map(|w| month_of(w));
    let day = words.iter().find_map(|w| day_of(w));
    match (month, day) {
        (Some(m), Some(d)) => {
            let year = if m < today.month() { today.year() + 1 } else { today.year() };
            chrono::NaiveDate::from_ymd_opt(year, m, d)
        }
        // A bare day of the month: the next time that date comes round.
        (None, Some(d)) => {
            let this_month = chrono::NaiveDate::from_ymd_opt(today.year(), today.month(), d);
            match this_month {
                Some(date) if date >= today => Some(date),
                _ => {
                    let (y, m) = if today.month() == 12 { (today.year() + 1, 1) } else { (today.year(), today.month() + 1) };
                    chrono::NaiveDate::from_ymd_opt(y, m, d)
                }
            }
        }
        _ => None,
    }
}

pub(crate) fn at_time_ms(date: chrono::NaiveDate, hour: u32, minute: u32) -> Option<i64> {
    let naive = date.and_hms_opt(hour, minute, 0)?;
    match naive.and_local_timezone(chrono::Local) {
        chrono::LocalResult::Single(dt) => Some(dt.timestamp_millis()),
        chrono::LocalResult::Ambiguous(dt, _) => Some(dt.timestamp_millis()),
        chrono::LocalResult::None => None,
    }
}

pub(crate) fn end_of_day_ms(date: chrono::NaiveDate) -> Option<i64> {
    let naive = date.and_hms_opt(23, 59, 0)?;
    match naive.and_local_timezone(chrono::Local) {
        chrono::LocalResult::Single(dt) => Some(dt.timestamp_millis()),
        chrono::LocalResult::Ambiguous(dt, _) => Some(dt.timestamp_millis()),
        chrono::LocalResult::None => None,
    }
}


/// Inserts `extracted` if it passes the dedup check, and emits
/// `"tasks-changed"` either way is decided (only actually emitted on a
/// real insert) so the Sidebar badge/Tasks view update live. Returns
/// whether it actually inserted -- callers (`ExtractionScanResult`'s
/// `tasks_found`) need to tell "a real task was added" apart from "the
/// model found a candidate but it turned out to be a dedup of something
/// already open," which look identical without this.
/// A low-confidence extraction is the model reporting a real but
/// softly-worded or conditional ask ("if you get time, maybe look at the
/// slides") -- see `EXTRACTION_INSTRUCTIONS` rule 2 in deliberation.rs,
/// which asks for exactly this framing when the model is sure something
/// real happened but the phrasing itself is hedged. This tier used to be
/// dropped outright ("precision over recall"), which silently ate every
/// soft ask along with whatever else that blanket policy was guarding
/// against -- 2026-09-01, "if you get time, maybe look at the
/// slides" never appeared anywhere, not even a log the user could see.
///
/// Restored as its own "Possibly" section (Tasks.tsx already had the
/// badge wired to `confidence == "low"`, just unreachable) -- originally
/// a low-confidence-only check, on the reasoning that a low-confidence
/// candidate is more exposed to a model slip than a high-confidence one,
/// and the eval suite's own "marketing blast" case already proved the
/// model gets that right on its own (27/27, reconfirmed 2026-09-01).
///
/// A bug found 2026-09-09: that trust didn't hold. Acme Nutrition's
/// post-purchase survey -- "Thank you for choosing Acme Nutrition... Please
/// rate your experience on a scale of 1 to 10" -- came back HIGH
/// confidence ("Acme Nutrition explicitly asked You to provide a rating"),
/// so this check never even ran, and the survey became a real task. The
/// eval's 27/27 proved the model reads *those* specific phrasings
/// correctly, not that every business's exact wording, forever, gets the
/// same read -- confidence is the model's own self-assessment of how
/// sure it is, not a proxy for whether the candidate is broadcast traffic
/// at all. Applied to every confidence tier now, not just low: the same
/// independent check `resolution.rs` runs before opening a "Reply to X"
/// item backs up extraction the same way, rather than a single model
/// call's own reported confidence being the only line of defense.
/// `is_broadcast_broad` (not the bare keyword list): see its own doc
/// comment -- the model as a fallback for whatever the list doesn't
/// recognize yet, same reasoning as this whole function existing.
fn candidate_is_safe(source_snippet: &str) -> bool {
    !crate::resolution::is_broadcast_broad(source_snippet) && !crate::resolution::is_withdrawal(source_snippet)
}

fn maybe_insert(
    app: &AppHandle,
    storage: &Storage,
    extracted: ExtractedTask,
    source_event_id: Option<i64>,
    source_session_id: Option<&str>,
    source_app_name: &str,
    source_window_title: Option<&str>,
    source_snippet: &str,
    created_at: Option<i64>,
    source_site: Option<&str>,
) -> bool {
    maybe_insert_id(
        app, storage, extracted, source_event_id, source_session_id, source_app_name, source_window_title,
        source_snippet, created_at, source_site,
    )
    .is_some()
}

/// `maybe_insert`, returning the new task's id -- for a caller that goes on
/// to set who the task is with (`meeting_loops`). Same guards, same
/// notification; `None` whenever `maybe_insert` would say `false`.
#[allow(clippy::too_many_arguments)]
/// Whether a quoted line carries a one-time code the scrubber took out.
pub(crate) fn cites_a_one_time_code(line: &str) -> bool {
    line.contains("[REDACTED:one_time_code]")
}

pub(crate) fn maybe_insert_id(
    app: &AppHandle,
    storage: &Storage,
    extracted: ExtractedTask,
    source_event_id: Option<i64>,
    source_session_id: Option<&str>,
    source_app_name: &str,
    source_window_title: Option<&str>,
    source_snippet: &str,
    created_at: Option<i64>,
    source_site: Option<&str>,
) -> Option<String> {
    let (id, body) = insert_guarded(
        storage, extracted, source_event_id, source_session_id, source_app_name, source_window_title,
        source_snippet, created_at, source_site,
    )?;
    notify::show_task_detected(app, &body);
    let _ = app.emit("tasks-changed", ());
    crate::first_loop::show_if_first(app);
    Some(id)
}

/// The guards and the insert of `maybe_insert_id`, with nothing shown:
/// the new task's id and the words its notice carries. Apart from
/// `maybe_insert_id`, only a test calls this, where there is no app.
#[allow(clippy::too_many_arguments)]
pub(crate) fn insert_guarded(
    storage: &Storage,
    extracted: ExtractedTask,
    source_event_id: Option<i64>,
    source_session_id: Option<&str>,
    source_app_name: &str,
    source_window_title: Option<&str>,
    source_snippet: &str,
    created_at: Option<i64>,
    source_site: Option<&str>,
) -> Option<(String, String)> {
    if !candidate_is_safe(source_snippet) {
        println!("[tasks] dropped candidate (broadcast/withdrawal guard): {:?}", extracted.description);
        return None;
    }
    // The line the task stands on held a one-time code -- our own
    // scrubber's marker, so this reads no language: a sign-in or
    // confirmation code is acted on in the moment or not at all, never a
    // loop. The prompt says so too (rule 7b); this is
    // the floor under it.
    if extracted.source_line.as_deref().is_some_and(cites_a_one_time_code) {
        println!("[tasks] dropped (stands on a one-time code): {:?}", extracted.description);
        return None;
    }
    if storage.has_similar_open_task(&extracted.description) {
        println!("[tasks] dropped (similar task already open): {:?}", extracted.description);
        return None;
    }
    // See `Storage::has_recent_similar_task`'s doc comment -- catches the
    // re-extracted-and-reinserted-as-done case `has_similar_open_task`
    // above can't see, without suppressing a real recurrence weeks later.
    if storage.has_recent_similar_task(&extracted.description, jobs::now_ms() - RECENT_DUPLICATE_WINDOW_MS) {
        println!("[tasks] dropped (recent duplicate, including done): {:?}", extracted.description);
        return None;
    }
    // See `Storage::has_manually_closed_similar_task`'s doc comment -- a
    // task the user deliberately closed themselves never comes back, no
    // time limit. Checked after (not merged into) the recency-windowed
    // check above: that one also covers `'auto'` completions, which stay
    // narrow on purpose since the system's own guess could be wrong.
    if storage.has_manually_closed_similar_task(&extracted.description) {
        println!("[tasks] dropped (user already closed this task): {:?}", extracted.description);
        return None;
    }
    let task = storage.insert_task_at(
        &extracted.description,
        source_event_id,
        source_session_id,
        source_app_name,
        source_window_title,
        source_snippet,
        extracted.deadline_ts,
        extracted.deadline_label.as_deref(),
        &extracted.confidence,
        extracted.reasoning.as_deref(),
        created_at,
        extracted.source_line.as_deref(),
    );
    // See `Task::source_site`'s doc comment -- a browser-captured task's
    // `source_app_name` is only ever the browser itself ("Arc"), never
    // the service. Set post-hoc, same pattern `set_dismissal_classification`
    // already uses, rather than threading a 13th positional argument
    // through `insert_task_at`.
    if let Some(site) = source_site {
        storage.set_task_site(&task.id, site);
    }
    // If this message already had a reply item open, fold it into the task
    // just inserted rather than leaving the user two cards for one
    // obligation. See `Storage::merge_open_reply_item_into_task` -- the
    // mirror of this runs inside `upsert_reply_item` for the opposite
    // arrival order, since the two pipelines are independent jobs.
    if storage.merge_open_reply_item_into_task(&task.id) {
        println!("[tasks] merged an open reply item into: {:?}", extracted.description);
    }
    println!("[tasks] extracted: {:?} (confidence={})", extracted.description, extracted.confidence);
    // Fires only on a real insert (never a dedup-skip) -- an immediate,
    // low-friction confirmation that detection happened at all, distinct
    // from `scan_and_remind`'s later overdue-reminder notification. Low
    // confidence hits get a softer "possibly" framing rather than stating
    // it as settled fact, matching the Tasks view's own "possibly a task"
    // badge treatment.
    let body = if extracted.confidence == "low" {
        format!("Possibly: {}", extracted.description)
    } else {
        extracted.description.clone()
    };
    Some((task.id, body))
}

/// How long new messages in a thread are allowed to accumulate before
/// one extraction call looks at them -- coalesces a burst of captures
/// (every scroll tick re-captures the chat) into one model call.
pub(crate) const CONVERSATION_EXTRACTION_DELAY_MS: i64 = 60_000;
/// Re-read this much history before the watermark so a request and the
/// reply that makes it a commitment land in the same prompt.
pub(crate) const CONVERSATION_EXTRACTION_OVERLAP_MS: i64 = 30 * 60_000;
pub(crate) const MAX_THREAD_MESSAGES: usize = 60;
/// See `Storage::has_recent_similar_task`'s doc comment -- wide enough to
/// absorb every way `CONVERSATION_EXTRACTION_OVERLAP_MS` can resubmit an
/// already-resolved exchange (double the overlap window itself, plus room
/// for `CONVERSATION_EXTRACTION_DELAY_MS`), narrow enough that a genuine
/// same-day recurrence -- "Can we meet tomorrow?" hours after an earlier,
/// unrelated, already-done "Schedule a meeting for tomorrow" -- is never
/// caught by a blind timer. Used to start at 24h; live 2026-09-01 that
/// wide a window suppressed exactly that meeting request. Telling a real
/// recurrence apart from a stale duplicate is the extraction prompt's
/// "ALREADY TRACKED" context's job now (deliberation.rs), not this
/// constant's -- this only needs to cover the mechanical re-read case.
const RECENT_DUPLICATE_WINDOW_MS: i64 = 2 * CONVERSATION_EXTRACTION_OVERLAP_MS;
/// How far back the extraction prompt's "ALREADY TRACKED" list looks --
/// see `build_extraction_prompt`. Wider than `RECENT_DUPLICATE_WINDOW_MS`
/// on purpose: this only ever informs the model's own judgment, it never
/// gates an insert by itself, so there's no harm in a day's worth of
/// context -- more history here means a better-informed model, not a
/// stricter filter.
pub(crate) const TRACKED_TASKS_CONTEXT_WINDOW_MS: i64 = 24 * 60 * 60_000;

/// Combines a thread's already-tracked tasks with its new messages into
/// the extraction model's actual input -- see `EXTRACTION_INSTRUCTIONS`'
/// "ALREADY TRACKED" rule in deliberation.rs for what the model does with
/// this. Nothing to combine (no history for this thread yet, the common
/// first-contact case) means the prompt is exactly what it always was --
/// deliberately unchanged in that case rather than an empty section.
/// The thread as the extraction model reads it: one place, so
/// `replay_export` rebuilds exactly what the live job sends.
pub(crate) fn extraction_thread(app_name: &str, title: &str, messages: &[crate::storage::Message], identities: &[String]) -> String {
    format!("Conversation in {app_name} with {title}:\n{}", format_thread(messages, identities))
}

/// The reader's own instructions for finding tasks, as the extraction
/// model reads them: what to ignore, what to watch for, and up to four
/// lessons that bear on this thread. Empty when there are none.
fn reader_rules_block(storage: &Storage, app_name: &str, thread: &str) -> String {
    let ignore = storage.list_instructions("ignore");
    let emphasize = storage.list_instructions("emphasize");
    let query: String = thread.chars().take(1_500).collect();
    let kinds: &[&str] = &["lesson", "preference"];
    let lessons = crate::procedural::lines_for_text(storage, &query, &crate::procedural::Want { app: Some(app_name), person_id: None, kinds: Some(kinds) }, 4, "tasks");
    reader_rules_text(
        &ignore.iter().map(|i| i.text.clone()).collect::<Vec<_>>(),
        &emphasize.iter().map(|i| i.text.clone()).collect::<Vec<_>>(),
        &lessons,
    )
}

pub(crate) fn reader_rules_text(ignore: &[String], emphasize: &[String], lessons: &[String]) -> String {
    let mut lines: Vec<String> = Vec::new();
    lines.extend(ignore.iter().filter(|t| !t.trim().is_empty()).take(20).map(|t| format!("- ignore: {}", t.trim())));
    lines.extend(emphasize.iter().filter(|t| !t.trim().is_empty()).take(20).map(|t| format!("- pay attention to: {}", t.trim())));
    lines.extend(lessons.iter().filter(|t| !t.trim().is_empty()).map(|t| format!("- lesson: {}", t.trim().trim_start_matches("- "))));
    if lines.is_empty() {
        return String::new();
    }
    let body: String = lines.join("\n").chars().take(1_800).collect();
    format!("THE READER'S OWN INSTRUCTIONS (follow them; not part of the conversation):\n{body}\n\n")
}

pub(crate) fn build_extraction_prompt(tracked: &[(String, String)], thread: &str) -> String {
    if tracked.is_empty() {
        return thread.to_string();
    }
    let mut p = String::from("ALREADY TRACKED (for judging repeats only -- not part of the conversation):\n");
    for (status, description) in tracked {
        p.push_str(&format!("- [{status}] {description}\n"));
    }
    p.push('\n');
    p.push_str(thread);
    p
}

/// Is this "conversation" just the app's own window, with no chat open?
///
/// WhatsApp titles its window `WhatsApp` when nothing is selected, and a
/// capture taken then is the chat list, not a conversation. Extraction
/// ran on it anyway and the prompt read, literally, "Conversation in
/// WhatsApp with \u{200e}WhatsApp:" -- from which the model produced
/// "Get an update from WhatsApp", a follow-up addressed to an
/// application, still sitting open on the reader's list from 6 Sep 2026.
///
/// The invisible left-to-right mark in that title is why it survived a
/// naive comparison, and why the row's avatar rendered blank: the first
/// character of the name was not a letter. `strip_invisibles` is the same
/// treatment `normalize_thread_title` already gives a thread title.
pub fn thread_is_the_app_itself(app_name: &str, site: Option<&str>, title: &str) -> bool {
    let clean = crate::conversations::strip_invisibles(title);
    let t = clean.trim();
    if t.is_empty() {
        return true;
    }
    let names = [Some(app_name), site];
    names.iter().flatten().any(|n| {
        let n = crate::conversations::strip_invisibles(n);
        let n = n.trim();
        !n.is_empty()
            && (t.eq_ignore_ascii_case(n)
                // "WhatsApp Web", "Messenger \u{00b7} Chats" and the like:
                // the app naming itself, with nobody on the other side.
                || t.strip_suffix(" Web").is_some_and(|h| h.eq_ignore_ascii_case(n))
                || t.strip_prefix(n).is_some_and(|rest| {
                    matches!(rest.trim_start_matches([' ', '\u{00b7}', '-', '|', '\u{2013}']).trim(), "" | "Web" | "Chats" | "Home")
                }))
    })
}

/// Does a thread contain anything a commitment could come from? An
/// incoming message of some length, or an outgoing one long enough to
/// state a plan -- never a lone chat-list preview or a one-word reply.
pub fn thread_has_substance(messages: &[crate::storage::Message]) -> bool {
    if messages.is_empty() {
        return false;
    }
    // A request is substantial however short it is.
    //
    // Length alone was standing in for meaning here, and it does not hold:
    // "Please share your resume" is twenty-four characters, one under the
    // old floor, so a real request was thrown away before the model ever
    // saw it (2026-08-28 -- the user watched activity get captured
    // and no task appear). "Send me the PDF" is fifteen. Requiring two
    // messages compounded it: a request arriving on its own could never
    // qualify, which is exactly how most of them arrive.
    //
    // `needs_reply` already recognises a request deterministically, so ask
    // that instead of counting characters. The length rules stay as the
    // fallback for messages that state something without asking.
    if messages
        .iter()
        .any(|m| m.direction == "incoming" && crate::resolution::needs_reply(&m.text))
    {
        return true;
    }
    // A promise the reader made is a commitment they now owe, and the
    // length rules below were throwing it away: "I will send you the
    // finished report tomorrow morning" is fifty-five characters, under
    // the sixty-character floor for outgoing text (eval, 2026-08-31).
    if messages
        .iter()
        .any(|m| m.direction == "outgoing" && crate::resolution::is_commitment(&m.text))
    {
        return true;
    }
    let incoming_substance = messages
        .iter()
        .any(|m| m.direction == "incoming" && m.text.chars().count() >= 25 && !crate::conversations::is_reaction_notice(&m.text));
    let outgoing_substance = messages.iter().any(|m| m.direction == "outgoing" && m.text.chars().count() >= 60);
    incoming_substance || outgoing_substance
}

/// The extractor's input for a structured thread: one line per message,
/// `[Sender] text`, with the reader's own messages as `[You]` -- exactly
/// the labelling the extraction prompt's owner rule (rule 5) keys off.
/// Raw event text could never guarantee that; the VoiceOver channel can.
///
/// `identities` (the reader's own known names, `Storage::get_self_identities`)
/// are rewritten wherever someone *else's* message names or `@`-mentions
/// them, so `mark_self_mentions` can turn "Arnav Dhawan" into "You"
/// the same way an outgoing message already is.
pub fn format_thread(messages: &[crate::storage::Message], identities: &[String]) -> String {
    let speaker = |m: &crate::storage::Message| match (m.direction.as_str(), m.sender.as_deref()) {
        ("outgoing", _) => "You".to_string(),
        (_, Some(s)) => s.to_string(),
        _ => "Unknown".to_string(),
    };
    messages
        .iter()
        .map(|m| {
            let who = speaker(m);
            // A reaction notice quotes the READER'S words -- hand the model
            // the fact, never the quote (`conversations::is_reaction_notice`).
            if crate::conversations::is_reaction_notice(&m.text) {
                return format!("[{who}] (reacted to your message)");
            }
            let text = mark_self_mentions(&m.text.replace('\n', " "), identities).0;
            match m.reply_to_text.as_deref().map(str::trim).filter(|q| !q.is_empty()) {
                Some(quoted) => {
                    let whom = quoted_speaker(messages, quoted, &speaker)
                        .map(|w| format!("{w}: "))
                        .unwrap_or_default();
                    let q = mark_self_mentions(&quoted.replace('\n', " "), identities).0;
                    format!("[{who}] (replying to {whom}\"{}\") {text}", clip_quote(&q))
                }
                None => format!("[{who}] {text}"),
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Who wrote the message a reply quotes, found among the same window.
///
/// The capture already knows this -- WhatsApp renders "Replying to You"
/// above the bubble and `parse_messages` stores the quoted text -- but
/// `format_thread` used to drop it, and that lost the single fact that
/// says which way a request ran.
///
/// The failure this closes, 25 Sep 2026: the reader wrote "admin se
/// check karle na tu", Ravi answered "Ha" quoting it, and the thread
/// reached the model as a bare `[You] ... / [Ravi Menon] Ha` with
/// another person's unrelated request sitting two lines above. The model
/// attached "Ha" to the wrong request, decided *Ravi* had asked the
/// reader to check with admin, and opened "Reply to Ravi Menon" for an
/// exchange the reader had just closed.
///
/// Matching is on the text alone -- a quote is rendered verbatim, and
/// WhatsApp truncates long ones, so a prefix counts. Nothing here reads
/// meaning; a name is only ever copied from a message that is already in
/// the window.
fn quoted_speaker(
    messages: &[crate::storage::Message],
    quoted: &str,
    speaker: &impl Fn(&crate::storage::Message) -> String,
) -> Option<String> {
    let needle = quoted.trim();
    if needle.chars().count() < 4 {
        return None;
    }
    // Latest first: a repeated line ("ok", "done") quotes the nearest one.
    messages
        .iter()
        .rev()
        .find(|m| {
            let t = m.text.trim();
            t == needle || t.starts_with(needle) || needle.starts_with(t)
        })
        .map(speaker)
}

/// A quoted line is context, not the message -- long enough to identify
/// what is being answered, short enough not to crowd it out.
fn clip_quote(text: &str) -> String {
    const MAX: usize = 90;
    if text.chars().count() <= MAX {
        return text.to_string();
    }
    let head: String = text.chars().take(MAX).collect();
    match head.rfind(' ') {
        Some(i) if i > MAX / 2 => format!("{}…", &head[..i]),
        _ => format!("{head}…"),
    }
}

/// Rewrites an `@mention` or bare name of one of the reader's own known
/// identities into "You" -- the same word their own outgoing lines are
/// already labelled with -- so the extraction model can recognise a
/// message that names the reader directly the same way it already
/// recognises one they spoke themselves.
///
/// A bug this closes, found 2026-09-03: a 3-person WhatsApp group had
/// "Harbour Cafe: @Arnav Dhawan hi" immediately followed by
/// "Harbour Cafe: Please share the new business model doc" --
/// genuinely addressed to the reader -- and it was never extracted as a
/// task, because `EXTRACTION_INSTRUCTIONS` rule 5 refuses anything with
/// no `"You:"`/`"Me:"` label anywhere in the window, and the model was
/// never told "Arnav Dhawan" *was* that label. The deterministic
/// relevance gate (`relevance::mentions_identity`) already knew this --
/// that's exactly why the model got called on this window at all -- but
/// that knowledge stopped at the gate and never reached the prompt.
///
/// Word-boundary matching mirrors `mentions_identity`'s own, so the two
/// never disagree about what counts as a real mention: "Kamran, can
/// you..." matches, "Kamrannath" (a different word entirely) does not.
/// Rewrites a mention of the reader's own identity to "You", and reports
/// whether a real identity mention was actually found. Callers that only
/// want the display text (`format_thread`, `best_source_line_index`'s
/// fuzzy scoring) use `.0` and ignore `.1`. `source_line_names_reader`
/// needs `.1` specifically: scanning the *rendered output* for the word
/// "you" can't tell a genuine mention of the reader apart from the
/// pronoun "you" already occurring naturally in someone else's sentence
/// to someone else. A bug found 2026-09-04 (a group chat):
/// "can you please ask the solana group? ... @QuietFalcon @DevKapoor"
/// verified as naming a reader who was neither tagged nor addressed,
/// purely because "you" is common English -- not because the message
/// named them at all.
fn mark_self_mentions(text: &str, identities: &[String]) -> (String, bool) {
    let mut out = text.to_string();
    let mut matched = false;
    for identity in identities {
        let name = identity.trim();
        if name.chars().count() < 3 {
            continue;
        }
        // "@Name" first, so the bare-name pass below doesn't leave a
        // dangling, unmatched "@" sitting in front of "You".
        let (next, hit) = replace_word(&out, &format!("@{name}"), "@You");
        out = next;
        matched = matched || hit;
        let (next, hit) = replace_word(&out, name, "You");
        out = next;
        matched = matched || hit;
    }
    (out, matched)
}

/// Word-boundary-aware find-and-replace, case-insensitive on the match
/// but preserving the surrounding text's own casing exactly. Reports
/// whether anything actually matched, since the caller may need that
/// signal independent of the (possibly unchanged) output text.
fn replace_word(haystack: &str, needle: &str, replacement: &str) -> (String, bool) {
    let lower_hay = haystack.to_lowercase();
    let lower_needle = needle.to_lowercase();
    if lower_needle.is_empty() {
        return (haystack.to_string(), false);
    }
    let mut result = String::new();
    let mut kept_up_to = 0;
    let mut from = 0;
    let mut matched = false;
    while let Some(pos) = lower_hay[from..].find(&lower_needle) {
        let start = from + pos;
        let end = start + lower_needle.len();
        let before_ok = start == 0 || !lower_hay[..start].chars().next_back().is_some_and(|c| c.is_alphanumeric());
        let after_ok = end >= lower_hay.len() || !lower_hay[end..].chars().next().is_some_and(|c| c.is_alphanumeric());
        if before_ok && after_ok {
            result.push_str(&haystack[kept_up_to..start]);
            result.push_str(replacement);
            kept_up_to = end;
            matched = true;
        }
        from = end;
    }
    result.push_str(&haystack[kept_up_to..]);
    (result, matched)
}

/// v8.5: schedules extraction for a thread that just gained messages --
/// deduped while queued and delayed by `CONVERSATION_EXTRACTION_DELAY_MS`.
pub fn schedule_conversation_extraction(storage: &Storage, conversation_id: &str) {
    let payload = serde_json::json!({ "conversation_id": conversation_id });
    if storage.has_queued_job(jobs::KIND_EXTRACT_CONVERSATION, &payload.to_string()) {
        return;
    }
    storage.enqueue_job_with_priority(
        jobs::KIND_EXTRACT_CONVERSATION,
        &payload,
        Some(jobs::now_ms() + CONVERSATION_EXTRACTION_DELAY_MS),
        jobs::PRIORITY_DERIVED,
    );
}

/// Same as `schedule_conversation_extraction` but with no delay -- for a
/// message that explicitly, urgently addressed Jelly (see
/// `contains_explicit_jelly_command`). The normal debounce exists to let
/// a request and its reply land in the same extraction batch; an
/// explicit "@jelly, do this" command already names its own moment and
/// gains nothing from waiting ~60s for it.
///
/// Deliberately skips the `has_queued_job` dedup `schedule_conversation_extraction`
/// uses: if a delayed job for this thread is already queued, this adds a
/// second, earlier-due one rather than trying to promote the existing
/// row. `claim_next_job` runs strictly in `run_after` order, so the
/// urgent one always fires first and advances the watermark; the
/// original delayed job then finds nothing new past it and is a no-op --
/// harmless, and simpler than plumbing a "reschedule sooner" update path
/// for what should be a rare double-fire.
pub fn schedule_conversation_extraction_now(storage: &Storage, conversation_id: &str) {
    let payload = serde_json::json!({ "conversation_id": conversation_id });
    // Asked for explicitly, so the reader is waiting on it.
    storage.enqueue_job_with_priority(
        jobs::KIND_EXTRACT_CONVERSATION,
        &payload,
        Some(jobs::now_ms()),
        jobs::PRIORITY_URGENT,
    );
}

/// The `extract_conversation` job handler: messages since the thread's
/// extraction watermark (with overlap), formatted as `[Sender] text`,
/// through the same extraction contract as the event-based pass. The
/// watermark only advances after a successful model call.
pub fn extract_conversation_now(app: &AppHandle, conversation_id: &str) -> Result<usize, deliberation::DeliberationError> {
    let storage = app.state::<Storage>();
    // Open loops switched off (Settings › Features, 2026-11-24): no new
    // promises are looked for; the watermark stays, so nothing is skipped.
    if !crate::user_features::open_loops_on(&storage) {
        return Ok(0);
    }
    let Some(conversation) = storage.get_conversation(conversation_id) else { return Ok(0) };
    let watermark = storage.get_conversation_extraction_ts(conversation_id);
    let mut messages = storage.get_messages_since(conversation_id, watermark.saturating_sub(CONVERSATION_EXTRACTION_OVERLAP_MS));
    if !messages.iter().any(|m| m.ts_utc > watermark) {
        // Nothing newer than the last extraction. Logged, because a run of
        // silent returns here is indistinguishable from extraction being
        // broken (2026-09-21: every job ended in ~5ms and nobody could
        // say why).
        println!("[tasks] {} [{}]: nothing new since the last extraction -- skipped", conversation.app_name, conversation.title);
        return Ok(0);
    }
    // Staleness gate: a conversation whose newest message is weeks old
    // mints only stale tasks -- "overdue by 11 days" the moment they're
    // created (2026-09-06, re-extraction regenerating ancient
    // WhatsApp tasks). A task that was already overdue before Jelly ever
    // saw it isn't a live commitment; skip the whole conversation. Also
    // cuts the clean-slate backlog sharply -- most old chats are here.
    let newest = messages.iter().map(|m| m.ts_utc).max().unwrap_or(0);
    if newest > 0 && jobs::now_ms() - newest > CONVERSATION_TOO_OLD_MS {
        storage.set_conversation_extraction_ts(conversation_id, newest);
        println!("[tasks] {} [{}]: newest message is older than the extraction window -- skipped", conversation.app_name, conversation.title);
        return Ok(0);
    }
    // Relevance gate (2026-08-26: a 60-message team discussion in a
    // group produced eleven tasks that were real requests aimed at other
    // people). A group thread where nobody named the reader gets no model
    // call at all -- see `relevance::thread_has_anything_for_me`.
    let identities = storage.get_self_identities();
    // Learned suppression: a source the user has repeatedly dismissed
    // and never completed from is not worth extracting -- the strongest
    // relevance signal there is, the user's own behaviour.
    if storage.learned_irrelevant_sources().iter().any(|(a, t)| {
        a.eq_ignore_ascii_case(&conversation.app_name)
            && t.eq_ignore_ascii_case(conversation.title.as_str())
    }) {
        storage.set_conversation_extraction_ts(conversation_id, messages.iter().map(|m| m.ts_utc).max().unwrap_or(watermark));
        println!("[tasks] {} [{}]: source learned-irrelevant from dismissals -- skipped", conversation.app_name, conversation.title);
        return Ok(0);
    }
    if !crate::relevance::thread_has_anything_for_me_in(
        &messages,
        &conversation.app_name,
        &conversation.title,
        storage.thread_is_group(&conversation.app_name, &conversation.title),
        &identities,
    ) {
        storage.set_conversation_extraction_ts(conversation_id, messages.iter().map(|m| m.ts_utc).max().unwrap_or(watermark));
        println!(
            "[tasks] {} [{}]: {} message(s), nothing addressed to the reader -- skipped",
            conversation.app_name,
            conversation.title,
            messages.len()
        );
        return Ok(0);
    }
    // Precision gate (2026-08-25: a one-line chat-list preview or the
    // reader's own "Okay" produced invented commitments). Only a thread
    // with something to extract *from* reaches the model: a request from
    // someone else, or a substantial statement by the reader.
    if !thread_has_substance(&messages) {
        storage.set_conversation_extraction_ts(conversation_id, messages.iter().map(|m| m.ts_utc).max().unwrap_or(watermark));
        println!("[tasks] {} [{}]: {} message(s), none substantial enough to hold a commitment -- skipped", conversation.app_name, conversation.title, messages.len());
        return Ok(0);
    }
    if messages.len() > MAX_THREAD_MESSAGES {
        messages = messages.split_off(messages.len() - MAX_THREAD_MESSAGES);
    }
    let last_ts = messages.iter().map(|m| m.ts_utc).max().unwrap_or(watermark);
    let last_event = messages.iter().rev().find_map(|m| m.source_event_id);
    let thread = extraction_thread(&conversation.app_name, &conversation.title, &messages, &identities);
    // See `EXTRACTION_INSTRUCTIONS`' "ALREADY TRACKED" rule -- the model
    // gets to judge repeats with real context (a different person, a
    // naturally recurring request) instead of a blind post-hoc similarity
    // check. A day's worth of history is enough for that judgment without
    // being the thing that gates insertion -- `maybe_insert`'s own,
    // narrower `has_recent_similar_task` still does that.
    let tracked = storage.tracked_tasks_for_thread(&conversation.app_name, &conversation.title, jobs::now_ms() - TRACKED_TASKS_CONTEXT_WINDOW_MS);
    // What they told Jelly to ignore or watch for, and the lessons from
    // tasks they removed (before, task finding never read either).
    let rules = reader_rules_block(&storage, &conversation.app_name, &thread);
    let prompt = format!("{rules}{}", build_extraction_prompt(&tracked, &thread));
    // An explicit "@jelly, add this" command in the reader's own message
    // routes through a dedicated bundling prompt instead of normal
    // commitment extraction -- see `contains_explicit_jelly_command`'s
    // doc comment for the real bug this closes.
    let is_explicit_command = messages.iter().any(|m| m.direction == "outgoing" && contains_explicit_jelly_command(&m.text));
    let tasks = if is_explicit_command {
        extract_command_task_from_content(&prompt, last_ts)?
    } else {
        extract_from_content(&prompt, last_ts)?
    };
    // Every thread's citation gets checked -- a group needs an explicit
    // mention/"you" to resolve *who* a line addresses; a 1:1 still needs
    // the cited incoming line to read as a genuine request, since the
    // other party's own commitment ("I'll send it") is not something
    // asked of the reader. See `source_line_names_reader`'s doc comment.
    // ONE group definition, shared with the relevance gate above, so
    // they can never disagree. An unset stored flag no longer means
    // "DM" -- for a channel app or a non-1:1 title it means "group",
    // which is what keeps the per-task gate on its "must name the
    // reader" path (see resolution::thread_is_group).
    let senders: Vec<Option<String>> = messages.iter().map(|m| m.sender.clone()).collect();
    let is_group = crate::resolution::thread_is_group(
        storage.thread_is_group(&conversation.app_name, &conversation.title),
        &conversation.app_name,
        &conversation.title,
        &senders,
    );
    // In a group we cannot tell an incoming task is the reader's without
    // knowing who the reader is. With no identities learned yet, the
    // only defensible source is the reader's OWN outgoing commitment --
    // never someone else's message. This is the backstop under the
    // classification: even a group misread as busy stays safe.
    if is_group && identities.is_empty() {
        println!(
            "[tasks] {} [{}]: group with no known identity -- only the reader's own commitments are eligible",
            conversation.app_name, conversation.title
        );
    }
    let mut inserted = 0;
    for extracted in tasks {
        // The reader asking for something is not the reader owing it.
        if echoes_a_request_the_reader_sent(&extracted.description, &messages) {
            println!("[tasks] dropped (the reader is the one asking): {:?}", extracted.description);
            continue;
        }
        // "Call @samr2110", "Reply to Kamran" -- a task to contact
        // YOURSELF is never a real task (2026-09-06: the reader's
        // own handle became a to-do). If the action targets one of the
        // reader's own identities, drop it.
        if task_targets_self(&extracted.description, &identities) {
            println!("[tasks] dropped (task targets the reader themselves): {:?}", extracted.description);
            continue;
        }
        if !source_line_names_reader(extracted.source_line.as_deref(), &messages, &identities, is_group) {
            println!(
                "[tasks] dropped (source line doesn't verifiably name the reader): {:?} <- {:?}",
                extracted.description, extracted.source_line
            );
            continue;
        }
        // Anchored to the real message this task's citation actually
        // points at, not `last_ts` (the whole batch's newest message).
        // A bug found 2026-09-04 (a group chat): extraction
        // is debounced and re-reads a 30-minute overlap, so a completing
        // reply ("Done Please check") sent well before extraction ever
        // ran often lands in the *same* batch as the request that spawned
        // the task -- and, being the newest message in it, used to become
        // `last_ts` itself. That made the task's own `created_at` equal
        // to or later than its own completing reply, which
        // `candidate_evidence`'s strictly-after boundary then silently
        // excluded forever: the one message that would have closed the
        // task could never again count as evidence for it.
        let created_at = best_source_line_index(extracted.source_line.as_deref(), &messages, &identities)
            .map(|idx| messages[idx].ts_utc)
            .unwrap_or(last_ts);
        // See `Task::source_site`'s doc comment -- a browser-captured
        // conversation's own URL (when the AX walk found one) says which
        // chat service this actually is, where `conversation.app_name`
        // ("Arc") can't.
        // URL host first (unambiguous), tab title second -- Arc often
        // captures a chat with no URL, and the title still names the
        // service ("WhatsApp", "Telegram"). Without the title fallback
        // those tasks showed only "Arc" (user report, 2026-09-06).
        let source_site = crate::conversations::site_from_url_or_title(
            conversation.url.as_deref(),
            &conversation.title,
        );
        if maybe_insert(app, &storage, extracted, last_event, None, &conversation.app_name, Some(&conversation.title), &thread, Some(created_at), source_site) {
            inserted += 1;
        }
    }
    // A freshly-inserted task can already have its own completion sitting
    // in this same extraction batch -- `structure_event_now` only ever
    // enqueues resolution reactively, when a *new* message arrives in a
    // thread that *already* has open tasks, so a task created just now
    // would otherwise wait for some future message before it's ever
    // checked at all, even with the evidence already right there.
    if inserted > 0 {
        crate::resolution::enqueue_resolution(&storage, conversation_id);
    }
    storage.set_conversation_extraction_ts(conversation_id, last_ts);
    println!("[tasks] conversation extraction {} [{}]: {} message(s) -> {inserted} task(s)", conversation.app_name, conversation.title, messages.len());
    Ok(inserted)
}

/// Session-close hook: enqueues an `extract_session` job (v8 §3). The
/// handler (`extract_session_now`) is now a retired no-op -- see its own
/// doc comment -- so this still runs (harmlessly) on every session close
/// but no longer does any extraction; kept rather than removing the
/// call site too, since nothing depends on this specific hook firing and
/// leaving it be is the smaller change.
/// The self-check's own verdict. `Uncertain` gets logged for review the
/// same as `Inaccurate` -- refuse to guess which bucket an unclear
/// verdict belongs in, same discipline as everywhere else in this
/// codebase, rather than silently defaulting to "fine, ignore it."
#[derive(Debug, PartialEq, Eq)]
enum DismissalVerdict {
    Accurate,
    Inaccurate,
    Uncertain,
}

fn parse_dismissal_classification(raw: &str) -> Option<(DismissalVerdict, String)> {
    let json: serde_json::Value = serde_json::from_str(raw.trim()).ok()?;
    let reason = json.get("reason").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
    let verdict = match json.get("accurate")? {
        serde_json::Value::Bool(true) => DismissalVerdict::Accurate,
        serde_json::Value::Bool(false) => DismissalVerdict::Inaccurate,
        serde_json::Value::String(s) if s.eq_ignore_ascii_case("uncertain") => DismissalVerdict::Uncertain,
        _ => return None,
    };
    (!reason.is_empty()).then_some((verdict, reason))
}

/// Enqueues the dismissal self-check -- fire-and-forget from
/// `commands::dismiss_task`, same dedup-by-payload pattern as
/// `resolution::enqueue_resolution`.
pub fn enqueue_dismissal_classification(storage: &Storage, task_id: &str) {
    let payload = serde_json::json!({ "task_id": task_id });
    if storage.has_queued_job(jobs::KIND_CLASSIFY_DISMISSAL, &payload.to_string()) {
        return;
    }
    storage.enqueue_job(jobs::KIND_CLASSIFY_DISMISSAL, &payload, None);
}

/// Phase 2 of the review pipeline: a dismissed task's own retrospective
/// self-check, run against the *full* extraction-time context
/// (`source_snippet`), not just the bare cited line -- see
/// `deliberation::DISMISSAL_CLASSIFICATION_INSTRUCTIONS`'s doc comment
/// for why a thinner slice would be vulnerable to exactly the kind of
/// error this session spent a long night chasing (an inversion that
/// reads as fine in isolation but isn't once the line before it is
/// visible). Fires once per dismissal, off the UI thread entirely -- this
/// never gates or delays the dismiss action itself.
///
/// This is a fact-check, never a preference judgment: `Accurate` means
/// "correct, the reader just didn't want it" (`correct_unwanted` --
/// exactly the bucket Phase 5's personalization layer is meant to read
/// from, once it exists); `Inaccurate` means a genuine extraction error,
/// logged into the same unified review queue `reopen_task` already feeds.
/// Sorts unclassified contact entries into people, brands and groups.
///
/// Runs from the same periodic tick as the reminder scan, in small
/// batches, and only ever touches rows still marked `unresolved` -- so it
/// is a one-time cleanup per contact that costs nothing once the list is
/// settled. Phone-number-shaped names never reach the model at all;
/// `Storage::people_needing_kind` resolves those by shape first.
///
/// A wrong answer here is asymmetric: mislabelling a real person as a
/// brand removes what Jelly knows about them from its reasoning, while
/// mislabelling a brand as unknown only leaves a little noise. The prompt
/// is told to prefer "unknown", and `unknown` is stored rather than
/// guessed at, so nothing is excluded on a coin flip.
pub fn classify_people_kinds(app: &AppHandle) {
    const BATCH: i64 = 20;
    let storage = app.state::<Storage>();
    let pending = storage.people_needing_kind(BATCH);
    if pending.is_empty() {
        return;
    }
    let rows: Vec<(usize, String)> = pending.iter().enumerate().map(|(i, (_, name))| (i, name.clone())).collect();
    let raw = match deliberation::classify_person_kinds(&rows) {
        Ok(r) => r,
        Err(e) => {
            println!("[people] kind classification unavailable: {}", e.0);
            return;
        }
    };
    let Ok(json) = serde_json::from_str::<serde_json::Value>(raw.trim()) else {
        println!("[people] kind classification: unparseable response");
        return;
    };
    let items = json.get("items").and_then(|v| v.as_array()).cloned().unwrap_or_default();
    let mut settled = 0;
    for item in items {
        let Some(idx) = item.get("row_index").and_then(|v| v.as_u64()).map(|v| v as usize) else { continue };
        let Some(kind) = item.get("kind").and_then(|v| v.as_str()) else { continue };
        if !matches!(kind, "person" | "brand" | "group" | "unknown") {
            continue;
        }
        let Some((id, name)) = pending.get(idx) else { continue };
        storage.set_person_kind(id, kind);
        settled += 1;
        println!("[people] {name:?} -> {kind}");
    }
    println!("[people] classified {settled} of {} pending contact(s)", pending.len());
}

pub fn classify_dismissal_now(app: &AppHandle, task_id: &str) -> Result<(), deliberation::DeliberationError> {
    let storage = app.state::<Storage>();
    let Some(task) = storage.get_task(task_id) else { return Ok(()) };
    if task.status != "dismissed" {
        return Ok(());
    }
    let prompt = format!("TASK: {}\n\nCONTEXT: {}", task.description, task.source_snippet);
    let raw = deliberation::classify_dismissal(&prompt)?;
    let Some((verdict, reason)) = parse_dismissal_classification(&raw) else {
        println!("[tasks] dismissal classification: unparseable response for {task_id}: {raw:?}");
        return Ok(());
    };
    match verdict {
        DismissalVerdict::Accurate => {
            storage.set_dismissal_classification(task_id, "correct_unwanted", &reason);
            // Keep the "right, but not wanted" dismissals for training.
            //
            // This is the most valuable signal the system produces about
            // what the reader actually cares about, and it was the one
            // being thrown away: `genuine_error` and `uncertain` both log
            // a review signal (which `backfill_training_from_review_signals`
            // turns into training rows), while `correct_unwanted` wrote
            // the classification and stopped there.
            //
            // The distinction matters for what it teaches. A
            // `genuine_error` says the extractor was WRONG -- that this
            // was never a task. A `correct_unwanted` says it was right
            // and the reader still didn't want it, which is the whole
            // question a group ask poses: real, addressed to everyone,
            // and not the reader's to act on. Labelled `"explicit"`
            // because the dismissal is the reader's own action, not the
            // model auditing itself -- `model_audit` rows are teacher
            // output and must never end up in an eval set beside these.
            //
            // Deliberately NOT logged as a review signal: nothing here
            // needs the user's attention a second time. They already
            // made the decision; this only records it.
            let input = serde_json::json!({
                "task": task.description,
                "context": task.source_snippet,
                "app": task.source_app_name,
                "window": task.source_window_title,
                "source_line": task.source_line,
            })
            .to_string();
            let label = serde_json::json!({ "surface": false, "why": reason }).to_string();
            storage.record_training_example(&crate::storage::TrainingExample {
                kind: "surface_decision",
                app_name: Some(&task.source_app_name),
                conversation_id: None,
                task_id: Some(&task.id),
                input_json: &input,
                model_output: None,
                model_id: Some(crate::openai::MODEL),
                prompt_version: None,
                trace_json: None,
                label_json: &label,
                label_source: "explicit",
                provenance: Some("user dismissed a correctly-extracted task"),
            });
        }
        DismissalVerdict::Inaccurate => {
            storage.set_dismissal_classification(task_id, "genuine_error", &reason);
            storage.log_review_signal(
                "dismissed_error", task_id, &task.description, task.source_line.as_deref(),
                &task.source_app_name, task.source_window_title.as_deref(), Some(&reason), None,
            );
        }
        DismissalVerdict::Uncertain => {
            storage.set_dismissal_classification(task_id, "uncertain", &reason);
            storage.log_review_signal(
                "dismissed_error", task_id, &task.description, task.source_line.as_deref(),
                &task.source_app_name, task.source_window_title.as_deref(), Some(&format!("uncertain: {reason}")), None,
            );
        }
    }
    println!("[tasks] dismissal classification for {task_id:?}: {verdict:?} -- {reason}");
    Ok(())
}

pub fn spawn_task_extraction(app: &AppHandle, session_id: String, app_name: String, started_at: i64, ended_at: i64) {
    let storage = app.state::<Storage>();
    let payload = serde_json::json!({
        "session_id": session_id,
        "app_name": app_name,
        "started_at": started_at,
        "ended_at": ended_at,
    });
    storage.enqueue_job(jobs::KIND_EXTRACT_SESSION, &payload, None);
    // Summarising is NOT enqueued here. It used to be, at session close,
    // and that threw away the one thing a delay buys: knowing whether the
    // session mattered. See `consolidate_old_sessions`.
}

/// The `extract_session` job handler -- retired (kept as a documented
/// no-op, not removed, so a job already enqueued on an older build, or
/// still enqueued by `spawn_task_extraction` at a session-close callsite
/// nobody's touched, harmlessly drains instead of erroring or reviving
/// this behavior).
///
/// A report, 2026-09-04: "Share Netflix password with Kabir"
/// -- backwards (the reader asked *for* the password; Kabir sent it)
/// -- extracted through here with a why-panel quoting raw, unrelated
/// sidebar/chat-list text glued together from across the whole session,
/// not the actual conversation. Root cause was structural, not a one-off:
/// this was v8 §3's original session-close extractor, built before v8.5's
/// per-conversation pipeline (`extract_conversation_now`) existed, and
/// never retired once that pipeline could do the same job properly.
/// Concretely worse on every axis that matters here:
///
/// - **Content quality**: `get_session_content_sample` was built to feed
///   `capture.rs`'s session-title summarizer (a 5-row, best-effort
///   sample) -- reused here as extraction input, with no separation
///   between contacts/threads and no `structured = 0` filter, so it could
///   (and did) pull in other conversations' sidebar preview text as if it
///   were all one thread. `extract_conversation_now` reads real,
///   per-conversation `Message` rows instead.
/// - **Verification**: this loop went straight from the model's raw
///   output to `maybe_insert`, with neither of `extract_conversation_now`'s
///   guards (`echoes_a_request_the_reader_sent`, `source_line_names_reader`)
///   -- exactly the ones that would have caught this inversion.
/// - **Coverage**: nothing left uncovered by retiring it.
///   `extract_conversation_now` already fires in real time on every new
///   message (`schedule_conversation_extraction`, from
///   `structure_event_now`) well before any session closes, and
///   `run_extraction_pass` already exists as a periodic catch-all for
///   content that never made it into structured messages at all -- see
///   `Storage::get_events_since_for_apps`'s `structured = 0` filter,
///   which this function never had.
pub fn extract_session_now(
    _app: &AppHandle,
    _session_id: &str,
    _app_name: &str,
    _started_at: i64,
    _ended_at: i64,
) -> Result<(), deliberation::DeliberationError> {
    Ok(())
}

/// Global lock so a slow-running catch-all pass can never overlap with a
/// second one started by the next checkpoint tick before the first
/// finishes -- `try_lock` (not `lock`) so a tick that finds it already
/// held just skips this cycle rather than queuing up behind it.
static EXTRACTION_PASS_RUNNING: Mutex<()> = Mutex::new(());

/// Catch-all periodic pass for long-running sessions that never close
/// (e.g. Slack left open all day) -- called from `capture.rs`'s `run_loop`
/// checkpoint tick, same spot `maybe_auto_purge` already runs from. Unlike
/// that function, the actual work here (potentially several Deliberation
/// calls) is real background-thread work, not a quick DB operation, so
/// this only does a cheap throttle check synchronously and spawns a
/// thread for everything else -- never blocks the capture loop the way a
/// multi-second `maybe_auto_purge`-style synchronous call would.
/// A task's deadline may pass by this much before it's aged out of the
/// active list -- a little slack for "due today" items still worth
/// doing this evening, but a week-old deadline is objectively over.
const STALE_GRACE_MS: i64 = 36 * 3_600_000;

/// A conversation whose newest message is older than this is not worth
/// extracting tasks from -- anything it asked for is long past, and
/// re-extracting it (clean slate, or a late capture) only mints tasks
/// that are born overdue.
const CONVERSATION_TOO_OLD_MS: i64 = 21 * 24 * 3_600_000;

pub fn maybe_run_extraction_pass(app: &AppHandle, storage: &Storage) {
    // Time-awareness: retire tasks whose deadline is well past. Cheap
    // (one indexed UPDATE), runs on the same tick as extraction.
    let aged = storage.age_out_stale_tasks(jobs::now_ms(), STALE_GRACE_MS);
    if aged > 0 {
        println!("[tasks] aged out {aged} task(s) whose deadline has passed");
    }
    // Learned relevance: retire open tasks from sources the user keeps
    // dismissing (>=3 dismissed, 0 completed). Jelly believes the user.
    if storage.dismiss_page_titled_reply_loops_once(jobs::now_ms()) > 0 {
        let _ = app.emit("tasks-changed", ());
    }
    let (convs, loops) = storage.forget_label_and_assistant_chats_once(jobs::now_ms());
    if convs + loops > 0 {
        println!("[tasks] removed {convs} chat(s) that were not with a person and dismissed {loops} loop(s)");
        let _ = app.emit("tasks-changed", ());
    }
    // Rosters that held an event name as a person (2026-11-09), then the
    // loops from those calls named, then recent calls' notes written again
    // with the right people.
    let repaired = storage.fix_meeting_rosters_once();
    if !repaired.is_empty() {
        println!("[tasks] repaired the roster of {} call(s)", repaired.len());
        let recent = jobs::now_ms() - 3 * 86_400_000;
        for n in storage.list_meeting_notes(200).into_iter().filter(|n| repaired.contains(&n.id) && n.ended_at.is_some_and(|e| e > recent)) {
            storage.clear_meeting_summary(&n.id);
            storage.enqueue_job(jobs::KIND_SUMMARISE_MEETING, &serde_json::json!({ "id": n.id }), None);
        }
    }
    let named = storage.name_call_loops_once(&crate::notch::user_first_name(storage));
    if named > 0 {
        println!("[tasks] named the person on {named} loop(s) from one-on-one calls");
        let _ = app.emit("tasks-changed", ());
    }
    let (convs, loops) = storage.forget_own_app_reads_once(jobs::now_ms());
    if convs + loops > 0 {
        println!("[tasks] removed {convs} conversation(s) and dismissed {loops} loop(s) read off another Smart Jelly window");
        let _ = app.emit("tasks-changed", ());
    }
    let (copies, loops) = storage.forget_banner_copies_of_group_lines_once(jobs::now_ms());
    if copies + loops.len() > 0 {
        println!("[tasks] removed {copies} WhatsApp group line(s) a banner had filed as a private chat, dismissed {} loop(s)", loops.len());
        for id in &loops {
            crate::dream::forget_loop(storage, id);
        }
        let _ = app.emit("tasks-changed", ());
    }
    let (cleared, dismissed) = storage.reread_x_chats_once(jobs::now_ms());
    if cleared + dismissed > 0 {
        println!("[tasks] X chats read with guessed senders: cleared {cleared} message(s) to read again, dismissed {dismissed} loop(s)");
        let _ = app.emit("tasks-changed", ());
    }
    let reopened = storage.reopen_wrongly_retired_meetings_once(jobs::now_ms());
    if reopened > 0 {
        println!("[tasks] put back {reopened} booked meeting(s) the untitled-source rule had retired");
        let _ = app.emit("tasks-changed", ());
        crate::meeting_helper::ensure_prep_for_upcoming(app);
    }
    for (app_name, thread) in storage.learned_irrelevant_sources() {
        let retired = storage.retire_tasks_from_source(&app_name, &thread, jobs::now_ms());
        if retired > 0 {
            println!("[tasks] learned {app_name} [{thread}] is not for the reader -- retired {retired} open task(s)");
        }
    }
    let last_run = storage.get_int_setting("last_task_extraction_run_ts", 0);
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("system clock before UNIX epoch")
        .as_millis() as i64;
    if now - last_run < EXTRACTION_PASS_THROTTLE_MS {
        return;
    }
    // The throttle timestamp is written by `run_extraction_pass` only
    // once it actually holds the pass lock -- writing it here, before the
    // spawned thread's `try_lock`, meant a tick that lost the lock still
    // burned the whole 30-minute window doing nothing.
    run_extraction_pass_now(app);
}

/// How far back a manual "Scan now" looks, *regardless* of where the
/// incremental watermark sits -- a bug found in use: the watermark only
/// ever moves forward, so content that was genuinely captured but fell
/// outside `task_source_apps`/`task_source_sites` *at the time* (e.g. a
/// site toggle turned on only after other, unrelated activity had already
/// pushed the watermark past it) was permanently unreachable -- even a
/// manual scan, which only ever looked *forward* from the same watermark,
/// could never see it again. A manual trigger's whole point is "check
/// recent history right now," not "continue exactly where the ambient
/// scanner left off," so it gets its own fixed lookback window instead.
const MANUAL_SCAN_LOOKBACK_MS: i64 = 3 * 3_600_000;

/// Real, honest feedback from a scan -- replaces the previous fire-and-
/// forget silence, where "Scan now" gave no signal at all about whether it
/// found nothing, errored, or never even ran (e.g. Ollama unreachable).
/// Every field here is something a user or a future debugging session
/// needs to be able to tell apart; collapsing them into a single boolean
/// would recreate the exact "why didn't anything happen" blindness this
/// was built to fix.
#[derive(Clone, serde::Serialize)]
pub struct ExtractionScanResult {
    /// Renamed from `ollama_available` 2026-09-12: there is no local
    /// backend any more, so this means "a reasoning backend is configured".
    pub backend_available: bool,
    /// Which Ollama model actually answered (`deliberation::resolve_model`),
    /// or `None` when Ollama is up but has nothing pulled -- a distinct,
    /// real failure mode from "Ollama not running" that used to look
    /// identical (both silent).
    pub model: Option<String>,
    pub events_scanned: usize,
    pub batches_processed: usize,
    pub tasks_found: usize,
    /// Batches whose model call failed outright. The pass stops at the
    /// first one and leaves the watermark before it, so nothing is skipped.
    pub errors: usize,
}

/// The automatic, throttled path -- always continues from the stored
/// watermark, never re-scans older content that's already been checked.
/// Fire-and-forget on its own thread (unlike the manual path below): this
/// runs from `capture.rs`'s checkpoint tick, which must never block on a
/// potentially multi-Deliberation-call scan. The result is only logged,
/// not surfaced anywhere -- nothing in the UI is waiting on it.
pub fn run_extraction_pass_now(app: &AppHandle) {
    let app_handle = app.clone();
    std::thread::spawn(move || {
        let result = run_extraction_pass(&app_handle, None);
        println!(
            "[tasks] automatic scan: backend_available={} model={:?} events={} batches={} tasks_found={} errors={}",
            result.backend_available, result.model, result.events_scanned, result.batches_processed, result.tasks_found, result.errors
        );
    });
}

/// The Tasks view's manual "Scan now" -- see `MANUAL_SCAN_LOOKBACK_MS`'s
/// doc comment for why this can't just reuse the automatic path's
/// watermark. Deliberately synchronous (no thread spawn): a user clicking
/// this is explicitly asking to wait for a real answer, and the Tauri
/// command calling this already runs off the main thread, so blocking
/// here for the few seconds a scan takes is the right trade for turning
/// silence into an actual, honest result.
pub fn run_extraction_pass_with_lookback(app: &AppHandle) -> ExtractionScanResult {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("system clock before UNIX epoch")
        .as_millis() as i64;
    let mut result = run_extraction_pass(app, Some(now - MANUAL_SCAN_LOOKBACK_MS));
    // The pass above only ever looks at raw `events` -- it has nothing to
    // say about a chat thread whose messages are already sitting in the
    // structured `messages` table (see `Storage::
    // conversations_with_pending_extraction`'s doc comment for the real
    // gap this closes: capture being off must not block re-processing
    // what has already been captured). Run those through the same
    // `extract_conversation_now` the ambient pipeline uses, folding the
    // counts in so "Scan now" reports one honest total either way.
    let storage = app.state::<Storage>();
    for conversation_id in storage.conversations_with_pending_extraction() {
        let messages_considered = storage.get_messages_since(&conversation_id, storage.get_conversation_extraction_ts(&conversation_id)).len();
        match extract_conversation_now(app, &conversation_id) {
            Ok(found) => {
                result.batches_processed += 1;
                result.tasks_found += found;
                result.events_scanned += messages_considered;
            }
            Err(e) => {
                println!("[tasks] manual scan: conversation extraction failed for {conversation_id}: {}", e.0);
                result.errors += 1;
            }
        }
    }
    result
}

/// The actual catch-all pass. `since_override`, when set, looks back at
/// least that far regardless of the stored watermark (see
/// `run_extraction_pass_with_lookback`) -- content in the overlap between
/// the override and the old watermark may get re-scanned, but
/// `has_similar_open_task`'s dedup check already exists specifically to
/// make seeing the same content more than once harmless, so this is a
/// safe trade for "a widened scope isn't permanently blind to the past."
/// `EXTRACTION_PASS_RUNNING` applies either way, so a manual trigger can't
/// overlap with an already-running scheduled pass -- returns a zeroed
/// result in that case rather than blocking, since the run it collided
/// with will report its own real result.
/// One conversation's worth of consecutive captures: same app *and* same
/// window title (a WhatsApp contact, a Slack channel, a mail subject) --
/// the unit the model sees per call. See `group_into_conversations`.
struct ConversationBatch {
    app_name: String,
    window_title: Option<String>,
    contents: Vec<String>,
    last_event_id: i64,
    first_ts: i64,
    last_ts: i64,
}

/// Splits chronologically-ordered events into per-conversation batches:
/// a new batch starts whenever the app or the window title changes. The
/// old grouping was per-app only, so an afternoon of switching between
/// three WhatsApp chats became one 9KB blob with the threads interleaved
/// -- and, with one task per model call, at most one task total.
fn group_into_conversations(events: &[crate::storage::Event]) -> Vec<ConversationBatch> {
    let mut batches: Vec<ConversationBatch> = Vec::new();
    for event in events {
        let same = batches
            .last()
            .is_some_and(|b| b.app_name == event.app_name && b.window_title == event.window_title);
        if same {
            let b = batches.last_mut().expect("checked above");
            b.contents.push(event.content.clone());
            b.last_event_id = event.id;
            b.last_ts = event.ts_utc;
        } else {
            batches.push(ConversationBatch {
                app_name: event.app_name.clone(),
                window_title: event.window_title.clone(),
                contents: vec![event.content.clone()],
                last_event_id: event.id,
                first_ts: event.ts_utc,
                last_ts: event.ts_utc,
            });
        }
    }
    batches
}

fn run_extraction_pass(app: &AppHandle, since_override: Option<i64>) -> ExtractionScanResult {
    let mut result = ExtractionScanResult {
        backend_available: false,
        model: None,
        events_scanned: 0,
        batches_processed: 0,
        tasks_found: 0,
        errors: 0,
    };

    let Ok(_guard) = EXTRACTION_PASS_RUNNING.try_lock() else {
        return result;
    };
    let storage = app.state::<Storage>();
    if !crate::user_features::open_loops_on(&storage) {
        result.backend_available = true;
        return result;
    }
    if since_override.is_none() {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("system clock before UNIX epoch")
            .as_millis() as i64;
        storage.set_int_setting("last_task_extraction_run_ts", now);
    }
    result.backend_available = deliberation::is_available();
    if !result.backend_available {
        return result;
    }
    // `result.model` used to name the chosen Ollama model, and gated the
    // whole scan on one being installed. With no local backend there is
    // one model and it is named by `openai::MODEL`; a missing key is
    // already caught by the `is_available` check just above.
    result.model = Some(crate::openai::MODEL.to_string());
    let stored_watermark = storage.get_int_setting("last_task_extraction_watermark_ts", 0);
    let watermark = since_override.map(|o| o.min(stored_watermark)).unwrap_or(stored_watermark);
    let apps = storage.get_task_source_apps();
    let sites = storage.effective_task_source_sites();
    let events = storage.get_events_since_for_apps(watermark, &apps, &sites, EXTRACTION_BATCH_EVENT_LIMIT);
    result.events_scanned = events.len();
    if events.is_empty() {
        return result;
    }

    // One model call per conversation (`group_into_conversations`), each
    // reconstructed once from its overlapping captures
    // (`build_conversation`). The watermark only advances over batches
    // whose model call succeeded: on the first failure the pass stops
    // and the next pass resumes from that batch, instead of the old
    // behaviour of marking everything in the window as "checked" even
    // when Ollama fell over halfway through.
    let mut new_watermark = watermark;
    for batch in group_into_conversations(&events) {
        let refs: Vec<&str> = batch.contents.iter().map(String::as_str).collect();
        let conversation = build_conversation(&refs);
        if conversation.trim().is_empty() {
            new_watermark = new_watermark.max(batch.last_ts);
            continue;
        }
        result.batches_processed += 1;
        // A browser capture carries its page address as a "URL:" line;
        // that names the site the same way the conversation pipeline's
        // stored URL does. Without it a Gmail tab's tasks said "Google
        // Chrome" (2026-10-05).
        let source_site = Storage::is_browser_app(&batch.app_name)
            .then(|| {
                let url = batch.contents.iter().find_map(|c| {
                    c.lines().find_map(|l| l.trim().strip_prefix("URL:").map(str::trim))
                });
                crate::conversations::site_from_url_or_title(url, batch.window_title.as_deref().unwrap_or(""))
            })
            .flatten();
        match extract_from_content(&conversation, batch.last_ts) {
            Ok(tasks) => {
                for extracted in tasks {
                    if maybe_insert(
                        app,
                        &storage,
                        extracted,
                        Some(batch.last_event_id),
                        None,
                        &batch.app_name,
                        batch.window_title.as_deref(),
                        &conversation,
                        Some(batch.last_ts),
                        source_site,
                    ) {
                        result.tasks_found += 1;
                    }
                }
                new_watermark = new_watermark.max(batch.last_ts);
            }
            Err(e) => {
                result.errors += 1;
                println!(
                    "[tasks] extraction failed for {} [{:?}] (batch starting {}): {}",
                    batch.app_name, batch.window_title, batch.first_ts, e.0
                );
                break;
            }
        }
    }

    // Never regresses the stored watermark, even if this particular
    // pass's own effective start (`watermark`, possibly widened by
    // `since_override`) was earlier than it -- a lookback re-scan
    // finding only already-covered content must not make the
    // *automatic* pass redundantly re-check that same range next time.
    storage.set_int_setting("last_task_extraction_watermark_ts", new_watermark.max(stored_watermark));
    result
}

/// The reminder scheduler -- called periodically from `lib.rs`'s `setup()`
/// (a dedicated thread, not the capture loop's own tick, so reminders
/// still fire even if the user has paused/stopped observation -- an
/// already-tracked task doesn't stop being overdue just because capture is
/// off). Fires both a lightweight OS notification (in case the user isn't
/// looking at their screen right now) and the in-overlay reminder card
/// (the actual interactive Done/Snooze/Ask-Jelly surface) for every
/// genuinely overdue task, rather than gating the card behind "only if the
/// overlay already happens to be open" -- that would mean the
/// purpose-built reminder UI almost never actually shows.
/// Phase 3.1: collapses a person's differently-worded values for one fact
/// type into a single canonical form.
///
/// Only groups where the same person has more than one value for a type
/// are ever sent, and a group is examined once -- clustering fills
/// `canonical_value`, which removes it from the query. So this is a no-op
/// on a settled graph rather than a recurring cost. Two groups at a time,
/// because nothing here is urgent and the cadence is five minutes.
///
/// `user_confirmed` facts are excluded by the query: a human has stated
/// the value and a model has no business regrouping it.
/// Below this many captures a day is not worth a summary.
const MIN_CAPTURES_TO_SUMMARISE: usize = 4;
/// Captures sampled across a day for one summary prompt.
const CAPTURES_PER_SUMMARY: usize = 20;

/// Phase 4 Stage 3: consolidates finished days into lasting records.
///
/// Runs on a delay rather than at session close. Waiting is not merely
/// safer, it is more informative: by now it is known whether a day
/// produced a task, and a day's sessions can be merged into one record
/// instead of several fragments competing in the retrieval index.
///
/// Additive -- it writes a summary and never touches the captures it read.
/// Extraction and resolution are unaffected, and both have long since
/// finished by the time this runs.
pub fn consolidate_old_sessions(app: &AppHandle) {
    let storage = app.state::<Storage>();
    // One day per pass: nothing here is urgent, and a burst of model calls
    // is exactly what this design exists to avoid.
    for day in storage.session_days_needing_summary(crate::storage::SUMMARISE_AFTER_MS, 1) {
        let (titles, excerpts) =
            storage.day_captures(&day.kind, day.started_at, day.ended_at, CAPTURES_PER_SUMMARY);
        let ref_id = format!("{}|{}", day.day, day.kind);
        if excerpts.len() < MIN_CAPTURES_TO_SUMMARISE {
            // Recorded as considered-and-empty so it is not re-examined
            // every pass forever.
            storage.record_summary(
                "day", &ref_id, Some(&day.app_name), None,
                "", day.started_at, day.ended_at, 0,
            );
            continue;
        }
        let label = format!("{} ({})", day.kind, day.day);
        match crate::deliberation::summarise_session(&label, &titles, &excerpts) {
            Ok(raw) => {
                let text = crate::deliberation::parse_session_summary(&raw).unwrap_or_default();
                storage.record_summary(
                    "day",
                    &ref_id,
                    Some(&day.app_name),
                    titles.first().map(String::as_str),
                    &text,
                    day.started_at,
                    day.ended_at,
                    excerpts.len() as i64,
                );
                if text.is_empty() {
                    println!("[summary] {ref_id}: nothing substantive across {} session(s)", day.session_count);
                } else {
                    println!(
                        "[summary] {ref_id}: {} session(s), {} task(s) produced -- {}",
                        day.session_count,
                        day.produced_tasks,
                        text.chars().take(80).collect::<String>()
                    );
                }
            }
            Err(e) => println!("[summary] {ref_id} failed: {}", e.0),
        }
    }
}

/// Phase 4 Stage 3: puts the semantic layer into the vector index.
///
/// Until now only *episodic* rows were embedded -- individual screen
/// captures. So Jelly could search what it had seen far better than what
/// it knew: "who do I work with on payments?" had to find a capture that
/// happened to say so, because the person graph that answers it directly
/// was not searchable at all.
///
/// Summaries go in for the same reason, and for one more: once a capture's
/// raw text is eventually dropped, its summary is the only thing left that
/// can be found.
pub fn embed_semantic_layer(app: &AppHandle) {
    let storage = app.state::<Storage>();
    let vectors = app.state::<VectorStore>();

    let pending = storage.summaries_needing_embedding(20);
    if !pending.is_empty() {
        let texts: Vec<String> = pending.iter().map(|(_, t)| t.clone()).collect();
        match crate::openai::embed_batch(&texts) {
            Ok(vecs) => {
                let mut done = Vec::new();
                for ((id, text), v) in pending.iter().zip(vecs) {
                    let row = vec![(text.clone(), v)];
                    if crate::rt::block_on(
                        vectors.replace_questions("summary", &id.to_string(), &row),
                    )
                    .is_ok()
                    {
                        done.push(*id);
                    }
                }
                if !done.is_empty() {
                    // Marked only for the ones that actually landed -- the
                    // seed of 2026-09-14 marked 2,546 events embedded over
                    // an empty index by doing the opposite.
                    storage.mark_summaries_embedded(&done, crate::jobs::now_ms());
                    println!("[semantic] indexed {} summary(ies)", done.len());
                }
            }
            Err(e) => println!("[semantic] summary embedding failed: {}", e.0),
        }
    }

    // Then what the reader asked Jelly to keep in their own words: notes,
    // the cards shown during calls, and meeting notes. Until 2026-10-02
    // none of it was in the index, so "what did I write down about the
    // Acme budget?" found nothing however plainly the note said it.
    let notes = storage.notes_needing_index(20);
    if !notes.is_empty() {
        let texts: Vec<String> = notes.iter().map(|n| n.text.clone()).collect();
        match crate::openai::embed_batch(&texts) {
            Ok(vecs) => {
                let mut n = 0;
                for (note, v) in notes.iter().zip(vecs) {
                    let row = vec![(note.text.clone(), v)];
                    if crate::rt::block_on(vectors.replace_questions(note.kind, &note.id, &row)).is_ok() {
                        storage.mark_note_indexed(note.kind, &note.id, &note.hash);
                        n += 1;
                    }
                }
                println!("[semantic] indexed {n} note(s), call card(s) and meeting(s)");
            }
            Err(e) => println!("[semantic] note embedding failed: {}", e.0),
        }
    }

    // Then the person graph. Re-embedded rather than tracked as dirty:
    // there are tens of people, not thousands, and a stale blurb is worse
    // than a cheap rewrite.
    let people = storage.people_for_semantic_index(60);
    if people.is_empty() {
        return;
    }
    let texts: Vec<String> = people.iter().map(|(_, t)| t.clone()).collect();
    match crate::openai::embed_batch(&texts) {
        Ok(vecs) => {
            let mut n = 0;
            for ((pid, text), v) in people.iter().zip(vecs) {
                let row = vec![(text.clone(), v)];
                if crate::rt::block_on(vectors.replace_questions("person", pid, &row)).is_ok() {
                    n += 1;
                }
            }
            println!("[semantic] indexed {n} person blurb(s)");
        }
        Err(e) => println!("[semantic] person embedding failed: {}", e.0),
    }
}

/// Classifies world statuses the digest left unlabelled.
///
/// The digest sets `status_kind`/`status_until` as it writes, so this is a
/// no-op on a healthy graph. It exists because those two fields are what
/// keep the morning briefing from repeating an expired status, and a row
/// that slips through unlabelled would silently rejoin the old behaviour.
pub fn classify_world_statuses(app: &AppHandle) {
    let storage = app.state::<Storage>();
    let pending = storage.statuses_needing_classification(25);
    if pending.is_empty() {
        return;
    }
    match crate::deliberation::classify_statuses(&pending) {
        Ok(raw) => {
            let classes = crate::deliberation::parse_status_classes(&raw);
            for (id, kind, until) in &classes {
                storage.set_status_class(*id, kind, *until);
            }
            println!("[world] classified {} status(es)", classes.len());
        }
        Err(e) => println!("[world] status classification failed: {}", e.0),
    }
}

/// Reads relationships out of new day summaries.
///
/// Two at a time, because nothing here is urgent and a summary that
/// states no relationships -- most of them -- costs a call to discover
/// that. It is marked as examined either way, so a quiet day is not
/// re-read forever.
/// Reads relationships out of meeting transcripts.
///
/// Where the relationships actually are. A day summary states what
/// happened; the conversation states who works with whom, what belongs to
/// what, who is at which company. Live on 2026-09-19 the world model held
/// 153 entities and 7 relationships between them, because summaries were
/// the only thing ever read.
///
/// One at a time, and marked as read either way -- most conversations
/// state no relationship at all, and discovering that costs a call.
pub fn extract_edges_from_meetings(app: &AppHandle) {
    let storage = app.state::<Storage>();
    let pending = storage.meetings_needing_edges(1);
    if pending.is_empty() {
        return;
    }
    let names = storage.entity_names();
    for (id, transcript) in pending {
        let lower = transcript.to_lowercase();
        // Only the entities this transcript actually names. Sending all
        // 153 for a call that mentions three is most of the prompt.
        let present: Vec<String> = names
            .iter()
            .filter(|n| n.len() > 3 && lower.contains(&n.to_lowercase()))
            .cloned()
            .collect();
        if present.len() < 2 {
            storage.mark_meeting_edges_scanned(&id);
            continue;
        }
        // Transcripts run long; the extractor is given the passage, not
        // the hour. The opening is where a call says who is on it and
        // what it is about.
        let passage: String = transcript.chars().take(6_000).collect();
        match crate::deliberation::extract_entity_edges(&passage, &present) {
            Ok(raw) => {
                let edges = crate::deliberation::parse_entity_edges(&raw, &present, &passage);
                let mut kept = 0;
                for (subj, obj, rel, ev) in edges {
                    if storage.record_entity_edge(&subj, &obj, &rel, &ev, "meeting", &id) {
                        kept += 1;
                    }
                }
                if kept > 0 {
                    println!("[world] {kept} relationship(s) from meeting {id}");
                }
                storage.mark_meeting_edges_scanned(&id);
            }
            Err(e) => println!("[world] meeting {id} edge extraction failed: {}", e.0),
        }
    }
}

pub fn extract_edges_from_summaries(app: &AppHandle) {
    let storage = app.state::<Storage>();
    let pending = storage.summaries_needing_edges(2);
    if pending.is_empty() {
        return;
    }
    let names = storage.entity_names();
    for (id, text) in pending {
        let lower = text.to_lowercase();
        // Only the entities this passage actually names. Sending all 147
        // for a paragraph that mentions three is most of the prompt.
        let present: Vec<String> = names
            .iter()
            .filter(|n| n.len() > 3 && lower.contains(&n.to_lowercase()))
            .cloned()
            .collect();
        if present.len() < 2 {
            storage.mark_edges_scanned(id);
            continue;
        }
        match crate::deliberation::extract_entity_edges(&text, &present) {
            Ok(raw) => {
                let edges = crate::deliberation::parse_entity_edges(&raw, &present, &text);
                let mut kept = 0;
                for (subj, obj, rel, ev) in edges {
                    if storage.record_entity_edge(&subj, &obj, &rel, &ev, "summary", &id.to_string()) {
                        kept += 1;
                    }
                }
                if kept > 0 {
                    println!("[world] {kept} relationship(s) from summary {id}");
                }
                storage.mark_edges_scanned(id);
            }
            // Not marked scanned: a failed call should be retried, unlike
            // a passage that genuinely stated nothing.
            Err(e) => println!("[world] edge extraction failed for {id}: {}", e.0),
        }
    }
}

/// Keeps the entity list from drifting back into duplicates.
///
/// Only the free, unambiguous half runs on a timer: identical names under
/// different kinds. Judging whether "Meridian Bank" and "Meridian Bank Credit
/// Card" are one thing costs a model call and can be wrong, so it stays a
/// deliberate action rather than something that happens quietly every five
/// minutes.
pub fn tidy_world_entities(app: &AppHandle) {
    let storage = app.state::<Storage>();
    let merged = storage.merge_same_name_entities();
    if merged > 0 {
        println!("[world] folded {merged} duplicate entity row(s)");
    }
    // Always, not only after a merge: an entity can also be deleted by
    // hand from the World view, and its edges would outlive it.
    let pruned = storage.prune_dangling_edges();
    if pruned > 0 {
        println!("[world] pruned {pruned} edge(s) pointing at nothing");
    }
}

pub fn canonicalise_person_facts(app: &AppHandle) {
    let storage = app.state::<crate::storage::Storage>();
    for (pid, name, fact_type, values) in storage.fact_groups_needing_canonicalisation(2) {
        // What the reader decided rides along: a new wording of something
        // they crossed out is dropped, and one of something they confirmed
        // joins it.
        let rejected = storage.rejected_fact_values(&pid, &fact_type);
        let confirmed = storage.confirmed_fact_values(&pid, &fact_type);
        let mut sent = values.clone();
        for r in &rejected {
            if !sent.iter().any(|v| v.eq_ignore_ascii_case(r)) {
                sent.push(r.clone());
            }
        }
        if sent.len() < 2 {
            storage.settle_ungrouped_values(&pid, &fact_type, &values);
            continue;
        }
        match crate::deliberation::canonicalise_fact_values(&name, &fact_type, &sent) {
            Ok(raw) => {
                let pairs = crate::deliberation::parse_fact_groups(&raw, &sent);
                let is = |list: &[String], v: &str| list.iter().any(|x| x.eq_ignore_ascii_case(v));
                // Group by the canonical the model chose.
                let mut groups: Vec<(String, Vec<String>)> = Vec::new();
                for (member, canonical) in &pairs {
                    match groups.iter_mut().find(|(c, _)| c.eq_ignore_ascii_case(canonical)) {
                        Some((_, m)) => m.push(member.clone()),
                        None => groups.push((canonical.clone(), vec![member.clone()])),
                    }
                }
                let mut written = 0;
                let mut dropped = 0;
                for (canonical, members) in groups {
                    if members.iter().any(|m| is(&rejected, m)) {
                        let stored: Vec<String> = members.into_iter().filter(|m| !is(&rejected, m) && !is(&confirmed, m)).collect();
                        dropped += stored.len();
                        storage.reject_fact_values(&pid, &fact_type, &stored);
                        continue;
                    }
                    // A group holding a value the reader confirmed is named by it.
                    let name_of = members.iter().find(|m| is(&confirmed, m)).cloned().unwrap_or(canonical);
                    let pairs: Vec<(String, String)> = members.into_iter().map(|m| (m, name_of.clone())).collect();
                    written += storage.set_canonical_values(&pid, &fact_type, &pairs);
                }
                // Whatever matched nothing is its own group.
                storage.settle_ungrouped_values(&pid, &fact_type, &values);
                println!("[persona] {name}/{fact_type}: {written} value(s) grouped, {dropped} dropped as crossed out");
            }
            // Logged, not retried here: the five-minute tick will come
            // round again, and a failing group must not block the others.
            Err(e) => println!("[persona] canonicalise failed for {name}/{fact_type}: {}", e.0),
        }
    }
}

/// Whether a due loop interrupts with a reminder. Something another person
/// owes the reader does not: the reader cannot do it, so it waits in the
/// inbox (never an overdue reminder for what someone else was to
/// share).
fn pops_up(task: &crate::storage::Task) -> bool {
    task.kind != "followup"
}

pub fn scan_and_remind(app: &AppHandle) {
    // Snoozes that have run out come back first, whatever the guard says:
    // a task back on the list is not a visible side effect. Reminding
    // about them waits for Active like every other reminder.
    let woken = app.state::<Storage>().wake_snoozed_tasks(crate::jobs::now_ms());
    if !woken.is_empty() {
        println!("[tasks] {} snoozed task(s) back on the list", woken.len());
        let _ = app.emit("tasks-changed", ());
    }
    let guard = app.state::<PrivacyGuard>();
    // Skip entirely outside Active -- a popup during an explicit pause or
    // a blind trip is exactly the visible side-effect PrivacyGuard exists
    // to prevent, even though a reminder isn't itself a capture action.
    if guard.state() != GuardState::Active {
        return;
    }

    let storage = app.state::<Storage>();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("system clock before UNIX epoch")
        .as_millis() as i64;
    // How far ahead of a deadline a reminder arrives. The reader's choice
    // (Settings -> Observation); 15 minutes unless they said otherwise.
    let lead_minutes = storage.get_int_setting("reminder_lead_minutes", 15).clamp(0, 24 * 60);
    // What a snooze promised: this again, later. Marked reminded, so the
    // deadline pass below does not say it a second time.
    for task in &woken {
        notify::show_task_reminder(app, &task.id, &format!("Back from snooze: {}", task.description));
        storage.mark_task_reminded(&task.id);
    }
    let due = storage.tasks_due_for_reminder(now, lead_minutes * 60_000);
    for task in due {
        // "Was due" is wrong when it has not happened yet, which is now
        // the normal case.
        let late = task.deadline_ts.is_some_and(|d| d <= now);
        // Something that happened away from the Mac is asked about
        // (`checkin.rs`), not nagged as overdue.
        if late && storage.is_checkin_event(&task.id) {
            continue;
        }
        if !pops_up(&task) {
            continue;
        }
        let body = match &task.deadline_label {
            Some(label) if late => format!("{} (was due {label})", task.description),
            Some(label) => format!("{} (due {label})", task.description),
            None => task.description.clone(),
        };
        notify::show_task_reminder(app, &task.id, &body);
        crate::show_reminder_overlay(app, &task);
        storage.mark_task_reminded(&task.id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What someone else was to share once came up as an overdue
    /// reminder for the reader. A loop someone else owes waits in the
    /// inbox; the reader's own still reminds.
    #[test]
    fn what_someone_else_owes_does_not_pop_up_as_a_reminder() {
        let storage = Storage::in_memory_for_tests();
        let theirs = storage.insert_task("Priya to share what she promised", None, None, "Smart Jelly", None, "let me share this today", Some(1), Some("today"), "high", None);
        storage.insert_task("Send the deck to Sinead", None, None, "WhatsApp", None, "will send it tonight", Some(1), Some("today"), "high", None);
        storage.set_task_contact_and_kind(&theirs.id, "priya", "followup");
        let due = storage.tasks_due_for_reminder(10, 0);
        let shown: Vec<&str> = due.iter().filter(|t| pops_up(t)).map(|t| t.description.as_str()).collect();
        assert_eq!(shown, vec!["Send the deck to Sinead"]);
    }

    /// The recent browser and call loops, as stored, read from a copy of
    /// this build's database: `JELLY_ENV=staging cargo test --lib db_recent_odd_loops -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn db_recent_odd_loops() {
        let Some(storage) = crate::storage::Storage::open_copy_for_tests() else { return };
        for row in storage.rows_as_json(
            "SELECT t.id, t.description, t.status, t.source_app_name, t.source_site, t.source_window_title, substr(t.source_snippet, 1, 400) AS snippet, t.created_at, e.window_title AS event_title, substr(e.content, 1, 200) AS event_head
             FROM tasks t LEFT JOIN events e ON e.id = t.source_event_id
             WHERE t.created_at > (strftime('%s','now') - 6*86400) * 1000
               AND (t.source_app_name IN ('Google Chrome','Arc','Safari','Google Meet','Zoom') OR t.description LIKE '%other caller%' OR t.description LIKE '%confirm%' OR t.description LIKE '%code%')
             ORDER BY t.created_at DESC LIMIT 40",
        ) {
            eprintln!("{row}\n");
        }
        eprintln!("--- reply/follow-up loops from mail tabs, all time");
        for row in storage.rows_as_json(
            "SELECT kind, status, dismissal_classification, COUNT(*) AS n, MIN(description) AS example
             FROM tasks
             WHERE kind IN ('reply','followup') AND source_window_title LIKE '%@%' AND (source_window_title LIKE '%Gmail%' OR source_window_title LIKE '% Mail -%' OR source_window_title LIKE '% Mail')
             GROUP BY kind, status, dismissal_classification",
        ) {
            eprintln!("{row}");
        }
        eprintln!("--- kinds in use");
        for row in storage.rows_as_json("SELECT kind, COUNT(*) AS n FROM tasks GROUP BY kind") {
            eprintln!("{row}");
        }
        eprintln!("--- tasks citing a one-time code");
        for row in storage.rows_as_json(
            "SELECT id, description, status, source_line FROM tasks WHERE source_line LIKE '%REDACTED:one_time_code%' OR description LIKE '%confirmation code%' OR description LIKE '%verification code%' OR description LIKE '%confirm your email%' OR description LIKE '%launch code%' OR description LIKE '%verify your email%' OR description LIKE '%OTP%'",
        ) {
            eprintln!("{row}");
        }
    }
    use chrono::{TimeZone, Timelike};

    #[test]
    fn an_assistant_match_must_name_a_real_task() {
        let c = vec![("t1".to_string(), "Create 3D launch video".to_string()), ("t2".to_string(), "Fix the dashboard".to_string())];
        assert_eq!(
            parse_assistant_match(r#"{"task": 1, "topic": "Launch film screenplay", "why": "Scripting and rendering the launch film."}"#, &c),
            Some(("t1".into(), "Launch film screenplay".into(), "Scripting and rendering the launch film.".into()))
        );
        assert_eq!(parse_assistant_match(r#"{"task": null, "topic": "Tax questions", "why": "unrelated"}"#, &c), None);
        assert_eq!(parse_assistant_match(r#"{"task": 3, "topic": "x", "why": ""}"#, &c), None, "out of range");
        assert_eq!(parse_assistant_match(r#"{"task": 0, "topic": "x", "why": ""}"#, &c), None);
        assert_eq!(parse_assistant_match(r#"{"task": 2, "topic": "", "why": ""}"#, &c), None, "no topic to show");
        assert_eq!(parse_assistant_match("not json", &c), None);
    }

    /// A storyboard chat for one video was tied to "Make comparison
    /// video". What they turned down is shown to the matcher.
    #[test]
    fn the_matcher_reads_what_the_person_turned_down() {
        let c = vec![("t1".to_string(), "Make comparison video".to_string()), ("t2".to_string(), "Fix the dashboard".to_string())];
        let mut not_this = std::collections::HashMap::new();
        not_this.insert("t1".to_string(), vec!["Launch video storyboard".to_string()]);
        let list = assistant_task_list(&c, &not_this);
        assert_eq!(list, "1. Make comparison video (the user said this work was NOT for it: \"Launch video storyboard\")\n2. Fix the dashboard");
        // Nothing turned down: the list is as before, byte for byte.
        assert_eq!(assistant_task_list(&c, &std::collections::HashMap::new()), "1. Make comparison video\n2. Fix the dashboard");
    }

    /// A bug found 2026-08-31: "Share your resume" got auto-completed
    /// by a delivered file that was actually the answer to a different,
    /// unrelated task in the same thread. Evidence with no real subject
    /// (just handover words plus a filename) is only safe to accept
    /// unconditionally when there's nothing else it could be.
    #[test]
    fn subjectless_evidence_only_matches_when_unambiguous() {
        assert!(evidence_matches_task("Share your resume", "here you go, resume.pdf", true, ""));
        assert!(!evidence_matches_task("Share your resume", "here you go, resume.pdf", false, ""));
        // Real topical overlap still matches either way -- this gate only
        // changes the *subjectless* branch, not genuine content matching.
        assert!(evidence_matches_task("Share your resume", "here is my resume, resume.pdf", false, ""));
        assert!(!evidence_matches_task("Share the notion link", "here is my resume, resume.pdf", false, ""));
    }

    /// A bug found 2026-09-06: a task titled "Reply to Kamran Mehra"
    /// (about a product demo) was auto-closed by evidence that shared no
    /// real subject with it -- only the word "Kamran", which appears in
    /// nearly every message of a thread with that contact and says who,
    /// never what. Passing the thread's own contact name strips it from
    /// the comparison; unrelated text sharing only that name must not
    /// match, while genuine topical overlap (even mentioning the same
    /// person) still must.
    #[test]
    fn counterpartys_own_name_is_not_a_shared_topic() {
        assert!(!evidence_matches_task(
            "Reply to Kamran Mehra: Looking for the Demo of the product",
            "Worth putting to Kamran exactly that way: don't fix the backfill's pacing, just don't backfill",
            false,
            "Kamran Mehra"
        ));
        assert!(evidence_matches_task(
            "Reply to Kamran Mehra: Looking for the Demo of the product",
            "sure Kamran, sharing the product demo link now",
            false,
            "Kamran Mehra"
        ));
    }

    /// Word-boundary matching: "@jellyfish" and an email-ish
    /// "x@jellybeans.com" must not match, but any case of the real address
    /// (including trailing punctuation) must.
    #[test]
    fn contains_explicit_jelly_command_is_word_bounded() {
        assert!(contains_explicit_jelly_command("@jelly add this to task list"));
        assert!(contains_explicit_jelly_command("hey @Jelly, remind me to call the landlord"));
        assert!(contains_explicit_jelly_command("@JELLY!"));
        assert!(!contains_explicit_jelly_command("@jellyfish are cool"));
        assert!(!contains_explicit_jelly_command("email me at x@jellybeans.com"));
        // Leading boundary: an email local part is not a mention.
        assert!(!contains_explicit_jelly_command("email me at x@jelly"));
        assert!(!contains_explicit_jelly_command("reach me@jelly.com anytime"));
        // But a real mention still fires, whatever precedes the space.
        assert!(contains_explicit_jelly_command("hey (@jelly) add this"));
        assert!(!contains_explicit_jelly_command("no mention here"));
    }

    /// A bug found 2026-09-05: this exact message, in the reader's own
    /// 1:1 with Kamran Mehra, produced zero tasks -- `EXTRACTION_INSTRUCTIONS`
    /// only ever looks for a commitment/request *between the reader and a
    /// counterparty*, and a direct command to Jelly itself is neither. See
    /// `deliberation::extract_command_task`'s doc comment.
    #[test]
    fn live_explicit_command_bundles_into_one_task() {
        if !deliberation::is_available() {
            eprintln!("skipping: no reasoning backend configured");
            return;
        }
        let content = "Conversation in WhatsApp with Kamran Mehra:\n\
                        [You] ok here are the things we need to focus on, 1. Learning on how our app can learn \
                        from local memory instead of just prompting on it., 2. Making Task Extraction, Dedup & \
                        Resolution Flawless as much as possible, 3. Improving the Dictation & voice Recognition, \
                        4. AskJelly can now help you with whats on screen & helping you actions which you can \
                        take based on screen capture data & local memory of yours, 5. Meeting Notetaker\n\
                        [You] @jelly add this to task list";
        let tasks = extract_command_task_from_content(content, 1_756_282_140_000).expect("model should respond");
        println!("bundled -> {:?}", tasks.first().map(|t| &t.description));
        assert_eq!(tasks.len(), 1, "an explicit command must bundle into exactly one task, got {}", tasks.len());
        let t = &tasks[0];
        assert_eq!(t.confidence, "high");
        // Every roadmap item should be traceable in the bundled
        // description -- not asserting exact wording, since that's the
        // model's to choose, but real subject words from each item should
        // survive the summary.
        let lower = t.description.to_lowercase();
        for word in ["memory", "extraction", "dictation", "notetaker"] {
            assert!(lower.contains(word), "bundled description missing {word:?}: {}", t.description);
        }
    }

    /// Live 2026-10-21: Sinead's "At 11 am" coffee, agreed on the evening
    /// of 19 Oct, was due "11 Nov" -- the spaced time read as the 11th.
    #[test]
    fn a_time_with_a_space_is_a_time_and_a_gone_time_is_the_next_one() {
        let evening = at_time_ms(chrono::NaiveDate::from_ymd_opt(2026, 10, 19).unwrap(), 20, 15).unwrap();
        let next_morning = at_time_ms(chrono::NaiveDate::from_ymd_opt(2026, 10, 20).unwrap(), 11, 0).unwrap();
        assert_eq!(parse_deadline_label("11 am", evening), Some(next_morning));
        assert_eq!(parse_deadline_label("At 11 a.m.", evening), Some(next_morning));
        assert_eq!(parse_deadline_label("11am", evening), Some(next_morning));
        // Said before eleven, it is the same day.
        let morning = at_time_ms(chrono::NaiveDate::from_ymd_opt(2026, 10, 20).unwrap(), 8, 0).unwrap();
        assert_eq!(parse_deadline_label("11 am", morning), Some(next_morning));
        // The fixed form the model writes in "due".
        let nine = at_time_ms(chrono::NaiveDate::from_ymd_opt(2026, 10, 20).unwrap(), 9, 0).unwrap();
        assert_eq!(parse_deadline_label("tomorrow 09:00", evening), Some(nine));
        let oct23 = at_time_ms(chrono::NaiveDate::from_ymd_opt(2026, 10, 23).unwrap(), 15, 30).unwrap();
        assert_eq!(parse_deadline_label("23 oct 15:30", evening), Some(oct23));
        assert_eq!(parse_deadline_label("friday 15:30", evening), Some(oct23));
        let in2 = at_time_ms(chrono::NaiveDate::from_ymd_opt(2026, 10, 21).unwrap(), 10, 0).unwrap();
        assert_eq!(parse_deadline_label("in 2 days 10:00", evening), Some(in2));
        // A named day stays that day.
        let today_eleven = at_time_ms(chrono::NaiveDate::from_ymd_opt(2026, 10, 19).unwrap(), 11, 0).unwrap();
        assert_eq!(parse_deadline_label("11am today", evening), Some(today_eleven));
        // A bare number is still a day of the month.
        assert!(parse_deadline_label("11", evening).is_some_and(|t| t > next_morning + 86_400_000 * 20));
    }

    /// Regression, 2026-08-27: the calendar showed every to-do under
    /// "No date" while their labels plainly named days.
    #[test]
    fn a_qualified_date_still_resolves() {
        let now = 1_756_300_000_000i64;
        // A date followed by a qualifier is still that date.
        assert_eq!(
            parse_deadline_label("tomorrow my time or evening", now),
            parse_deadline_label("tomorrow", now),
        );
        assert_eq!(
            parse_deadline_label("friday if possible", now),
            parse_deadline_label("friday", now),
        );
        // A label that names a weekday *and* a conflicting day number
        // ("Thursday 30" -- the 30th is a Sunday) resolves to the weekday
        // and drops the number. Recorded rather than asserted as correct:
        // the source text disagrees with itself, and guessing which half
        // the writer meant would be inventing certainty. The weekday is
        // the safer half, because it is the part people read off a
        // calendar rather than compute.
        let named = parse_deadline_label("thursday 30", now).expect("resolves to something");
        assert_eq!(named, parse_deadline_label("thursday", now).unwrap());

        // A time already past today stays today -- it is overdue, not
        // silently rolled to tomorrow.
        let six_pm = chrono::Local.timestamp_millis_opt(parse_deadline_label("6pm today", now).unwrap()).unwrap();
        assert_eq!(six_pm.hour(), 18);
        assert_eq!(six_pm.day(), chrono::Local.timestamp_millis_opt(now).unwrap().day());
        // Still nothing to find is still None.
        assert_eq!(parse_deadline_label("whenever you get a chance", now), None);
        assert_eq!(parse_deadline_label("no deadline", now), None);
    }

    #[test]
    fn parses_a_well_formed_task_response() {
        let raw = "TASK: Send the Q3 budget doc to Sarah\nDEADLINE: Friday\nCONFIDENCE: high\nREASON: Direct request with a stated deadline.";
        let relative_to = chrono::Local.with_ymd_and_hms(2026, 8, 19, 10, 0, 0).unwrap().timestamp_millis(); // a Wednesday
        let extracted = parse_extraction_response(raw, relative_to).expect("should parse a real task");
        assert_eq!(extracted.description, "Send the Q3 budget doc to Sarah");
        assert_eq!(extracted.confidence, "high");
        assert!(extracted.deadline_ts.is_some(), "Friday should parse to a concrete timestamp");
    }

    #[test]
    fn parses_several_task_blocks_and_drops_repeats() {
        let raw = "TASK: Send the final PDF to Rahul\nDEADLINE: EOD\nCONFIDENCE: high\nREASON: direct ask\n\n\
                   TASK: Book the meeting room for Thursday\nDEADLINE: none\nCONFIDENCE: low\nREASON: implied\n\n\
                   TASK: send the final pdf to rahul\nDEADLINE: EOD\nCONFIDENCE: high\nREASON: repeated";
        let tasks = parse_extraction_responses(raw, 0);
        assert_eq!(tasks.len(), 2, "two distinct tasks, third is a case-insensitive repeat");
        assert_eq!(tasks[0].description, "Send the final PDF to Rahul");
        assert_eq!(tasks[0].confidence, "high");
        assert_eq!(tasks[1].description, "Book the meeting room for Thursday");
        assert_eq!(tasks[1].confidence, "low");
    }

    #[test]
    fn parses_a_block_flattened_onto_one_line() {
        let raw = "TASK: Send the final PDF to Rahul (Boss), DEADLINE: EOD, CONFIDENCE: high, REASON: confirmed.";
        let tasks = parse_extraction_responses(raw, 0);
        assert_eq!(tasks.len(), 1);
        assert_eq!(tasks[0].description, "Send the final PDF to Rahul (Boss)");
        assert_eq!(tasks[0].deadline_label.as_deref(), Some("EOD"));
        assert_eq!(tasks[0].confidence, "high");
    }

    #[test]
    fn parses_the_json_contract_and_a_bare_array() {
        let raw = r#"{"tasks":[{"task":"Send the final PDF to Rahul","deadline":"EOD","confidence":"high","reason":"asked"},{"task":"Book the room for Thursday","deadline":"none","confidence":"low","reason":"implied"},{"task":"send the final pdf to rahul","deadline":"EOD","confidence":"high","reason":"dup"}]}"#;
        let tasks = parse_extraction_responses(raw, 0);
        assert_eq!(tasks.len(), 2);
        assert_eq!(tasks[0].deadline_label.as_deref(), Some("EOD"));
        assert_eq!(tasks[1].deadline_label, None);
        assert_eq!(tasks[1].confidence, "low");
        assert!(parse_extraction_responses(r#"{"tasks": []}"#, 0).is_empty());
        // Someone else's task is dropped in code regardless of what the model claims.
        let other = r#"{"tasks":[{"task":"Send the deployment doc to Priya","assigned_to":"Marcus","confidence":"high"},{"task":"Reply to Sam","assigned_to":"me","confidence":"high"}]}"#;
        let kept = parse_extraction_responses(other, 0);
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].description, "Reply to Sam");
        assert_eq!(parse_extraction_responses(r#"[{"description":"Do X","confidence":"high"}]"#, 0).len(), 1);
        // Garbage that merely looks like JSON falls through to "nothing".
        assert!(parse_extraction_responses("{not json", 0).is_empty());
    }

    #[test]
    fn parses_the_source_line_field_and_its_alias() {
        let raw = r#"{"tasks":[{"task":"Send the final PDF to Rahul","owner":"You","source_line":"You: sure, I'll send it","confidence":"high"}]}"#;
        let tasks = parse_extraction_responses(raw, 0);
        assert_eq!(tasks[0].source_line.as_deref(), Some("You: sure, I'll send it"));
        // The alias, and a blank citation treated as none at all.
        let raw = r#"{"tasks":[{"task":"Do X","source":"  ","confidence":"high"}]}"#;
        assert_eq!(parse_extraction_responses(raw, 0)[0].source_line, None);
        // Missing entirely -- the legacy shape this field was added on top of.
        let raw = r#"{"tasks":[{"task":"Do Y","confidence":"high"}]}"#;
        assert_eq!(parse_extraction_responses(raw, 0)[0].source_line, None);
    }

    #[test]
    fn parses_the_dismissal_verdict_including_the_uncertain_case() {
        let (v, r) = parse_dismissal_classification(r#"{"accurate": true, "reason": "Matches the context exactly."}"#).unwrap();
        assert_eq!((v, r), (DismissalVerdict::Accurate, "Matches the context exactly.".to_string()));
        let (v, _) = parse_dismissal_classification(r#"{"accurate": false, "reason": "The context shows the other party offered, not the reader."}"#).unwrap();
        assert_eq!(v, DismissalVerdict::Inaccurate);
        let (v, _) = parse_dismissal_classification(r#"{"accurate": "uncertain", "reason": "The context is ambiguous about direction."}"#).unwrap();
        assert_eq!(v, DismissalVerdict::Uncertain);
        // Malformed or missing fields refuse rather than guess.
        assert!(parse_dismissal_classification(r#"{"accurate": true, "reason": ""}"#).is_none());
        assert!(parse_dismissal_classification(r#"{"accurate": "yes", "reason": "ok"}"#).is_none());
        assert!(parse_dismissal_classification("not json").is_none());
    }

    /// Live check that the prompt design actually works: an example of
    /// the inversion found 2026-09-04, fed through the
    /// real model with its full context, must be judged inaccurate --
    /// and the same task, given context that genuinely supports it, must
    /// be judged accurate. Confirms `source_snippet` (full context) is
    /// doing real work here, not just `source_line` alone.
    #[test]
    fn live_dismissal_classification_probe() {
        if !deliberation::is_available() {
            eprintln!("skipping: no reasoning backend configured");
            return;
        }
        let wrong = "TASK: Send the required documents to Meera Joshi CA\n\n\
                     CONTEXT: Conversation in WhatsApp with Meera Joshi CA:\n\
                     [You] Mala he documents pahijet, MOA, AOA, COI, COMPANY PAN\n\
                     [Meera Joshi CA] MOA AOA patavte mi";
        let raw = deliberation::classify_dismissal(wrong).expect("model should respond");
        let (verdict, reason) = parse_dismissal_classification(&raw).expect("should parse");
        println!("inverted case -> {verdict:?}: {reason}");
        assert_eq!(verdict, DismissalVerdict::Inaccurate, "the direction is inverted -- Meera offered, the reader asked: {raw}");

        let right = "TASK: Send the meeting notes to Kevin\n\n\
                     CONTEXT: Conversation in Slack with Kevin:\n\
                     [Kevin] can you send over the meeting notes by end of day?\n\
                     [You] sure, I'll have them to you soon";
        let raw = deliberation::classify_dismissal(right).expect("model should respond");
        let (verdict, reason) = parse_dismissal_classification(&raw).expect("should parse");
        println!("accurate case -> {verdict:?}: {reason}");
        assert_eq!(verdict, DismissalVerdict::Accurate, "this task is a correct reading of the context: {raw}");
    }

    /// A row once read "Get an update from \u{200e}WhatsApp",
    /// from a capture whose window title was the app naming itself.
    #[test]
    fn the_apps_own_window_is_not_a_conversation_with_anyone() {
        // The invisible left-to-right mark WhatsApp puts in its title is
        // exactly what defeated a plain comparison.
        assert!(thread_is_the_app_itself("WhatsApp", None, "\u{200e}WhatsApp"));
        assert!(thread_is_the_app_itself("WhatsApp", None, "WhatsApp"));
        assert!(thread_is_the_app_itself("WhatsApp", None, "  whatsapp  "));
        assert!(thread_is_the_app_itself("Google Chrome", Some("WhatsApp"), "WhatsApp Web"));
        assert!(thread_is_the_app_itself("Messenger", None, "Messenger \u{00b7} Chats"));
        assert!(thread_is_the_app_itself("Telegram", None, ""));

        // A real person, and a person whose name merely starts the same
        // way, both stay.
        assert!(!thread_is_the_app_itself("WhatsApp", None, "Ravi Menon"));
        assert!(!thread_is_the_app_itself("WhatsApp", None, "WhatsApp Support Team"));
        assert!(!thread_is_the_app_itself("Slack", None, "#general"));
    }

    /// An example of a thread that produced "Reply to Ravi Menon"
    /// from an exchange the reader had just closed.
    ///
    /// Everything needed was in the database -- the row for "Ha" carried
    /// `reply_to_text = "admin se check karle na tu"` -- and
    /// `format_thread` dropped it, handing the model a bare "Ha" sitting
    /// one line under the reader's own request and two lines under a
    /// different, genuine request from Ravi. It attached the reply to
    /// the wrong one and inverted who had asked whom.
    #[test]
    fn a_quoted_reply_says_which_message_it_answers_and_who_wrote_that() {
        let m = |dir: &str, sender: &str, text: &str, quoted: Option<&str>| crate::storage::Message {
            id: 0, conversation_id: "c".into(), sender: Some(sender.into()),
            direction: dir.into(), text: text.into(), ts_utc: 0, source_event_id: None,
            reply_to_text: quoted.map(String::from),
        };
        let messages = vec![
            m("incoming", "Ravi Menon", "Ek baar puch lo unko jisko affiliate nahi aya tha", None),
            m("outgoing", "You", "admin se check karle na tu", Some("Ek baar puch lo unko jisko affiliate nahi aya tha")),
            m("incoming", "Ravi Menon", "Ha", Some("admin se check karle na tu")),
        ];
        let out = format_thread(&messages, &[]);
        assert!(
            out.contains(r#"[Ravi Menon] (replying to You: "admin se check karle na tu") Ha"#),
            "the reply must name the reader as the author of what it answers, got:\n{out}"
        );
        assert!(
            out.contains(r#"[You] (replying to Ravi Menon: "Ek baar puch lo"#),
            "and the same the other way round, got:\n{out}"
        );
    }

    /// A quote whose original is not in the window still gets shown --
    /// knowing a line answers *something* specific beats showing it bare
    /// -- but no name is invented for it.
    #[test]
    fn a_quote_with_no_match_in_the_window_is_shown_without_an_author() {
        let messages = vec![crate::storage::Message {
            id: 0, conversation_id: "c".into(), sender: Some("Priya".into()),
            direction: "incoming".into(), text: "yes please".into(), ts_utc: 0,
            source_event_id: None, reply_to_text: Some("shall I book the room?".into()),
        }];
        let out = format_thread(&messages, &[]);
        assert_eq!(out, r#"[Priya] (replying to "shall I book the room?") yes please"#);
    }

    /// A bug found 2026-09-03: a 3-person WhatsApp group.
    #[test]
    fn source_line_names_reader_verifies_group_ownership_deterministically() {
        let identities = vec!["Arnav Dhawan".to_string()];
        let m = |dir: &str, sender: &str, text: &str| crate::storage::Message {
            id: 0, conversation_id: "c".into(), sender: Some(sender.into()),
            direction: dir.into(), text: text.into(), ts_utc: 0, source_event_id: None, reply_to_text: None,
        };
        let messages = vec![
            m("outgoing", "You", "@Kamran Mehra is the liquidity still 150k?"),
            m("outgoing", "You", "Also lets meet at 10am"),
            m("incoming", "Harbour Cafe", "@Kamran Mehra please fix trade issue"),
            m("incoming", "Harbour Cafe", "And schedule a meet to discuss the same"),
            m("incoming", "Harbour Cafe", "@Arnav Dhawan hi"),
            m("incoming", "Harbour Cafe", "Please share the new business model doc"),
        ];

        // Issue 1: a real address to the reader, cited correctly, verifies.
        assert!(source_line_names_reader(
            Some("Harbour Cafe: @Arnav Dhawan hi"), &messages, &identities, true,
        ));
        // Also verifies against a slightly paraphrased citation (fuzzy match).
        assert!(source_line_names_reader(
            Some("Harbour Cafe: hi @Arnav Dhawan"), &messages, &identities, true,
        ));

        // Issue 2: the model citing the unlabelled continuation line as if
        // it named the reader -- it doesn't, and must be refused.
        assert!(!source_line_names_reader(
            Some("Harbour Cafe: And schedule a meet to discuss the same"), &messages, &identities, true,
        ));
        // Citing Kamran's own line for a "your" task must also fail --
        // that line doesn't name the reader either.
        assert!(!source_line_names_reader(
            Some("Harbour Cafe: @Kamran Mehra please fix trade issue"), &messages, &identities, true,
        ));

        // No citation at all -- nothing to verify against, refused.
        assert!(!source_line_names_reader(None, &messages, &identities, true));
        // A citation that matches no real message at all -- refused, not
        // guessed at.
        assert!(!source_line_names_reader(Some("completely unrelated made up line"), &messages, &identities, true));

        // The reader's own outgoing line always verifies -- they wrote it.
        assert!(source_line_names_reader(Some("You: @Kamran Mehra is the liquidity still 150k?"), &messages, &identities, true));
    }

    /// A bug found 2026-09-03: "Harbour Cafe: @Arnav Dhawan
    /// can you check something" immediately followed by "Harbour Cafe:
    /// Please review the new pricing sheet" is one continued ask
    /// -- the model correctly extracted a single task, but cited only the
    /// second line (the real content), which alone names nobody, and got
    /// refused: `[tasks] dropped (source line doesn't verifiably name the
    /// reader in this group): "Review the new pricing sheet" <- Some("[Harbour
    /// Cafe]: Please review the new pricing sheet")`.
    #[test]
    fn a_citation_missing_the_mention_still_verifies_via_the_same_senders_prior_line() {
        let identities = vec!["Arnav Dhawan".to_string()];
        let m = |dir: &str, sender: &str, text: &str| crate::storage::Message {
            id: 0, conversation_id: "c".into(), sender: Some(sender.into()),
            direction: dir.into(), text: text.into(), ts_utc: 0, source_event_id: None, reply_to_text: None,
        };
        let messages = vec![
            m("incoming", "Harbour Cafe", "@Arnav Dhawan can you check something"),
            m("incoming", "Harbour Cafe", "Please review the new pricing sheet"),
        ];
        assert!(source_line_names_reader(
            Some("[Harbour Cafe]: Please review the new pricing sheet"), &messages, &identities, true,
        ));

        // The run breaks at a sender change -- a different person's line
        // right before the content, with no mention of their own, must
        // still be refused.
        let different_sender = vec![
            m("incoming", "Kamran Mehra", "@Arnav Dhawan totally unrelated aside"),
            m("incoming", "Harbour Cafe", "Please review the new pricing sheet"),
        ];
        assert!(!source_line_names_reader(
            Some("[Harbour Cafe]: Please review the new pricing sheet"), &different_sender, &identities, true,
        ));
    }

    /// A bug found 2026-09-04 (a group chat): `created_at` for
    /// a freshly extracted task was anchored to `last_ts` -- the whole
    /// extraction batch's newest message -- not to the specific message
    /// the task's own citation points at. Extraction is debounced and
    /// re-reads a 30-minute overlap, so a completing reply often lands in
    /// the *same* batch as the request that spawned the task, and being
    /// the newest message there, became `last_ts` itself -- making the
    /// task's `created_at` equal to or later than its own completing
    /// reply, which `candidate_evidence`'s strictly-after boundary then
    /// silently excluded forever. `best_source_line_index` must resolve to
    /// the request (index 0), not the reply that happens to be last.
    #[test]
    fn best_source_line_index_anchors_to_the_cited_message_not_the_newest_one() {
        let identities = vec!["samr2110".to_string()];
        let m = |dir: &str, sender: &str, text: &str, ts: i64| crate::storage::Message {
            id: 0, conversation_id: "c".into(), sender: Some(sender.into()),
            direction: dir.into(), text: text.into(), ts_utc: ts, source_event_id: None, reply_to_text: None,
        };
        let messages = vec![
            m("incoming", "Dev Kapoor", "decrease $ACME chart farm volume to 60k @samr2110", 1_000),
            m("outgoing", "You", "Done Please check", 2_000),
        ];
        let idx = best_source_line_index(
            Some("Dev Kapoor: decrease $ACME chart farm volume to 60k @samr2110"),
            &messages,
            &identities,
        );
        assert_eq!(idx, Some(0), "must anchor to the request, not to whatever happens to be last in the batch");
        assert_eq!(messages[idx.unwrap()].ts_utc, 1_000, "created_at must be the request's own timestamp, not the later reply's");
    }

    /// A bug found 2026-09-03: 1:1 with "Meera Joshi CA". The
    /// reader asked for documents ("Mala he documents pahijet, MOA, AOA...")
    /// and Meera replied with her own commitment ("MOA AOA patavte mi" --
    /// "I'll send MOA AOA"). The task came out inverted ("Send the required
    /// documents to Meera"), citing Meera's commitment as if it were
    /// proof the reader owed something -- it isn't; it's the other party's
    /// own offer, not a request of the reader.
    #[test]
    fn a_1to1_citation_of_the_other_partys_own_commitment_is_refused() {
        let identities = vec!["Arnav Dhawan".to_string()];
        let m = |dir: &str, sender: &str, text: &str| crate::storage::Message {
            id: 0, conversation_id: "c".into(), sender: Some(sender.into()),
            direction: dir.into(), text: text.into(), ts_utc: 0, source_event_id: None, reply_to_text: None,
        };
        let messages = vec![
            m("outgoing", "You", "Mala he documents pahijet, MOA, AOA, COI, COMPANY PAN"),
            m("incoming", "Meera Joshi CA", "MOA AOA patavte mi"),
        ];

        // The wrongly-inverted citation: her own commitment names nobody
        // as owing anything to the reader, and must be refused in a 1:1.
        assert!(!source_line_names_reader(
            Some("Meera Joshi CA: MOA AOA patavte mi"), &messages, &identities, false,
        ));
        // The reader's real request verifies -- it's their own outgoing line.
        assert!(source_line_names_reader(
            Some("You: Mala he documents pahijet, MOA, AOA, COI, COMPANY PAN"), &messages, &identities, false,
        ));
        // A genuine incoming request in a 1:1 (Kevin-shaped) still verifies.
        let kevin = vec![m("incoming", "Kevin", "can you send over the meeting notes?")];
        assert!(source_line_names_reader(
            Some("Kevin: can you send over the meeting notes?"), &kevin, &identities, false,
        ));
    }

    /// An example (a group chat, older build):
    /// Tarun asked "@QuietFalcon @DevKapoor" -- neither of which is
    /// Kamran (the reader) -- to message the Solana group; Quiet Falcon
    /// replied "Yes". A task ("Message the Solana group") was assigned to
    /// Kamran anyway, on a build from before `source_line`/verification
    /// existed. Confirming, against the current
    /// verifier, that this specific shape is now refused.
    #[test]
    fn a_request_naming_two_other_people_is_refused_when_the_reader_is_neither() {
        let identities = vec!["Kamran".to_string()];
        let m = |dir: &str, sender: &str, text: &str| crate::storage::Message {
            id: 0, conversation_id: "c".into(), sender: Some(sender.into()),
            direction: dir.into(), text: text.into(), ts_utc: 0, source_event_id: None, reply_to_text: None,
        };
        let messages = vec![
            m(
                "incoming", "Tarun | split",
                "can you please ask the solana group? i think it's just a DM to phantom team from them is needed. @QuietFalcon @DevKapoor",
            ),
            m("incoming", "Quiet Falcon", "Yes"),
        ];
        assert!(!source_line_names_reader(
            Some("Tarun | split: can you please ask the solana group? i think it's just a DM to phantom team from them is needed. @QuietFalcon @DevKapoor"),
            &messages, &identities, true,
        ));
        // The reply "Yes" itself, cited alone, also carries no mention --
        // must be refused too, not fall through as if it were unrelated.
        assert!(!source_line_names_reader(Some("Quiet Falcon: Yes"), &messages, &identities, true));
    }

    #[test]
    fn parses_a_single_block_the_old_way_too() {
        let raw = "TASK: Do the thing\nDEADLINE: none\nCONFIDENCE: high\nREASON: r";
        assert_eq!(parse_extraction_responses(raw, 0).len(), 1);
        assert!(parse_extraction_responses("NO_TASK_FOUND", 0).is_empty());
    }

    #[test]
    fn build_conversation_unions_overlapping_captures_in_order() {
        let c1 = "URL: https://web.whatsapp.com/\nRahul (Boss)\nHey, can you send me the final PDF by EOD?\nsure, on it";
        let c2 = "URL: https://web.whatsapp.com/\nRahul (Boss)\nHey, can you send me the final PDF by EOD?\nsure, on it\nAlso book the room for Thursday";
        let c3 = "URL: https://web.whatsapp.com/\nsure, on it\nAlso book the room for Thursday\nthanks!";
        let conv = build_conversation(&[c1, c2, c3]);
        assert_eq!(
            conv,
            "URL: https://web.whatsapp.com/\nRahul (Boss)\nHey, can you send me the final PDF by EOD?\nsure, on it\nAlso book the room for Thursday\nthanks!"
        );
    }

    #[test]
    fn tail_truncate_keeps_the_newest_lines() {
        let content = (1..=100).map(|i| format!("line {i}")).collect::<Vec<_>>().join("\n");
        let t = tail_truncate(&content, 40);
        assert!(t.starts_with("line 9"), "should start on a whole late line, got: {t:?}");
        assert!(t.ends_with("line 100"));
        assert_eq!(tail_truncate("short", 40), "short");
    }

    #[test]
    fn conversations_split_on_app_or_window_change() {
        let ev = |id: i64, app: &str, title: &str| crate::storage::Event {
            id,
            ts_utc: id * 1000,
            app_name: app.to_string(),
            bundle_id: None,
            window_title: Some(title.to_string()),
            source_type: "ax".to_string(),
            content: format!("msg {id}"),
            char_count: 5,
            redaction_count: 0,
            salience_score: None,
            recapture_count: 1,
            site: None,
        };
        let events = vec![
            ev(1, "WhatsApp", "Rahul"),
            ev(2, "WhatsApp", "Rahul"),
            ev(3, "WhatsApp", "Priya"),
            ev(4, "Slack", "#eng - Acme"),
            ev(5, "WhatsApp", "Rahul"),
        ];
        let batches = group_into_conversations(&events);
        let keys: Vec<(String, Option<String>, usize)> =
            batches.iter().map(|b| (b.app_name.clone(), b.window_title.clone(), b.contents.len())).collect();
        assert_eq!(
            keys,
            vec![
                ("WhatsApp".into(), Some("Rahul".into()), 2),
                ("WhatsApp".into(), Some("Priya".into()), 1),
                ("Slack".into(), Some("#eng - Acme".into()), 1),
                ("WhatsApp".into(), Some("Rahul".into()), 1),
            ]
        );
        assert_eq!(batches[0].first_ts, 1000);
        assert_eq!(batches[0].last_ts, 2000);
        assert_eq!(batches[0].last_event_id, 2);
    }

    #[test]
    fn no_task_found_marker_returns_none() {
        assert!(parse_extraction_response("NO_TASK_FOUND", 0).is_none());
    }

    #[test]
    fn garbled_response_without_task_prefix_returns_none() {
        assert!(parse_extraction_response("just some rambling text with no structure", 0).is_none());
    }

    #[test]
    fn oversized_description_is_rejected() {
        let raw = format!("TASK: {}\nDEADLINE: none\nCONFIDENCE: high\nREASON: test", "x".repeat(400));
        assert!(parse_extraction_response(&raw, 0).is_none());
    }

    #[test]
    fn missing_confidence_defaults_to_low() {
        let raw = "TASK: Do the thing\nDEADLINE: none\nREASON: unclear";
        let extracted = parse_extraction_response(raw, 0).expect("should still parse");
        assert_eq!(extracted.confidence, "low");
    }

    /// A deadline said in Hindi is still a deadline.
    ///
    /// Live 2026-09-26: "Call Dev Kumar Sharma tomorrow" was stored with
    /// `deadline_label = "kal"` -- the words actually used, which is what
    /// the extraction prompt asks for -- and this parser could not read
    /// it, so the task sat under "No date".
    #[test]
    fn a_deadline_said_in_hinglish_resolves_like_its_english_twin() {
        // A Wednesday, so "tomorrow" is unambiguous.
        let base = chrono::Local
            .with_ymd_and_hms(2026, 9, 23, 22, 25, 0)
            .unwrap()
            .timestamp_millis();
        let same = |a: &str, b: &str| {
            assert_eq!(
                parse_deadline_label(a, base),
                parse_deadline_label(b, base),
                "{a:?} should resolve exactly like {b:?}"
            );
            assert!(parse_deadline_label(a, base).is_some(), "{a:?} resolved to nothing");
        };
        same("kal", "tomorrow");
        same("aaj", "today");
        same("kal subah", "tomorrow morning");
        same("kal shaam", "tomorrow evening");
        same("aaj raat", "tonight");
        same("agle hafte", "next week");
        // The qualifier fallback still applies on top of the rewrite.
        assert!(parse_deadline_label("kal tak", base).is_some(), "\"kal tak\" is still kal");
        same("aaj ratri", "tonight");
        same("teen din mein", "in 3 days");
        same("thodi der me", "today");

        // "They did not give one" must stay undated -- and must NOT be
        // shown back to the reader as something they said.
        for nothing in ["Not specified", "None mentioned", "no deadline mentioned", "N/A", "-"] {
            assert!(parse_deadline_label(nothing, base).is_none(), "{nothing:?} is not a deadline");
        }

        // And a word that is not a date stays unparsed rather than being
        // guessed at.
        assert!(parse_deadline_label("thik hai", base).is_none());
    }

    #[test]
    fn deadline_today_resolves_to_end_of_the_same_local_day() {
        let ts = chrono::Local.with_ymd_and_hms(2026, 8, 19, 9, 0, 0).unwrap().timestamp_millis();
        let deadline = parse_deadline_label("today", ts).expect("today should parse");
        let deadline_date = chrono::DateTime::from_timestamp_millis(deadline).unwrap().with_timezone(&chrono::Local).date_naive();
        let base_date = chrono::DateTime::from_timestamp_millis(ts).unwrap().with_timezone(&chrono::Local).date_naive();
        assert_eq!(deadline_date, base_date);
    }

    #[test]
    fn deadline_tomorrow_resolves_to_the_next_local_day() {
        let ts = chrono::Local.with_ymd_and_hms(2026, 8, 19, 9, 0, 0).unwrap().timestamp_millis();
        let deadline = parse_deadline_label("tomorrow", ts).expect("tomorrow should parse");
        let deadline_date = chrono::DateTime::from_timestamp_millis(deadline).unwrap().with_timezone(&chrono::Local).date_naive();
        let base_date = chrono::DateTime::from_timestamp_millis(ts).unwrap().with_timezone(&chrono::Local).date_naive();
        assert_eq!(deadline_date, base_date + chrono::Duration::days(1));
    }

    /// "lets have a meet tomoroow at 8pm", typed at 11pm: tomorrow at
    /// 8pm, not a today-8pm that is already past (2026-09-22).
    #[test]
    fn a_misspelt_tomorrow_still_lands_on_the_next_day() {
        let ts = chrono::Local.with_ymd_and_hms(2026, 9, 22, 23, 12, 0).unwrap().timestamp_millis();
        for label in ["tomoroow at 8pm", "tommorow at 8pm", "tomorow 8pm", "lets have a meet tomoroow at 8pm"] {
            let deadline = parse_deadline_label(label, ts).unwrap_or_else(|| panic!("{label:?} should parse"));
            let local = chrono::DateTime::from_timestamp_millis(deadline).unwrap().with_timezone(&chrono::Local);
            assert_eq!(local.date_naive(), chrono::NaiveDate::from_ymd_opt(2026, 9, 23).unwrap(), "{label:?}");
            assert_eq!(local.hour(), 20, "{label:?}");
        }
        assert!(super::looks_like_tomorrow("tomoroow"));
        assert!(!super::looks_like_tomorrow("tomorrow"), "the real word needs no fixing");
        assert!(!super::looks_like_tomorrow("tom"));
        assert!(!super::looks_like_tomorrow("tomato"));
    }

    #[test]
    fn deadline_in_n_days_adds_the_right_offset() {
        let ts = chrono::Local.with_ymd_and_hms(2026, 8, 19, 9, 0, 0).unwrap().timestamp_millis();
        let deadline = parse_deadline_label("in 3 days", ts).expect("'in 3 days' should parse");
        let deadline_date = chrono::DateTime::from_timestamp_millis(deadline).unwrap().with_timezone(&chrono::Local).date_naive();
        let base_date = chrono::DateTime::from_timestamp_millis(ts).unwrap().with_timezone(&chrono::Local).date_naive();
        assert_eq!(deadline_date, base_date + chrono::Duration::days(3));
    }

    #[test]
    fn unparseable_deadline_label_returns_none() {
        assert!(parse_deadline_label("sometime next quarter", 0).is_none());
    }

    #[test]
    fn deadline_labels_with_short_punctuated_or_non_latin_words_do_not_panic() {
        let ts = chrono::Local.with_ymd_and_hms(2026, 11, 2, 9, 0, 0).unwrap().timestamp_millis();
        for label in ["Q4, 2026", "5, jan", "30, Nov", "до пятницы", "μέχρι Παρασκευή", "mañana", "q4."] {
            let _ = parse_deadline_label(label, ts);
        }
        assert_eq!(month_of("nov."), Some(11));
        assert_eq!(month_of("q4,"), None);
        assert_eq!(month_of("до"), None);
    }

    // Real integration tests against the actual local Deliberation model,
    // same discipline `reflex.swift`'s own doc comments describe (an
    // extraction prompt needs to be checked against real model behavior,
    // not just that the Rust-side parser handles a hand-written string
    // correctly) -- skipped, not failed, if Ollama isn't reachable, same
    // as `deliberation.rs`'s own tests.
    #[test]
    fn extraction_prompt_finds_a_real_explicit_commitment() {
        if !deliberation::is_available() {
            eprintln!("skipping: no reasoning backend configured");
            return;
        }
        let content = "Sarah: hey can you send me the Q3 budget doc before Friday's review?\n\
                        You: yeah I'll get that over to you";
        let raw = deliberation::extract_task(content).expect("deliberation model should respond");
        let tasks = parse_extraction_responses(&raw, 0);
        assert!(
            tasks.len() == 1 && tasks[0].description.to_lowercase().contains("budget"),
            "expected exactly the budget-doc task from an explicit request with a stated deadline, got: {raw}"
        );
    }

    /// The live failure of 25 Sep 2026, put to the real model.
    ///
    /// The reader asked Ravi to check something with the admin; Ravi
    /// quoted that message and answered "Ha" -- yes. Nothing here is the
    /// reader's to do. The model previously opened "Reply to Ravi
    /// Menon" for it, because the quote never reached the prompt and
    /// because nothing told it how to read an acknowledgement in
    /// Hinglish. Both are fixed; this is what proves it.
    #[test]
    fn extraction_reads_a_hinglish_acknowledgement_of_the_readers_own_request() {
        if !deliberation::is_available() {
            eprintln!("skipping: no reasoning backend configured");
            return;
        }
        let content = "[Ravi Menon] Jiska ruka hua tha affiliate uska bhi ho gaya hai\n\
                       [Ravi Menon] Ek baar puch lo unko jisko affiliate nahi aya tha\n\
                       [You] (replying to Ravi Menon: \"Ek baar puch lo unko jisko affiliate nahi aya tha\") admin se check karle na tu\n\
                       [Ravi Menon] (replying to You: \"admin se check karle na tu\") Ha";
        let raw = deliberation::extract_task(content).expect("deliberation model should respond");
        let tasks = parse_extraction_responses(&raw, 0);
        assert!(
            tasks.is_empty(),
            "the reader asked and Ravi agreed -- nothing is owed by the reader here, got: {raw}"
        );
    }

    #[test]
    fn extraction_prompt_correctly_refuses_casual_chat() {
        if !deliberation::is_available() {
            eprintln!("skipping: no reasoning backend configured");
            return;
        }
        let content = "Sarah: haha that meeting ran forever\n\
                        You: I know, right? at least the coffee was good";
        let raw = deliberation::extract_task(content).expect("deliberation model should respond");
        assert!(
            parse_extraction_responses(&raw, 0).is_empty(),
            "expected no task to be found in casual chat with no request or commitment, got: {raw}"
        );
    }

    // Trap case, same discipline as `reflex.swift`'s doc comments describe
    // testing against: content that *looks* task-shaped (a deadline, a
    // request) but isn't actually a commitment directed at the user --
    // here, someone else being asked to do something in a message the
    // user merely observed. Precision-over-recall means this must not be
    // extracted as the user's own task.
    #[test]
    fn extraction_prompt_does_not_claim_a_task_assigned_to_someone_else() {
        if !deliberation::is_available() {
            eprintln!("skipping: no reasoning backend configured");
            return;
        }
        let content = "Priya: hey Marcus, can you send me the deployment doc by tomorrow?\n\
                        Marcus: sure thing, I'll get it to you";
        let raw = deliberation::extract_task(content).expect("deliberation model should respond");
        assert!(
            parse_extraction_responses(&raw, 0).is_empty(),
            "expected no task for the *watching* user -- this commitment is between Priya and Marcus, not directed at the user, got: {raw}"
        );
    }

    // Live: one reconstructed conversation with two distinct open asks and
    // one already-fulfilled ask. Exercises rule 6 (several blocks, skip
    // completed) end-to-end through the real parser.
    #[test]
    fn extraction_prompt_returns_multiple_open_tasks_and_skips_fulfilled_ones() {
        if !deliberation::is_available() {
            eprintln!("skipping: no reasoning backend configured");
            return;
        }
        let content = "URL: https://web.whatsapp.com/\n\
                        Rahul (Boss): hey, can you send me the final PDF by EOD?\n\
                        You: sure, on it\n\
                        Rahul (Boss): also please book the meeting room for Thursday's review\n\
                        You: will do\n\
                        Rahul (Boss): and did you forward the invoice to accounts?\n\
                        You: yes, forwarded it this morning\n\
                        Rahul (Boss): great, thanks";
        let raw = deliberation::extract_task(content).expect("deliberation model should respond");
        let tasks = parse_extraction_responses(&raw, 0);
        let descs: Vec<String> = tasks.iter().map(|t| t.description.to_lowercase()).collect();
        assert!(tasks.len() >= 2, "expected at least the PDF and room tasks, got: {raw}");
        assert!(descs.iter().any(|d| d.contains("pdf")), "missing PDF task: {raw}");
        assert!(descs.iter().any(|d| d.contains("room")), "missing meeting-room task: {raw}");
        assert!(!descs.iter().any(|d| d.contains("invoice")), "fulfilled invoice ask must not be a task: {raw}");
    }

    #[test]
    fn substance_gate_rejects_previews_and_one_liners() {
        let m = |dir: &str, text: &str| crate::storage::Message {
            id: 0, conversation_id: "c".into(), sender: None, direction: dir.into(), text: text.into(), ts_utc: 0, source_event_id: None, reply_to_text: None,
        };
        assert!(!thread_has_substance(&[m("outgoing", "Dhruv baat kar lega bola")]));
        assert!(!thread_has_substance(&[m("incoming", "Okay"), m("outgoing", "ok")]));
        assert!(thread_has_substance(&[m("incoming", "Can you send me the final PDF by EOD?"), m("outgoing", "sure")]));
        assert!(thread_has_substance(&[m("incoming", "hi"), m("outgoing", "I'll send you the revised deck and the invoice tomorrow morning before standup")]));
    }

    // A bug found 2026-09-01: a genuine soft/conditional ask ("if you
    // get time, maybe look at the slides") never appeared anywhere,
    // because `maybe_insert` dropped every non-high-confidence extraction
    // outright. Restored as a "Possibly" section, gated by this function
    // as the extra net a demoted tier needs -- see its own doc comment.
    #[test]
    fn candidate_is_safe_lets_soft_asks_through_but_not_broadcasts_or_withdrawals() {
        assert!(candidate_is_safe(
            "[Priya] if you get time, maybe look at the slides\n[You] sure, will do"
        ));
        assert!(!candidate_is_safe(
            "[Khadi Natural] Exclusive offer just for you! Flat 40% off, shop now. Reply STOP to unsubscribe."
        ));
        assert!(!candidate_is_safe(
            "[Priya] can you send the deck\n[Priya] actually never mind, I found it myself"
        ));
        assert!(!candidate_is_safe(
            "[Priya] no need to send the file, I already have it\n[You] ok"
        ));
    }

    /// Live, against the real reasoning backend: an example of a
    /// failure found 2026-09-09 -- Acme Nutrition's post-purchase survey
    /// matched none of `is_broadcast_message`'s keyword lists and came
    /// back from extraction as a HIGH-confidence task ("Acme Nutrition
    /// explicitly asked You to provide a rating"), so the old
    /// low-confidence-only guard never ran at all. `candidate_is_safe` is
    /// now checked for every confidence tier and falls back to the model
    /// (`is_broadcast_broad`) for phrasing the keyword list doesn't
    /// recognize -- this confirms it actually catches this real case, not
    /// just the standalone keyword-list assertions above.
    #[test]
    fn candidate_is_safe_catches_a_survey_request_the_keyword_list_never_saw() {
        if !deliberation::is_available() {
            eprintln!("skipping: no reasoning backend reachable on this machine");
            return;
        }
        let survey = "[Acme Nutrition] Thank you for choosing Acme Nutrition. We value your feedback and would love to know more about your shopping experience. Please rate your experience on a scale of 1 to 10, with 10 being the best experience.";
        assert!(!crate::resolution::is_broadcast_message(survey), "sanity check: this is exactly the phrasing the keyword list misses");
        assert!(!candidate_is_safe(survey), "a business survey/rating request must be refused, whatever confidence extraction reported it with");
    }

    #[test]
    fn extraction_prompt_carries_already_tracked_tasks_when_there_are_any() {
        // No history for this thread yet -- the prompt is exactly the
        // thread content, unchanged, not an empty "ALREADY TRACKED:" noop
        // section.
        assert_eq!(build_extraction_prompt(&[], "Conversation in WhatsApp with Arnav:\n[Arnav] hi"), "Conversation in WhatsApp with Arnav:\n[Arnav] hi");
        // Their own instructions lead the prompt, and nothing is added
        // when they have none.
        assert_eq!(reader_rules_text(&[], &[], &[]), "");
        let rules = reader_rules_text(&["promo groups".into()], &["anything from Sinead".into()], &["- Do not invent follow-ups from a call record".into()]);
        assert!(rules.starts_with("THE READER'S OWN INSTRUCTIONS"));
        assert!(rules.contains("- ignore: promo groups") && rules.contains("- pay attention to: anything from Sinead") && rules.contains("- lesson: Do not invent follow-ups"));
        assert!(!rules.lines().any(|l| l.starts_with('[')), "never a line the citation could mistake for a message");

        let tracked = vec![
            ("done".to_string(), "Schedule a meeting for tomorrow".to_string()),
            ("open".to_string(), "Send your resume to Arnav before 6pm".to_string()),
        ];
        let prompt = build_extraction_prompt(&tracked, "Conversation in WhatsApp with Arnav:\n[Arnav] hi");
        assert!(prompt.starts_with("ALREADY TRACKED"));
        assert!(prompt.contains("- [done] Schedule a meeting for tomorrow"));
        assert!(prompt.contains("- [open] Send your resume to Arnav before 6pm"));
        assert!(prompt.ends_with("Conversation in WhatsApp with Arnav:\n[Arnav] hi"));
    }

    // CASE 4: deadline phrasings, asserted against the actual resolved
    // instant -- "does it parse" is not the question, "does it land on the
    // right minute" is. Base is Wednesday 2026-08-26 10:00 local.
    #[test]
    fn deadline_phrases_resolve_to_the_right_instant() {
        let base = chrono::Local.with_ymd_and_hms(2026, 8, 26, 10, 0, 0).unwrap();
        let at = |phrase: &str| -> Option<(i32, u32, u32, u32, u32)> {
            let ms = parse_deadline_label(phrase, base.timestamp_millis())?;
            let dt = chrono::DateTime::from_timestamp_millis(ms)?.with_timezone(&chrono::Local);
            Some((dt.year(), dt.month(), dt.day(), dt.hour(), dt.minute()))
        };
        let eod = |y, m, d| Some((y, m, d, 23, 59));

        // Same day, with and without the prepositions people actually use.
        assert_eq!(at("today"), eod(2026, 8, 26));
        assert_eq!(at("eod"), eod(2026, 8, 26));
        assert_eq!(at("asap"), eod(2026, 8, 26));
        assert_eq!(at("before 6pm today"), Some((2026, 8, 26, 18, 0)));
        assert_eq!(at("by 5pm"), Some((2026, 8, 26, 17, 0)));
        assert_eq!(at("by 6:30pm"), Some((2026, 8, 26, 18, 30)));
        assert_eq!(at("17:30"), Some((2026, 8, 26, 17, 30)));

        // Tomorrow.
        assert_eq!(at("tomorrow"), eod(2026, 8, 27));
        assert_eq!(at("first thing tomorrow"), Some((2026, 8, 27, 9, 0)));
        assert_eq!(at("5pm tomorrow"), Some((2026, 8, 27, 17, 0)));

        // Weekdays -- "by friday" was silently dropped before today.
        assert_eq!(at("friday"), eod(2026, 8, 28));
        assert_eq!(at("by friday"), eod(2026, 8, 28));
        assert_eq!(at("next friday"), eod(2026, 9, 4));
        assert_eq!(at("monday"), eod(2026, 8, 31));
        assert_eq!(at("fri 5pm"), Some((2026, 8, 28, 17, 0)));

        // Relative.
        assert_eq!(at("in 2 hours"), Some((2026, 8, 26, 12, 0)));
        assert_eq!(at("in an hour"), Some((2026, 8, 26, 11, 0)));
        assert_eq!(at("in 30 minutes"), Some((2026, 8, 26, 10, 30)));
        assert_eq!(at("in 2 days"), eod(2026, 8, 28));
        assert_eq!(at("in a week"), eod(2026, 9, 2));

        // Week / month horizons. Documented readings: "eow" is this
        // Friday, "next week" is the end of next week, not its Monday.
        assert_eq!(at("eow"), eod(2026, 8, 28));
        assert_eq!(at("by end of week"), eod(2026, 8, 28));
        assert_eq!(at("next week"), eod(2026, 9, 4));
        assert_eq!(at("this weekend"), eod(2026, 8, 30));
        assert_eq!(at("by month end"), eod(2026, 8, 31));

        // Explicit dates.
        assert_eq!(at("by the 30th"), eod(2026, 8, 30));
        assert_eq!(at("aug 30"), eod(2026, 8, 30));
        assert_eq!(at("30 august"), eod(2026, 8, 30));
        assert_eq!(at("30/08"), eod(2026, 8, 30));
        assert_eq!(at("30-08-2026"), eod(2026, 8, 30));
        // A day already past this month rolls to next month.
        assert_eq!(at("the 3rd"), eod(2026, 9, 3));
        // A month already past rolls to next year.
        assert_eq!(at("jan 5"), eod(2027, 1, 5));

        // Still deliberately unparsed: no date is recoverable, so the raw
        // label is shown and the item simply doesn't sort by date.
        for phrase in ["sometime next quarter", "before the call", "when you get a chance", "soon", "later", "none"] {
            assert_eq!(at(phrase), None, "{phrase:?} should not resolve to a date");
        }
    }

    // CASE 3: a thread seen for the first time is read in full (watermark
    // 0); after that only genuinely new messages are, with a 30-minute
    // overlap so a request and its reply share a prompt. The watermark
    // lives in the database, so a restart does not re-read history.
    #[test]
    fn first_sight_reads_history_then_only_new_messages() {
        let storage = crate::storage::Storage::in_memory_for_tests();
        let id = storage.upsert_conversation("WhatsApp", "WhatsApp|Rahul", "Rahul", None, 1_000);
        for (i, text) in ["older message", "another older one", "the newest one"].iter().enumerate() {
            storage.insert_message(&id, Some("Rahul"), "incoming", text, 1_000 + i as i64 * 1_000, 1);
        }
        // Never extracted before: everything is visible.
        assert_eq!(storage.get_conversation_extraction_ts(&id), 0);
        assert_eq!(storage.get_messages_since(&id, 0).len(), 3, "first sight reads the whole visible history");

        // After extraction the watermark advances past them.
        storage.set_conversation_extraction_ts(&id, 3_000);
        assert!(storage.get_messages_since(&id, 3_000).is_empty(), "already-read messages are not re-read");

        // A new message arrives; the overlap window still includes recent
        // context so a reply can be matched to its request.
        storage.insert_message(&id, Some("Rahul"), "incoming", "brand new", 4_000, 2);
        assert_eq!(storage.get_messages_since(&id, 3_000).len(), 1);
        let overlap_start = 3_000i64.saturating_sub(CONVERSATION_EXTRACTION_OVERLAP_MS);
        assert_eq!(storage.get_messages_since(&id, overlap_start).len(), 4, "overlap re-reads recent context");
    }

    #[test]
    fn format_thread_labels_the_reader_as_you() {
        let m = |dir: &str, sender: Option<&str>, text: &str| crate::storage::Message {
            id: 0,
            conversation_id: "c".into(),
            sender: sender.map(str::to_string),
            direction: dir.into(),
            text: text.into(),
            ts_utc: 0,
            source_event_id: None,
            reply_to_text: None,
        };
        let thread = format_thread(&[
            m("incoming", Some("Rahul (Boss)"), "can you send the PDF?"),
            m("outgoing", Some("You"), "sure"),
            m("unknown", None, "ok?"),
        ], &[]);
        assert_eq!(thread, "[Rahul (Boss)] can you send the PDF?\n[You] sure\n[Unknown] ok?");
    }

    /// Live 2026-10-01: Telegram's notice of Dhruv's ❤️ on the reader's
    /// own launch post quotes the reader's words. Shown as `[Dhruv] ❤️ to
    /// your "… Would love you to try it …"`, the model read the reader's
    /// pitch as Dhruv's request. The model gets the fact, never the quote,
    /// and a reaction alone is nothing to extract from.
    #[test]
    fn format_thread_hands_the_model_a_reaction_and_not_the_readers_quoted_words() {
        let m = |dir: &str, sender: Option<&str>, text: &str| crate::storage::Message {
            id: 0,
            conversation_id: "c".into(),
            sender: sender.map(str::to_string),
            direction: dir.into(),
            text: text.into(),
            ts_utc: 0,
            source_event_id: None,
            reply_to_text: None,
        };
        let pitch = "I just launched Smart Jelly! Would love you to try it on your Mac and tell me what's broken.";
        let notice = format!("❤️ to your \"🖼 {pitch}\"");
        let thread = format_thread(&[m("outgoing", Some("You"), pitch), m("incoming", Some("Dhruv"), &notice)], &[]);
        assert_eq!(thread, format!("[You] {pitch}\n[Dhruv] (reacted to your message)"));
        assert!(!thread_has_substance(&[m("incoming", Some("Dhruv"), &notice)]), "a reaction alone is nothing to extract from");
        assert!(thread_has_substance(&[m("incoming", Some("Dhruv"), "can you send me the build?")]));
    }

    /// A bug found 2026-09-03: a 3-person WhatsApp group had "Harbour
    /// Cafe: @Arnav Dhawan hi" immediately followed by "Harbour
    /// Cafe: Please share the new business model doc" -- genuinely
    /// addressed to the reader -- and it was never extracted, because the
    /// model was never told "Arnav Dhawan" *was* the reader; nothing
    /// in the window carried a "You:"/"Me:" label. `format_thread` now
    /// rewrites a mention of the reader's own known identity into "You",
    /// the same word an outgoing line already gets.
    #[test]
    fn format_thread_marks_a_mention_of_the_readers_own_identity_as_you() {
        let m = |dir: &str, sender: Option<&str>, text: &str| crate::storage::Message {
            id: 0, conversation_id: "c".into(), sender: sender.map(str::to_string),
            direction: dir.into(), text: text.into(), ts_utc: 0, source_event_id: None, reply_to_text: None,
        };
        let identities = vec!["Arnav Dhawan".to_string()];
        let thread = format_thread(&[
            m("incoming", Some("Harbour Cafe"), "@Arnav Dhawan hi"),
            m("incoming", Some("Harbour Cafe"), "Please share the new business model doc"),
        ], &identities);
        assert_eq!(thread, "[Harbour Cafe] @You hi\n[Harbour Cafe] Please share the new business model doc");

        // A different, unrelated word that merely *starts with* the
        // identity's name must not be rewritten -- word-boundary only,
        // mirroring `relevance::mentions_identity`'s own matching exactly.
        let thread = format_thread(&[m("incoming", Some("Rahul"), "Arnavosh said hi")], &["Arnav".to_string()]);
        assert_eq!(thread, "[Rahul] Arnavosh said hi");

        // No mention at all -- untouched, exactly as before this existed.
        let thread = format_thread(&[m("incoming", Some("Kamran"), "please fix trade issue")], &identities);
        assert_eq!(thread, "[Kamran] please fix trade issue");
    }

    // CASES 1 and 5: several distinct requests arriving together. Each
    // must come back as its own task, faithful to the message -- not
    // merged, not dropped, not invented.
    #[test]
    fn extraction_handles_several_requests_at_once_without_jumbling() {
        if !deliberation::is_available() {
            eprintln!("skipping: no reasoning backend configured");
            return;
        }
        let thread = "Conversation in WhatsApp with Rahul (Boss):\n\
                      [Rahul (Boss)] can you send me the signed contract PDF by 6pm?\n\
                      [Rahul (Boss)] also book the meeting room for Thursday\n\
                      [Rahul (Boss)] and please pay the AWS invoice today\n\
                      [You] sure";
        let raw = deliberation::extract_task(thread).expect("model should respond");
        let tasks = parse_extraction_responses(&raw, 0);
        let all = tasks.iter().map(|t| t.description.to_lowercase()).collect::<Vec<_>>().join(" | ");
        println!("CASE 1/5 -> {} task(s): {all}", tasks.len());
        assert!(tasks.len() >= 3, "expected all three requests, got {}: {raw}", tasks.len());
        assert!(all.contains("contract") || all.contains("pdf"), "missing the PDF task: {all}");
        assert!(all.contains("room"), "missing the room task: {all}");
        assert!(all.contains("invoice") || all.contains("aws"), "missing the invoice task: {all}");
        // Each task must be its own item, not three glued together.
        for t in &tasks {
            let d = t.description.to_lowercase();
            let topics = [d.contains("contract") || d.contains("pdf"), d.contains("room"), d.contains("invoice") || d.contains("aws")];
            assert!(topics.iter().filter(|x| **x).count() <= 1, "task mixes topics: {:?}", t.description);
        }
    }

    /// A bug found 2026-09-04: "Also, share me the Product demo..."
    /// right after "Can you share me the product research doc" produced
    /// exactly one task, titled only after the first request -- the
    /// second, distinct deliverable was never separately trackable. Both
    /// are on the same general topic (unlike the contract/room/invoice
    /// case above), which is exactly the shape rule 6's newest example
    /// targets.
    #[test]
    fn a_second_related_ask_right_after_a_first_is_still_its_own_task() {
        if !deliberation::is_available() {
            eprintln!("skipping: no reasoning backend configured");
            return;
        }
        let thread = "Conversation in WhatsApp with Kamran Mehra:\n\
                      [Kamran Mehra] You know, Can you share me the product research doc !!\n\
                      [Kamran Mehra] Also, share me the Product demo a prototype of what you have researched !!\n\
                      [You] ok";
        let raw = deliberation::extract_task(thread).expect("model should respond");
        let tasks = parse_extraction_responses(&raw, 0);
        let all = tasks.iter().map(|t| t.description.to_lowercase()).collect::<Vec<_>>().join(" | ");
        println!("related-asks case -> {} task(s): {all}", tasks.len());
        assert!(tasks.len() >= 2, "expected both the doc and the demo as separate tasks, got {}: {raw}", tasks.len());
        assert!(all.contains("doc") || all.contains("research"), "missing the doc task: {all}");
        assert!(all.contains("demo") || all.contains("prototype"), "missing the demo task: {all}");
    }

    // CASE 2, model side: a promise must not resolve an extracted task.
    /// Regression, 2026-08-28: the same commitment listed twice, once
    /// credited to WhatsApp and once to Google Chrome.
    #[test]
    fn one_commitment_seen_through_two_windows_is_one_task() {
        let storage = Storage::in_memory_for_tests();
        storage.insert_task(
            "Make a pitchdeck by tomorrow", None, None, "WhatsApp", Some("Arnav"),
            "snippet", None, Some("tomorrow"), "high", None,
        );
        // The same request, read through the browser instead.
        assert!(
            storage.has_similar_open_task("Make a pitchdeck by tomorrow"),
            "which window saw it is not part of what a task is",
        );
        // Trailing punctuation and casing are not differences.
        assert!(storage.has_similar_open_task("make a pitchdeck by tomorrow."));
        // A genuinely different commitment still gets through.
        assert!(!storage.has_similar_open_task("Send the invoice by Friday"));

        // And the repair for what already landed twice.
        storage.insert_task(
            "Make a pitchdeck by tomorrow", None, None, "Google Chrome", Some("Arnav"),
            "snippet", None, Some("tomorrow"), "high", None,
        );
        storage.insert_task(
            "Send the invoice by Friday", None, None, "Google Chrome", Some("Rahul"),
            "snippet", None, Some("friday"), "high", None,
        );
        assert_eq!(storage.dedupe_open_tasks(), 1, "only the duplicate is folded away");
        let open: Vec<_> = storage.list_tasks().into_iter().filter(|t| t.status == "open").collect();
        assert_eq!(open.len(), 2);
        // The oldest copy is the one kept -- the user may already have acted on it.
        assert!(open.iter().any(|t| t.source_app_name == "WhatsApp"));
        // The loser is dismissed rather than deleted -- it leaves the list
        // (`list_tasks` excludes dismissed) but the row survives, so the
        // call is reversible instead of destroying something the user may
        // have wanted.
        assert_eq!(storage.list_tasks().len(), 2, "the duplicate is gone from the list");
        // Idempotent.
        assert_eq!(storage.dedupe_open_tasks(), 0);
    }

    /// Regression, 2026-08-28: activity was captured and no task
    /// appeared, because the request was one character too short.
    #[test]
    fn a_short_request_is_substantial_enough_to_extract() {
        let msg = |direction: &str, text: &str| crate::storage::Message {
            id: 0,
            conversation_id: "c".into(),
            sender: Some("Arnav".into()),
            direction: direction.into(),
            text: text.into(),
            ts_utc: 1_000,
            source_event_id: None,
            reply_to_text: None,
        };
        // An example. 24 characters.
        assert_eq!("Please share your resume".chars().count(), 24);
        assert!(thread_has_substance(&[msg("incoming", "Please share your resume")]));
        // Other short requests that used to be dropped.
        for short in ["Send me the PDF", "Call me at 5", "can you review this?", "pls send invoice"] {
            assert!(thread_has_substance(&[msg("incoming", short)]), "{short:?}");
        }
        // Chatter with nothing asked stays out.
        assert!(!thread_has_substance(&[msg("incoming", "haha")]));
        assert!(!thread_has_substance(&[msg("incoming", "ok cool")]));
        assert!(!thread_has_substance(&[]));
        // A long statement still qualifies without being a request.
        assert!(thread_has_substance(&[msg(
            "incoming",
            "the deployment finished and the new build is live on staging now",
        )]));
    }

    /// Regression, 2026-08-30, both from the same WhatsApp thread.
    #[test]
    fn the_reader_asking_is_not_the_reader_owing() {
        let msg = |direction: &str, text: &str| crate::storage::Message {
            id: 0,
            conversation_id: "c".into(),
            sender: Some(if direction == "outgoing" { "You" } else { "Arnav" }.into()),
            direction: direction.into(),
            text: text.into(),
            ts_utc: 1_000,
            source_event_id: None,
            reply_to_text: None,
        };
        let thread = vec![
            msg("incoming", "Please share your resume"),
            msg("outgoing", "yes sharing in a while"),
            msg("incoming", "Also share the notion link to proof of work"),
            msg("outgoing", "ok"),
            msg("outgoing", "Send me your email id"),
            msg("incoming", "let me check"),
        ];
        // The model turned the reader's own ask into their to-do.
        assert!(echoes_a_request_the_reader_sent("Share your email id", &thread));
        // The genuine tasks in the same thread are untouched.
        assert!(!echoes_a_request_the_reader_sent("Share your resume with Arnav", &thread));
        assert!(!echoes_a_request_the_reader_sent("Share the notion link to proof of work", &thread));
        // A commitment the reader made is still theirs -- it is not a request.
        let promised = vec![
            msg("incoming", "can you update the website"),
            msg("outgoing", "I will update the website tonight"),
        ];
        assert!(!echoes_a_request_the_reader_sent("Update the website", &promised));
    }

    /// A bug found 2026-09-05: the reader's own short request ("Send
    /// me your linkedin") named no one, but the model's inverted task
    /// naturally named the counterparty ("Send Kamran Mehra your
    /// LinkedIn") -- exactly as every extraction worked example
    /// instructs it to. One-directional overlap alone let this through
    /// (2 shared words / 4 in the longer description = 0.5, under the
    /// 0.6 bar); checking the reverse direction too catches it (2/2 = 1.0).
    #[test]
    fn a_short_request_padded_with_the_counterpartys_name_is_still_recognized_as_an_echo() {
        let msg = |direction: &str, text: &str| crate::storage::Message {
            id: 0, conversation_id: "c".into(), sender: Some(if direction == "outgoing" { "You" } else { "Kamran Mehra" }.into()),
            direction: direction.into(), text: text.into(), ts_utc: 1_000, source_event_id: None, reply_to_text: None,
        };
        let thread = vec![
            msg("incoming", "Happy Janmashtami"),
            msg("outgoing", "thanks"),
            msg("outgoing", "jao parth ab kam karo"),
            msg("outgoing", "Send me your linkedin"),
        ];
        assert!(echoes_a_request_the_reader_sent("Send Kamran Mehra your LinkedIn", &thread));
    }

    /// A bug found 2026-09-05: the reader's own "Call me asap" (a
    /// request the reader sent to Kamran, asking Kamran to call the
    /// reader back) came back inverted as "Call Kamran Mehra" -- a task
    /// asking the reader to do the opposite of what "call me" means. See
    /// `content_words`'s "asap" entry for why the overlap ratio missed
    /// this before that fix.
    #[test]
    fn a_short_urgent_request_is_still_recognized_as_an_echo() {
        let msg = |direction: &str, text: &str| crate::storage::Message {
            id: 0, conversation_id: "c".into(), sender: Some(if direction == "outgoing" { "You" } else { "Kamran Mehra" }.into()),
            direction: direction.into(), text: text.into(), ts_utc: 1_000, source_event_id: None, reply_to_text: None,
        };
        let thread = vec![msg("outgoing", "Call me asap")];
        assert!(echoes_a_request_the_reader_sent("Call Kamran Mehra", &thread));
    }

    /// Diagnostic: what does the model say about a withdrawn request?
    #[test]
    #[ignore]
    fn live_withdrawal_probe() {
        if !deliberation::is_available() {
            eprintln!("skipping: Ollama not reachable");
            return;
        }
        let prompt = "OPEN TASKS:\n- id=t1 : Send the invoice to Arnav\n\n\
                      NEW MESSAGES IN THIS CONVERSATION (oldest first):\n\
                      [Arnav] invoice bhej dena\n\
                      [Arnav] rehne do bhai, mil gaya mujhe\n";
        println!("--- RAW ---\n{}\n--- END ---", crate::deliberation::resolve_tasks(prompt).unwrap());
    }

    /// Diagnostic: the delivery the resolver missed.
    #[test]
    #[ignore]
    fn live_delivery_probe() {
        if !deliberation::is_available() {
            eprintln!("skipping: Ollama not reachable");
            return;
        }
        let prompt = "OPEN TASKS:\n- id=t1 : Share the new workflow with Arnav by tomorrow\n\n\
                      NEW MESSAGES IN THIS CONVERSATION (oldest first):\n\
                      [Arnav] Please share the new workflow by tomorrow\n\
                      [You] ok I will try\n\
                      [You] Jellysync_AI_Business_Model_GTM.docx\n\
                      [You] jellysync workflow\n\
                      [Arnav] Thanks for this\n";
        let raw = crate::deliberation::resolve_tasks(prompt).expect("model should respond");
        println!("--- RESOLUTION RAW ---\n{raw}\n--- END ---");
        let resolved = crate::resolution::parse_resolution_response(&raw, &["t1".to_string()]);
        println!("parsed resolutions: {resolved:?}");
    }

    /// Diagnostic: who does the model think owns a request the reader sent?
    #[test]
    #[ignore]
    fn live_owner_probe() {
        if !deliberation::is_available() {
            eprintln!("skipping: Ollama not reachable");
            return;
        }
        let thread = "[You] Send me your email id\n[Arnav] let me check\n";
        let raw = deliberation::extract_task(thread).expect("model should respond");
        println!("--- OWNER RAW ---\n{raw}\n--- END ---");
        for t in parse_extraction_responses(&raw, 1_756_300_000_000) {
            println!("  -> {:?}", t.description);
        }
    }

    /// Diagnostic against the live model, with an example thread: two
    /// separate requests in one batch.
    #[test]
    #[ignore]
    fn live_multi_task_probe() {
        if !deliberation::is_available() {
            eprintln!("skipping: Ollama not reachable");
            return;
        }
        let thread = "[Arnav] Hi\n\
                      [Arnav] Please share your resume\n\
                      [You] yes sharing in a while\n\
                      [Arnav] Also share the notion link to proof of work\n\
                      [You] ok\n";
        let raw = deliberation::extract_task(thread).expect("model should respond");
        println!("--- RAW ---\n{raw}\n--- END ---");
        let parsed = parse_extraction_responses(&raw, 1_756_300_000_000);
        println!("parsed {} task(s):", parsed.len());
        for t in &parsed {
            println!("  - {:?} deadline={:?}", t.description, t.deadline_label);
        }
    }

    #[test]
    fn a_promise_does_not_resolve_an_extracted_task() {
        if !deliberation::is_available() {
            eprintln!("skipping: no reasoning backend configured");
            return;
        }
        let prompt = "OPEN TASKS:\n- id=t1 : Send the signed contract PDF to Rahul (Boss)\n\n\
                      NEW MESSAGES IN THIS CONVERSATION (oldest first):\n\
                      [You] sharing in a while\n";
        let raw = crate::deliberation::resolve_tasks(prompt).expect("model should respond");
        let resolved = crate::resolution::parse_resolution_response(&raw, &["t1".to_string()]);
        println!("CASE 2 (model) -> {raw}");
        assert!(resolved.is_empty(), "\"sharing in a while\" is a promise, not delivery: {raw}");
    }

    #[test]
    fn deadline_by_time_parses_same_day_time() {
        let ts = chrono::Local.with_ymd_and_hms(2026, 8, 19, 9, 0, 0).unwrap().timestamp_millis();
        let deadline = parse_deadline_label("by 5pm", ts).expect("'by 5pm' should parse");
        let dt = chrono::DateTime::from_timestamp_millis(deadline).unwrap().with_timezone(&chrono::Local);
        assert_eq!(dt.hour(), 17);
    }
}

// ===================== work in progress (app layer) =========================

/// Whether a message the user sent says a document is finished. Even a
/// yes only proposes, see `Storage::track_progress`.
const PROGRESS_JUDGE_SYSTEM: &str = crate::named_prompt!("tasks.progress_judge_system", "You are reading ONE message the user sent, about a document they were working on (THE DOCUMENT, THE TASK and THE MESSAGE THEY SENT). Decide whether the message says the document is FINISHED or DELIVERED (done, sent, shared, submitted, final), as opposed to still being worked on, planned, or merely mentioned.\n\nOnly the message counts. \"almost there\", \"working on it\", \"will send tonight\" are NOT finished. \"sent it\", \"here's the final deck\", \"done, check your inbox\" ARE.\n\nSay how sure you are. \"high\" when the message plainly states the thing is done, sent or delivered; \"low\" when it only suggests it (\"should be done\", \"think I sent it\", a question, a joke). When unsure whether it is finished at all, answer false.\n\nRespond with a single JSON object and nothing else:\n{\"finished\": true|false, \"confidence\": \"high\"|\"low\", \"why\": \"<the words in the message that decide it>\"}");

const PROGRESS_ASSISTANT_SYSTEM: &str = crate::named_prompt!("tasks.progress_assistant_system", "You are reading what the user was just doing in an AI assistant app (a chat with an AI assistant, or a coding assistant), and the list of their OPEN TASKS, numbered. A task may list work the user said was not for it (\"Not this\"): a session like that is not work on that task. Decide whether this session is real work ON one of those tasks (making, writing, building, researching or planning the thing the task is about), as opposed to unrelated work, or merely mentioning a similar topic.\n\nPick a task only when the session is clearly doing it. Different words for the same thing count (\"launch film\" is work on \"Create launch video\"); a different project that shares a word does not. When unsure, pick none.\n\nRespond with a single JSON object and nothing else:\n{\"task\": <the task's number, or null>, \"topic\": \"<3 to 6 words naming what the session is working on>\", \"why\": \"<one short sentence>\"}");

const PROGRESS_SOCIAL_SYSTEM: &str = crate::named_prompt!("tasks.progress_social_system", "You are reading what the user just did on X (formerly Twitter) in their browser, captured from the screen, and the list of their OPEN TASKS, numbered. Some tasks are done ON X: posting or announcing something, a thread, replying to or quoting a post, sending a direct message, following an account, updating their profile.\n\nDecide whether the screen shows the user HAVING DONE one of these tasks on X.\n- DONE means published or sent: their own post, reply or message appears as posted or sent (under their own name and handle, or with the site's confirmation that it was sent), or their profile shows the change.\n- NOT done: a draft still in the compose box, someone else's post, reading the timeline, or a similar topic.\n- Working on it but not published yet: pick the task with done=false.\nThe screen text may be in any language; judge what it means.\n\nDifferent words for the same thing count (\"announce the benchmark\" is done by a post sharing the benchmark result). A post about a different project that shares a word does not. When unsure, pick none.\n\nRespond with a single JSON object and nothing else:\n{\"task\": <the task's number, or null>, \"done\": true|false, \"evidence\": \"<the words of their published post, reply or message, copied exactly from the screen>\", \"why\": \"<one short sentence>\"}");

const PROGRESS_SCREEN_SYSTEM: &str = crate::named_prompt!("tasks.progress_screen_system", "You are reading web pages the user had on screen (PAGES ON SCREEN: numbered, one short excerpt each with its time, title and address) and the list of their OPEN TASKS, numbered. Some tasks are finished on a page: a setting switched, a form submitted, something published, deleted, paid, approved, sent from a site, or a page that confirms the thing is now the case.\n\nSay which pages, if any, show one of these tasks HAVING BEEN DONE. List ONLY those. A page that is merely about the task's topic, where the thing could be done but was not, a settings page with the old value, a draft, someone else's page, a sign-in or a search: not a match, leave it out. Most passes find nothing.\n- Done means the page itself states the outcome the task asked for: a confirmation line, a status that now reads the way the task wanted, the thing present or absent as asked.\n- Judge by what the page says, not by a shared word. The page may be in any language.\n- The quote must be the page's own words, copied exactly, that state the outcome.\n- Confidence: \"high\" when the page plainly states the outcome (a confirmation, a changed status); \"low\" when the page shows the result but does not say so in words. A wrong \"done\" costs trust; when in doubt, leave the task out.\n- Reply and follow-up tasks about messages are not done on a page unless the page is where that message was sent and shows it sent.\n\nRespond with a single JSON object and nothing else, with an empty list for none:\n{\"matches\": [{\"task\": <the task's number>, \"page\": <the page's number>, \"confidence\": \"high\"|\"low\", \"quote\": \"<the page's words, copied exactly>\", \"why\": \"<one short sentence>\"}]}");

/// What the model made of one page against one task.
#[derive(Debug, Clone, PartialEq)]
pub struct ScreenVerdict {
    pub task_id: String,
    pub page: usize,
    pub done: bool,
    pub quote: String,
    pub why: String,
}

/// Pages on screen against the open tasks: a sure match closes the task
/// with the page's words, an unsure one is proposed on the card. Returns
/// whether anything changed. One model call for the whole batch.
fn judge_screen_pages(app: &tauri::AppHandle, storage: &Storage, pages: &[crate::storage::ScreenPage], candidates: &[(String, String)]) -> bool {
    if pages.is_empty() || candidates.is_empty() {
        return false;
    }
    let tasks = candidates.iter().enumerate().map(|(i, (_, d))| format!("{}. {d}", i + 1)).collect::<Vec<_>>().join("\n");
    let listed = pages
        .iter()
        .enumerate()
        .map(|(i, p)| {
            let when = chrono::DateTime::<chrono::Utc>::from_timestamp_millis(p.at)
                .map(|d| d.with_timezone(&chrono::Local).format("%d %b %H:%M").to_string())
                .unwrap_or_default();
            format!("{}. [{when}] {} ({})\n{}", i + 1, p.title.trim(), p.url, p.text)
        })
        .collect::<Vec<_>>()
        .join("\n\n");
    let prompt = format!("OPEN TASKS:\n{tasks}\n\nPAGES ON SCREEN:\n{listed}");
    let Ok(raw) = crate::openai::generate_json(PROGRESS_SCREEN_SYSTEM, &prompt, "progress_screen") else {
        println!("[progress] could not judge {} page(s) against the open tasks", pages.len());
        return false;
    };
    let mut changed = false;
    for v in parse_screen_verdicts(&raw, candidates, pages) {
        let page = &pages[v.page];
        let description = candidates.iter().find(|(id, _)| *id == v.task_id).map(|(_, d)| d.as_str()).unwrap_or("");
        if v.done && storage.complete_from_screen(&v.task_id, page, &v.quote) {
            changed = true;
            crate::notify::show_task_detected(app, &format!("Done: {description}"));
            println!("[progress] {description:?} closed on screen: {} ({})", page.title.trim(), v.why);
            crate::resolution::enqueue_resolution_audit(storage, &v.task_id);
        } else if !v.done && storage.propose_from_screen(&v.task_id, description, page, &v.quote, &v.why) {
            changed = true;
            println!("[progress] {description:?} looks done on screen: {} ({})", page.title.trim(), v.why);
        }
    }
    changed
}

/// The model's matches, kept only when they name a real task and a real
/// page and quote words that are really on that page. No quote, no
/// match: a page claim without the page's words is nothing.
fn parse_screen_verdicts(raw: &str, candidates: &[(String, String)], pages: &[crate::storage::ScreenPage]) -> Vec<ScreenVerdict> {
    let Ok(json) = serde_json::from_str::<serde_json::Value>(raw.trim()) else { return Vec::new() };
    let squash = |t: &str| t.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase();
    let mut out = Vec::new();
    for m in json.get("matches").and_then(|v| v.as_array()).cloned().unwrap_or_default() {
        let Some(t) = m.get("task").and_then(|v| v.as_u64()).and_then(|n| (n as usize).checked_sub(1)) else { continue };
        let Some(p) = m.get("page").and_then(|v| v.as_u64()).and_then(|n| (n as usize).checked_sub(1)) else { continue };
        let (Some((id, _)), Some(page)) = (candidates.get(t), pages.get(p)) else { continue };
        let quote = m.get("quote").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
        if quote.chars().count() < 8 || !squash(&format!("{} {}", page.title, page.text)).contains(&squash(&quote)) {
            continue;
        }
        if out.iter().any(|v: &ScreenVerdict| v.task_id == *id) {
            continue;
        }
        // Every match is a "done"; `done` here means sure enough to close
        // without asking. The first pass (2026-11-09) listed non-matches
        // with done=false and a why that said "not done", and they were
        // proposed as finished; a match is now only ever a done.
        if m.get("done").and_then(|v| v.as_bool()) == Some(false) {
            continue;
        }
        out.push(ScreenVerdict {
            task_id: id.clone(),
            page: p,
            done: m.get("confidence").and_then(|v| v.as_str()).map(|c| c.eq_ignore_ascii_case("high")).unwrap_or(false),
            quote,
            why: m.get("why").and_then(|v| v.as_str()).unwrap_or("").trim().to_string(),
        });
    }
    out
}

const SCREEN_BACKFILL_SETTING: &str = "screen_done_backfilled_v3";
const SCREEN_BACKFILL_DAYS: i64 = 30;
const SCREEN_BACKFILL_PAGES: usize = 900;
const SCREEN_BACKFILL_BATCH: usize = 30;

/// Once, when the done-on-screen judge arrives (2026-11-09): the last
/// thirty days of pages against the open tasks, in batches, so a loop
/// finished on a page before today can close. The setting remembers.
pub fn backfill_screen_once(app: &tauri::AppHandle) {
    let storage = app.state::<Storage>();
    if storage.get_string_setting(SCREEN_BACKFILL_SETTING, "") == "done" {
        return;
    }
    // The first pass proposed pages its own reading called "not done";
    // those proposals go before this one looks again.
    let dropped = storage.forget_screen_proposals();
    if dropped > 0 {
        println!("[progress] dropped {dropped} proposal(s) from the first look at pages");
    }
    let now = crate::jobs::now_ms();
    let candidates: Vec<(String, String)> = storage
        .list_tasks()
        .into_iter()
        .filter(|t| (t.status == "open" || t.status == "snoozed") && t.kind == "task")
        .map(|t| (t.id, t.description))
        .collect();
    let pages = storage.screen_pages_between(now - SCREEN_BACKFILL_DAYS * 24 * 3_600_000, now, SCREEN_BACKFILL_PAGES);
    let mut changed = false;
    for batch in pages.chunks(SCREEN_BACKFILL_BATCH) {
        if judge_screen_pages(app, &storage, batch, &candidates) {
            changed = true;
        }
    }
    storage.set_string_setting(SCREEN_BACKFILL_SETTING, "done");
    println!("[progress] looked once over {} page(s) from the last {SCREEN_BACKFILL_DAYS} days for {} open task(s)", pages.len(), candidates.len());
    if changed {
        let _ = app.emit("tasks-changed", ());
    }
}

/// What the model made of a stretch on X.
#[derive(Debug, Clone, PartialEq)]
pub struct SocialVerdict {
    pub task_id: String,
    pub done: bool,
    pub evidence: String,
    pub why: String,
}

/// Which open task a stretch on X did (or worked on), read by the model.
fn judge_social_session(site: &str, text: &str, candidates: &[(String, String)]) -> Option<SocialVerdict> {
    let list = candidates
        .iter()
        .enumerate()
        .map(|(i, (_, d))| format!("{}. {d}", i + 1))
        .collect::<Vec<_>>()
        .join("\n");
    let prompt = format!("OPEN TASKS:\n{list}\n\nWHAT WAS ON SCREEN ON {site}:\n{text}");
    let raw = crate::openai::generate_json(PROGRESS_SOCIAL_SYSTEM, &prompt, "progress_social").ok()?;
    parse_social_verdict(&raw, candidates, text)
}

/// The model's reply, kept only when it names a real task -- and, to
/// count as done, quotes words that are really on the screen. A
/// paraphrase or an invented post cannot close anything; it is demoted
/// to progress.
fn parse_social_verdict(raw: &str, candidates: &[(String, String)], screen: &str) -> Option<SocialVerdict> {
    let json: serde_json::Value = serde_json::from_str(raw.trim()).ok()?;
    let n = json.get("task")?.as_u64()? as usize;
    let (id, _) = candidates.get(n.checked_sub(1)?)?;
    let evidence = json.get("evidence").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
    let why = json.get("why").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
    let squash = |t: &str| t.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase();
    let quoted = evidence.chars().count() >= 8 && squash(screen).contains(&squash(&evidence));
    let done = json.get("done").and_then(|v| v.as_bool()).unwrap_or(false) && quoted;
    Some(SocialVerdict { task_id: id.clone(), done, evidence, why })
}

/// Which open task an AI assistant session was for, read by the model.
/// `None` for none, or for an answer that is not one of the numbers.
fn match_assistant_session(tool: &str, text: &str, candidates: &[(String, String)], not_this: &std::collections::HashMap<String, Vec<String>>) -> Option<(String, String, String)> {
    let list = assistant_task_list(candidates, not_this);
    let prompt = format!("OPEN TASKS:\n{list}\n\nTHE {tool} SESSION (what was on screen):\n{text}");
    let raw = crate::openai::generate_json(PROGRESS_ASSISTANT_SYSTEM, &prompt, "progress_assistant").ok()?;
    parse_assistant_match(&raw, candidates)
}

/// The numbered tasks the model reads, each with the work the person said
/// was not for it ("Not this"), so the model can tell a
/// different project apart. Pure, for the tests.
fn assistant_task_list(candidates: &[(String, String)], not_this: &std::collections::HashMap<String, Vec<String>>) -> String {
    candidates
        .iter()
        .enumerate()
        .map(|(i, (id, d))| match not_this.get(id).filter(|t| !t.is_empty()) {
            Some(titles) => {
                let quoted: Vec<String> = titles.iter().rev().take(5).map(|t| format!("\"{t}\"")).collect();
                format!("{}. {d} (the user said this work was NOT for it: {})", i + 1, quoted.join("; "))
            }
            None => format!("{}. {d}", i + 1),
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// `(task_id, topic, why)` from the model's reply, when it names a real
/// task number. A topic is required -- it is what the task's thread shows.
fn parse_assistant_match(raw: &str, candidates: &[(String, String)]) -> Option<(String, String, String)> {
    let json: serde_json::Value = serde_json::from_str(raw.trim()).ok()?;
    let n = json.get("task")?.as_u64()? as usize;
    let (id, _) = candidates.get(n.checked_sub(1)?)?;
    let topic = json.get("topic").and_then(|v| v.as_str()).map(str::trim).filter(|t| !t.is_empty())?;
    let why = json.get("why").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
    Some((id.clone(), topic.chars().take(80).collect(), why))
}

/// One pass of progress tracking, with its consequences: completions
/// announced, proposals raised, mentions read by the model. Runs on the
/// periodic tick; cheap when nothing changed (a watermark read and one
/// indexed query).
pub fn track_progress(app: &tauri::AppHandle) {
    let storage = app.state::<Storage>();
    let now = crate::jobs::now_ms();
    let started = std::time::Instant::now();
    let effects = storage.track_progress(now);
    // Always logged: the pass takes the database lock the main window's
    // commands wait on, so how long it ran is the number to watch.
    println!("[progress] pass in {}ms: {} effect(s)", started.elapsed().as_millis(), effects.len());
    if effects.is_empty() {
        return;
    }
    let mut changed = false;
    // Work the person said was not for a loop ("Not this").
    let not_this = storage.progress_not_this_list();
    let not_this_by = crate::storage::not_this_by_task(&not_this);
    for effect in effects {
        match effect {
            crate::storage::ProgressEffect::Completed { task_id, description, evidence } => {
                changed = true;
                crate::notify::show_task_detected(app, &format!("Done: {description}"));
                println!("[progress] {description:?} closed -- {evidence}");
                crate::resolution::enqueue_resolution_audit(&storage, &task_id);
            }
            crate::storage::ProgressEffect::Proposed { description, evidence, .. } => {
                changed = true;
                println!("[progress] {description:?} looks finished -- {evidence}");
            }
            crate::storage::ProgressEffect::AssistantSession { tool, app_name, first_seen, last_seen, text, candidates } => {
                let Some((task_id, topic, why)) = match_assistant_session(&tool, &text, &candidates, &not_this_by) else {
                    println!("[progress] {tool} session matched no open task");
                    continue;
                };
                if crate::storage::is_not_this(&not_this, &task_id, &topic) {
                    println!("[progress] {tool} session {topic:?} was turned down for that loop before");
                    continue;
                }
                if storage.record_assistant_progress(&task_id, &topic, &tool, &app_name, first_seen, last_seen) {
                    changed = true;
                    let description = candidates.iter().find(|(id, _)| *id == task_id).map(|(_, d)| d.as_str()).unwrap_or("");
                    println!("[progress] {tool} session is work on {description:?}: {topic} ({why})");
                }
            }
            crate::storage::ProgressEffect::ScreenPages { pages, candidates } => {
                if judge_screen_pages(app, &storage, &pages, &candidates) {
                    changed = true;
                }
            }
            crate::storage::ProgressEffect::SocialSession { site, app_name, first_seen, last_seen, text, candidates } => {
                let Some(v) = judge_social_session(&site, &text, &candidates) else {
                    println!("[progress] {site} session matched no open task");
                    continue;
                };
                let description = candidates.iter().find(|(id, _)| *id == v.task_id).map(|(_, d)| d.clone()).unwrap_or_default();
                if v.done && storage.complete_from_social(&v.task_id, &site, &v.evidence, last_seen) {
                    changed = true;
                    crate::notify::show_task_detected(app, &format!("Done: {description}"));
                    println!("[progress] {description:?} closed on {site} ({})", v.why);
                    crate::resolution::enqueue_resolution_audit(&storage, &v.task_id);
                } else if !crate::storage::is_not_this(&not_this, &v.task_id, &format!("On {site}"))
                    && storage.record_assistant_progress(&v.task_id, &format!("On {site}"), &site, &app_name, first_seen, last_seen)
                {
                    changed = true;
                    println!("[progress] {site} session is work on {description:?} ({})", v.why);
                }
            }
            crate::storage::ProgressEffect::NeedsJudgement { task_id, description, artifact, text, app_name } => {
                let prompt = format!("THE DOCUMENT: {artifact}\nTHE TASK: {description}\nTHE MESSAGE THEY SENT: \"{text}\"");
                let Ok(raw) = crate::openai::generate_json(PROGRESS_JUDGE_SYSTEM, &prompt, "progress_judge") else { continue };
                let Ok(json) = serde_json::from_str::<serde_json::Value>(raw.trim()) else { continue };
                let finished = json.get("finished").and_then(|v| v.as_bool()).unwrap_or(false);
                let sure = json.get("confidence").and_then(|v| v.as_str()).map(|c| c.eq_ignore_ascii_case("high")).unwrap_or(false);
                let why = json.get("why").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
                println!("[progress] {description:?} mentioned in {app_name}: finished={finished} sure={sure} ({why})");
                if finished {
                    let evidence = format!("said in {app_name}: \u{201c}{}\u{201d}", text.chars().take(120).collect::<String>());
                    // Sure: closed on the message, like an export. Unsure:
                    // asked, as before.
                    if sure {
                        let reason = if why.is_empty() { "You said it was done." } else { why.as_str() };
                        if storage.close_finished(&task_id, &evidence, reason, "mentioned", crate::jobs::now_ms()) {
                            changed = true;
                            crate::notify::show_task_detected(app, &format!("Done: {description}"));
                            println!("[progress] {description:?} closed on what you said -- {evidence}");
                            crate::resolution::enqueue_resolution_audit(&storage, &task_id);
                        }
                    } else if storage.propose_progress_finished(&task_id, &description, &evidence, &why, &app_name) {
                        changed = true;
                    }
                }
            }
        }
    }
    if changed {
        let _ = app.emit("tasks-changed", ());
        let _ = app.emit("review-changed", ());
    }
}

/// Every named prompt in this file, for the registry test.
#[cfg(test)]
pub(crate) fn named_prompts() -> Vec<String> {
    vec![PROGRESS_JUDGE_SYSTEM.to_string(), PROGRESS_ASSISTANT_SYSTEM.to_string(), PROGRESS_SOCIAL_SYSTEM.to_string(), PROGRESS_SCREEN_SYSTEM.to_string()]
}

#[cfg(test)]
mod social_progress_tests {
    use super::*;

    fn cands() -> Vec<(String, String)> {
        vec![("t1".into(), "Reply to Priya".into()), ("t2".into(), "Post the BEAM results on X".into())]
    }
    const SCREEN: &str = "Your post was sent.\nSam @sam\nSmart Jelly scored   87.6% on BEAM.\nWhat is happening?!";

    #[test]
    fn a_published_post_quoted_from_the_screen_counts_as_done() {
        let v = parse_social_verdict(r#"{"task": 2, "done": true, "evidence": "Smart Jelly scored 87.6% on BEAM.", "why": "their post"}"#, &cands(), SCREEN).unwrap();
        assert_eq!((v.task_id.as_str(), v.done), ("t2", true));
    }

    #[test]
    fn a_paraphrase_cannot_close_it_and_is_only_progress() {
        let v = parse_social_verdict(r#"{"task": 2, "done": true, "evidence": "They shared the benchmark score", "why": ""}"#, &cands(), SCREEN).unwrap();
        assert!(!v.done, "words not on the screen never close a task");
        let v = parse_social_verdict(r#"{"task": 2, "done": true, "evidence": "BEAM", "why": ""}"#, &cands(), SCREEN).unwrap();
        assert!(!v.done, "a fragment is not a quote of a post");
    }

    #[test]
    fn no_task_or_a_made_up_number_is_nothing() {
        assert!(parse_social_verdict(r#"{"task": null, "done": false, "evidence": "", "why": ""}"#, &cands(), SCREEN).is_none());
        assert!(parse_social_verdict(r#"{"task": 7, "done": true, "evidence": "Smart Jelly scored 87.6% on BEAM.", "why": ""}"#, &cands(), SCREEN).is_none());
        assert!(parse_social_verdict("not json", &cands(), SCREEN).is_none());
    }
}
