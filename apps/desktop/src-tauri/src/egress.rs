//! What left the Mac.
//!
//! A local record of every request Smart Jelly sends off this Mac: when,
//! what for, where to, how much, and -- for text -- the exact words. It is
//! what Settings > Privacy shows as "What left your Mac", because
//! "we never store your content" is a claim and a
//! ledger the reader can open is proof. Kept seven days, on this Mac and
//! nowhere else; the ledger itself is never sent anywhere.
//!
//! Written from the send sites -- `openai.rs` (chat, embeddings,
//! transcription), `meeting_stream.rs` (live meeting audio) and `agent.rs`
//! (talking to Jelly) -- into a buffer the job tick flushes, the same way
//! `usage.rs` records tokens: those sites have no storage handle.

use std::sync::{Mutex, OnceLock};

/// The one host the hosted app talks to. Shown so a reader can check it
/// with Little Snitch or LuLu.
pub const RELAY_HOST: &str = "jellysync-proxy.jellysync.workers.dev";
/// How long a row stays.
pub const KEEP_MS: i64 = 7 * 86_400_000;
/// A prompt longer than this is kept cut, with a note of how much is
/// missing. Long enough for any real prompt; short enough that a week of
/// them is not the biggest thing in the database.
pub(crate) const BODY_MAX_CHARS: usize = 24_000;

pub struct Pending {
    pub at: i64,
    pub purpose: String,
    pub label: String,
    pub destination: String,
    /// "text" | "audio"
    pub kind: &'static str,
    pub chars: i64,
    pub seconds: f64,
    pub body: String,
}

fn buffer() -> &'static Mutex<Vec<Pending>> {
    static B: OnceLock<Mutex<Vec<Pending>>> = OnceLock::new();
    B.get_or_init(|| Mutex::new(Vec::new()))
}

fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

/// Where a request went, in the reader's terms.
pub fn destination(provider: &str, hosted: bool) -> String {
    let name = match provider {
        // The person's own AI app on this computer (`own_engine.rs`).
        "own_claude" => return "Claude Code, your own app".to_string(),
        "own_codex" => return "Codex, your own app".to_string(),
        "own_gemini" => return "Antigravity, your own app for Gemini".to_string(),
        "own_grok" => return "Grok Build, your own app for Grok".to_string(),
        "openai" => "OpenAI",
        "deepgram" => "Deepgram",
        other => other,
    };
    // Through the relay is the normal case and says just the provider
    // the reader's own key is the case worth naming.
    if hosted {
        name.to_string()
    } else {
        format!("{name}, with your own key")
    }
}

/// What a request was for, in the reader's terms. The purpose strings are
/// the app's own labels (`x-jelly-purpose`); one unknown to this list is
/// still shown, as "Thinking (…)", never hidden.
pub fn purpose_label(purpose: &str) -> String {
    let s = match purpose {
        "ask" | "ask_step" | "ask_jelly" | "question" | "answer" => "Answering your question",
        "extraction" => "Reading a conversation for commitments",
        "resolution" => "Checking whether a loop was closed",
        "needs_reply" => "Judging whether a message needs a reply",
        "addressed" => "Judging whether a message was for you",
        "reply_settles" => "Checking whether a reply settled an ask",
        "embedding" => "Indexing for search",
        "transcribe" => "Transcribing a recording",
        "meeting_live" => "Live meeting audio, for notes",
        "voice" => "Talking to Jelly",
        "speak" => "Jelly saying something aloud",
        "meeting_helper" => "Helping during your call",
        "meeting_verify" => "Fact-checking a claim on your call",
        "meeting_assist" => "Answering you during your call",
        "meeting_assist_web" => "Searching the web during your call",
        "meeting_call_kind" => "Judging what kind of call this is",
        "meeting_summary" | "summary" => "Writing up a meeting",
        "meeting_commitments" => "Reading a call for commitments",
        "briefing" => "Your morning brief",
        "world_digest" => "Updating what Jelly knows about people",
        "summarise_session" | "session_summary" => "Summarising a stretch of your day",
        "classify_mail" => "Sorting your mail",
        "profile" => "Writing what Jelly knows about you",
        "procedure" => "Learning how you like things done",
        "portrait" => "Understanding how your days go",
        "draft" => "Drafting a post for you",
        "draft_assist" => "Helping you write a post",
        "ask_route" => "Sorting your question (a test, staging only)",
        "skill" => "Learning a writing skill",
        "command" => "Carrying out a spoken request",
        "review" | "verdict" | "classify_dismissal" => "Reviewing a task Jelly got wrong",
        "prep" | "meeting_prep" => "Preparing you for a call",
        "checkin_judge" | "checkin_moment" | "checkin_answer" => "Asking how something away from the Mac went",
        "line_task_page" => "A page Jelly worked on from iMessage",
        "line_ask" => "Answering you on iMessage from the cloud copy",
        // The rest of the app's purposes, in plain words: a bare internal
        // name like "Thinking (world)" reads as something to fear.
        "world" => "Updating what Jelly knows about people and projects",
        "episode" => "Writing a moment of your day into memory",
        "session_title" => "Naming a stretch of your day",
        "day_narrative" | "journal" => "Writing up your day",
        "fact_canonical" | "facts" => "Tidying facts Jelly remembers",
        "fact_attribution" => "Checking who a fact is about",
        "entity" | "entity_merge" | "same_person" | "identity" | "aliases" => "Telling people and things apart",
        "entity_edges" => "Linking people to projects",
        "person_kind" | "status_kind" => "Sorting who someone is to you",
        "workstream" => "Grouping work into projects",
        "tastes" => "Noting your likes",
        "commit_closes" => "Checking whether your code finished a task",
        "progress_assistant" | "progress_judge" | "progress_social" => "Checking progress on a task",
        "dev_tasks" => "Spotting which tasks are coding work",
        "task_help" => "Helping with a task",
        "commitment_merge" | "reconcile" => "Tidying your task list",
        "is_broadcast" => "Spotting promotional messages",
        "mail_resolves" => "Checking whether an email settled something",
        "intent" | "route" => "Understanding what you asked for",
        "hype" | "cards" => "Writing a card for you",
        "cleanup" => "Cleaning up a transcript",
        "eval" => "Testing answer quality",
        other => return format!("Thinking ({})", other.replace('_', " ")),
    };
    s.to_string()
}

fn push(p: Pending) {
    buffer().lock().unwrap().push(p);
}

/// A text request: the exact body as the model received it, cut only when
/// it is very long.
pub fn note_text(purpose: &str, hosted: bool, provider: &str, body: &str) {
    // What a person reads here is the text, without the prompt names.
    let body = &*crate::prompts::plain(body);
    let chars = body.chars().count();
    let kept = if chars > BODY_MAX_CHARS {
        format!(
            "{}…\n\n[{} more characters not shown]",
            body.chars().take(BODY_MAX_CHARS).collect::<String>(),
            chars - BODY_MAX_CHARS
        )
    } else {
        body.to_string()
    };
    push(Pending {
        at: now_ms(),
        purpose: purpose.to_string(),
        label: purpose_label(purpose),
        destination: destination(provider, hosted),
        kind: "text",
        chars: chars as i64,
        seconds: 0.0,
        body: kept,
    });
}

/// A page the line sent to the model while doing a task from iMessage
/// the site and the size. The page's text stayed on the
/// line; this row is the only trace on the Mac.
pub fn note_task_page(at: i64, site: &str, chars: i64) {
    push(Pending {
        at,
        purpose: "line_task_page".to_string(),
        label: format!("Task page · {site}"),
        destination: "OpenAI".to_string(),
        kind: "text",
        chars,
        seconds: 0.0,
        body: format!("A page on {site}, {chars} characters, read on the line while doing a task you asked for on iMessage. Card fields were masked before it was read; the text itself stayed on the line."),
    });
}

/// An audio request: how many seconds, and a line saying what it was.
pub fn note_audio(purpose: &str, hosted: bool, provider: &str, seconds: f64, note: &str) {
    if seconds <= 0.0 {
        return;
    }
    push(Pending {
        at: now_ms(),
        purpose: purpose.to_string(),
        label: purpose_label(purpose),
        destination: destination(provider, hosted),
        kind: "audio",
        chars: 0,
        seconds,
        body: note.to_string(),
    });
}

/// A chat request as one readable text. The ledger is about the READER'S
/// data: what of theirs left the Mac. Jelly's own instructions to the
/// model go with every request too, and they count in the size, but they
/// are not the reader's and are not what they came to check -- so a system
/// message is shown as one line with its size, and the reader's part
/// (the question, the captured conversation, the memory a tool returned)
/// is shown in full.
pub fn render_messages(messages: &[serde_json::Value]) -> String {
    messages
        .iter()
        .map(|m| {
            let role = m.get("role").and_then(|r| r.as_str()).unwrap_or("message");
            let content = match m.get("content") {
                Some(serde_json::Value::String(s)) => s.clone(),
                Some(serde_json::Value::Null) | None => m
                    .get("tool_calls")
                    .map(|t| t.to_string())
                    .unwrap_or_default(),
                Some(other) => other.to_string(),
            };
            render_role(role, &content)
        })
        .collect::<Vec<_>>()
        .join("\n\n")
}

/// One message, with a system message folded to its size.
pub fn render_role(role: &str, content: &str) -> String {
    if role.eq_ignore_ascii_case("system") || role.eq_ignore_ascii_case("developer") {
        return system_line(content);
    }
    format!("{}: {content}", role.to_uppercase())
}

/// The plain two-message request: Jelly's instructions, then the reader's.
pub fn render_simple(system: &str, prompt: &str) -> String {
    format!("{}\n\nUSER: {prompt}", system_line(system))
}

fn system_line(content: &str) -> String {
    format!("[Jelly's own instructions to the model: {} characters, none of them yours]", crate::prompts::plain(content).chars().count())
}

/// Writes what the send sites noted since the last flush, and drops rows
/// older than a week. Called from the job tick, beside `usage::flush`.
pub fn flush(storage: &crate::storage::Storage) {
    let drained: Vec<Pending> = std::mem::take(&mut *buffer().lock().unwrap());
    for p in &drained {
        storage.insert_egress(p);
    }
    if !drained.is_empty() {
        storage.sweep_egress(now_ms() - KEEP_MS);
    }
}

// ---- talking to Jelly -------------------------------------------------------
//
// The voice session streams the microphone to Deepgram's agent for as long
// as it is open; the app never counts the bytes, so the row says how long
// the conversation was.

fn voice_cell() -> &'static Mutex<Option<std::time::Instant>> {
    static C: OnceLock<Mutex<Option<std::time::Instant>>> = OnceLock::new();
    C.get_or_init(|| Mutex::new(None))
}

pub fn voice_started() {
    *voice_cell().lock().unwrap() = Some(std::time::Instant::now());
}

pub fn voice_ended() {
    if let Some(started) = voice_cell().lock().unwrap().take() {
        note_audio(
            "voice",
            true,
            "deepgram",
            started.elapsed().as_secs_f64(),
            "Your voice while talking to Jelly, and what Jelly said back. Streamed as you spoke; nothing kept by the provider.",
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_purpose_gets_words_and_an_unknown_one_is_still_shown() {
        assert_eq!(purpose_label("extraction"), "Reading a conversation for commitments");
        assert_eq!(purpose_label("some_new_thing"), "Thinking (some new thing)");
        assert_eq!(destination("openai", true), "OpenAI");
        assert_eq!(destination("deepgram", false), "Deepgram, with your own key");
    }

    #[test]
    fn a_chat_is_rendered_role_by_role_with_tool_calls_as_sent() {
        let text = render_messages(&[
            serde_json::json!({"role": "system", "content": "You are Jelly."}),
            serde_json::json!({"role": "user", "content": "when is the update due?"}),
            serde_json::json!({"role": "assistant", "content": null, "tool_calls": [{"id": "1", "function": {"name": "search_memory"}}]}),
        ]);
        assert!(text.starts_with("[Jelly's own instructions to the model: 14 characters, none of them yours]\n\nUSER: when is the update due?\n\nASSISTANT: [{"), "{text}");
        assert_eq!(render_simple("rules", "hi"), "[Jelly's own instructions to the model: 5 characters, none of them yours]\n\nUSER: hi");
    }

    /// The ledger end to end on in-memory storage: a note lands as a row
    /// with its exact text, a long one is cut with a count of what is
    /// missing, audio carries seconds, and a week-old row is swept.
    #[test]
    fn what_left_is_kept_exactly_for_a_week_and_no_longer() {
        let storage = crate::storage::Storage::in_memory_for_tests();
        buffer().lock().unwrap().clear();
        note_text("extraction", true, "openai", &render_simple("rules", "[Dana] can you send the deck?"));
        note_text("ask", false, "openai", &"x".repeat(BODY_MAX_CHARS + 10));
        note_audio("meeting_live", true, "deepgram", 1500.0, "Live meeting audio");
        note_audio("meeting_live", true, "deepgram", 0.0, "nothing streamed");
        flush(&storage);
        let rows = storage.list_egress(10);
        assert_eq!(rows.len(), 3, "an empty audio row is not a row");
        let text = rows.iter().find(|r| r.purpose == "extraction").unwrap();
        assert_eq!((text.label.as_str(), text.destination.as_str(), text.kind.as_str()), ("Reading a conversation for commitments", "OpenAI", "text"));
        assert_eq!(storage.egress_body(text.id).unwrap(), render_simple("rules", "[Dana] can you send the deck?"));
        let long = rows.iter().find(|r| r.purpose == "ask").unwrap();
        assert_eq!(long.chars, (BODY_MAX_CHARS + 10) as i64, "the count is the real size");
        assert!(storage.egress_body(long.id).unwrap().ends_with("[10 more characters not shown]"));
        let audio = rows.iter().find(|r| r.kind == "audio").unwrap();
        assert_eq!((audio.seconds, audio.chars), (1500.0, 0));
        let today = storage.egress_since(0);
        let first = render_simple("rules", "[Dana] can you send the deck?").chars().count();
        assert_eq!((today.requests, today.chars, today.seconds), (3, (BODY_MAX_CHARS + 10 + first) as i64, 1500.0));
        // A week on, the rows are gone.
        assert_eq!(storage.sweep_egress(now_ms() + 1), 3);
        assert!(storage.list_egress(10).is_empty());
    }
}
