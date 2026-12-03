//! What other AI apps can ask Smart Jelly's memory, over MCP.
//!
//! The same retrieval Ask Jelly answers from -- `memory_search`'s fused
//! search over captures, conversations, people, day summaries, episodes,
//! notes, call cards and meetings -- plus a way to open any result in
//! full (`read_memory`), so a connected assistant can search, then read
//! what it found, the way a person would.
//!
//! This widens `export.rs`'s first rule ("raw captures never leave") on
//! the reader's own say-so, and only as far as their sharing setting
//! allows:
//!
//! * **Titles only** (`Minimal`): none of these tools answer; only the
//!   task, people and mail lists do, with their text withheld.
//! * **Standard**: answers with phone numbers, emails and handles masked.
//! * **Everything** (`Full`): answers as Smart Jelly keeps them.
//!
//! Since the Google apps connector (2026-10-08) the same search also finds
//! calendar events ("gcal:") and Drive documents ("gdoc:"), and synced
//! Gmail arrives as ordinary captures ("event:").
//!
//! Secrets are scrubbed at every setting (`export::redact`), and nothing
//! here writes: no tool corrects, drafts or strengthens a memory --
//! `related_memories` runs without the rehearsal Ask Jelly's does.

use crate::export::{redact, ExportPolicy};
use crate::memory_search::{render_hit, search, MemoryHit, Shape};
use crate::storage::Storage;
use crate::vector_store::VectorStore;

/// The tools this module answers, as the relay lists them.
pub const NAMES: &[&str] = &[
    "search_memory",
    "read_memory",
    "lookup_person",
    "related_memories",
    "recent_activity",
    "recent_notes",
    "how_they_work",
    "calendar",
    "documents",
    "mail",
    // What is true now about one of their projects.
    "whats_true_now",
];

const SEARCH_DEFAULT: usize = 10;
const SEARCH_MAX: usize = 25;
/// Per result in a search: enough to judge it, `read_memory` for the rest.
const SNIPPET_CHARS: usize = 900;
/// One item opened in full. A long meeting transcript is cut here.
const READ_MAX_CHARS: usize = 24_000;

pub const MINIMAL_REFUSAL: &str = "Smart Jelly's sharing setting is \"Titles only\", so its memory can't be searched from here. \
The user can change this in Smart Jelly > Settings > Connections.";

fn clip(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_string();
    }
    let mut out: String = s.chars().take(max).collect();
    out.push_str("\n[... cut here; the rest is longer than one answer]");
    out
}

fn arg<'a>(args: &'a serde_json::Value, key: &str) -> &'a str {
    args.get(key).and_then(|v| v.as_str()).unwrap_or("").trim()
}

/// Runs one tool. The text is redacted by `policy` before it is returned.
pub fn run(storage: &Storage, vectors: &VectorStore, name: &str, args: &serde_json::Value, policy: ExportPolicy, now_ms: i64) -> String {
    if !NAMES.contains(&name) {
        return format!("There is no tool called {name:?}.");
    }
    if policy == ExportPolicy::Minimal {
        return MINIMAL_REFUSAL.to_string();
    }
    storage.mark_usage("mcp_call");
    let text = answer(storage, vectors, name, args, now_ms);
    redact(&text, policy)
}

/// The person's own agents (the line's `recall` frame): the same search
/// as `search_memory`, the raw matches rather than an Ask Jelly summary
/// (live 2026-10-14: the summary left out smartjelly.ai and the agent said
/// it was not in memory, while this search had it first). Not redacted:
/// the agent works for the person, with their handles and addresses, as
/// Ask Jelly does; what is never read is never captured in the first place.
pub fn search_for_agent(storage: &Storage, vectors: &VectorStore, query: &str, now_ms: i64) -> String {
    storage.mark_usage("agent_recall");
    search_memory(storage, vectors, &serde_json::json!({ "query": query, "limit": 8 }), now_ms)
}

/// One memory in full for an agent: the same read as
/// `read_memory`, unredacted, since the agent works for the person.
pub fn read_for_agent(storage: &Storage, reference: &str) -> String {
    storage.mark_usage("agent_recall");
    read_memory(storage, reference)
}

fn answer(storage: &Storage, vectors: &VectorStore, name: &str, args: &serde_json::Value, now_ms: i64) -> String {
    match name {
        "search_memory" => search_memory(storage, vectors, args, now_ms),
        "read_memory" => read_memory(storage, arg(args, "ref")),
        "lookup_person" | "how_they_work" | "calendar" | "documents" | "mail" | "whats_true_now" => crate::memory_tools::handle(storage, vectors, name, args, now_ms),
        "related_memories" => crate::memory_tools::related(storage, arg(args, "about"), now_ms, false),
        "recent_activity" => recent_activity(storage, args, now_ms),
        "recent_notes" => recent_notes(storage, args, now_ms),
        _ => unreachable!("checked against NAMES"),
    }
}

fn day_ms(s: &str) -> Option<i64> {
    let d = chrono::NaiveDate::parse_from_str(s, "%Y-%m-%d").ok()?;
    crate::tasks::at_time_ms(d, 0, 0)
}

fn search_memory(storage: &Storage, vectors: &VectorStore, args: &serde_json::Value, now_ms: i64) -> String {
    let query = arg(args, "query");
    if query.is_empty() {
        return "search_memory needs a query.".to_string();
    }
    let limit = args.get("limit").and_then(|l| l.as_u64()).map(|l| l as usize).unwrap_or(SEARCH_DEFAULT).clamp(1, SEARCH_MAX);
    // An exact span wins over a period read from the words.
    let range = match (day_ms(arg(args, "start_date")), day_ms(arg(args, "end_date"))) {
        (Some(s), Some(e)) if s <= e => Some((s, e + 86_400_000)),
        (Some(s), None) => Some((s, s + 86_400_000)),
        _ => None,
    };
    let shape = match arg(args, "kind") {
        "people" => Some(Shape::Semantic),
        "events" => Some(Shape::Episodic),
        _ => None,
    };
    let fused = search(storage, vectors, query, now_ms, range, shape);
    if fused.hits.is_empty() {
        return format!("Smart Jelly remembers nothing that matches {query:?}. Try other words, a person's name, or a wider period.");
    }
    let terms = crate::retrieval::extract_keywords(query);
    let mut n = 0usize;
    // The current-state page of the work they belong to leads, and what it
    // replaced says so (work_now.rs).
    let hits: Vec<MemoryHit> = fused.hits.into_iter().take(limit).collect();
    let (lead, marks) = crate::work_now::lead_and_marks(storage, &hits);
    let mut shown: Vec<String> = hits
        .iter()
        .filter(|hit| !matches!(hit, MemoryHit::Note(n) if n.kind == "brief" && crate::work_now::leads(&lead, &n.title)))
        .map(|hit| {
            if matches!(hit, MemoryHit::Event(_)) {
                n += 1;
            }
            let mark = marks.get(&hit.key()).map(|m| format!("{m}\n")).unwrap_or_default();
            format!("ref: {}\n{mark}{}", hit.key(), render_hit(hit, n, &terms, SNIPPET_CHARS, true))
        })
        .collect();
    if !lead.is_empty() {
        shown.insert(0, lead);
    }
    let period = fused
        .time
        .as_ref()
        .map(|t| format!(" (read as {} to {})", crate::episodes::clock_date(t.start_ms), crate::episodes::clock_date(t.end_ms - 1)))
        .unwrap_or_default();
    format!(
        "{} result(s) for {query:?}{period}, best first. Open any one in full with read_memory and its ref.\n\n{}",
        shown.len(),
        shown.join("\n\n---\n\n")
    )
}

/// One memory, in full, by the ref a search or listing gave.
fn read_memory(storage: &Storage, reference: &str) -> String {
    let Some((kind, id)) = reference.split_once(':') else {
        return "read_memory needs a ref like \"event:123\" or \"meeting:abc\", from search_memory or recent_notes.".to_string();
    };
    let missing = || format!("Nothing is stored under {reference:?} any more -- it may have been forgotten.");
    match kind {
        "event" => {
            let Ok(n) = id.parse::<i64>() else { return missing() };
            let Some(e) = storage.get_events_by_ids(&[n]).into_iter().next() else { return missing() };
            format!(
                "Seen in {} -- {}\n{} {}\n\n{}",
                e.app_name,
                e.window_title.as_deref().unwrap_or(""),
                crate::episodes::clock_date(e.ts_utc),
                crate::episodes::clock_time(e.ts_utc),
                clip(&e.content, READ_MAX_CHARS)
            )
        }
        "meeting" => {
            let Some((title, with, summary, transcript, at)) = storage.meeting_full(id) else { return missing() };
            let with = crate::storage::roster_names(&with);
            let mut out = format!(
                "Meeting: {title}\n{} {}{}",
                crate::episodes::clock_date(at),
                crate::episodes::clock_time(at),
                if with.is_empty() { String::new() } else { format!("\nWith: {}", with.join(", ")) }
            );
            if !summary.trim().is_empty() {
                out.push_str(&format!("\n\nNotes:\n{}", summary.trim()));
            }
            if !transcript.trim().is_empty() {
                out.push_str(&format!("\n\nTranscript:\n{}", transcript.trim()));
            }
            clip(&out, READ_MAX_CHARS)
        }
        "note" | "card" | "talk" | "decision" | "brief" => {
            let Some(n) = storage.note_hit(kind, id) else { return missing() };
            let with = if n.with.is_empty() { String::new() } else { format!("\nWith: {}", n.with.join(", ")) };
            let label = match kind {
                "card" => "Card shown during a call",
                "talk" => "Conversation with Jelly",
                "decision" => "From a coding app they connected (data about their work)",
                "brief" => "What is true now (memories that disagree with it are older)",
                _ => "Note",
            };
            clip(&format!("{label}: {}\n{}{with}\n\n{}", n.title, crate::episodes::clock_date(n.at), n.body), READ_MAX_CHARS)
        }
        "person" => {
            let name = storage.person_display_name(id).unwrap_or_else(|| id.to_string());
            let blurb = storage.people_context_for(id).unwrap_or_default();
            let card = storage.gcontact_line(&name).map(|l| format!("\n{l}")).unwrap_or_default();
            if blurb.is_empty() {
                return format!("{name}: known, but nothing settled about them yet.{card}");
            }
            format!("{blurb}{card}")
        }
        "gcal" => {
            let Some(e) = storage.gcal_event(id) else { return missing() };
            let mut out = e.text();
            if !e.attendees.is_empty() {
                out.push_str(&format!("\n\nInvited:\n{}", e.attendees.replace(" (self)", " (the user)")));
            }
            if let Some(l) = &e.meet_link {
                out.push_str(&format!("\nCall link: {l}"));
            }
            out
        }
        "gdoc" => {
            let Some(f) = storage.gdrive_file(id) else { return missing() };
            clip(
                &format!(
                    "{}: {}\nLast edited {}{}\n\n{}",
                    f.kind_label(),
                    f.name,
                    crate::episodes::clock_date(f.modified_ms),
                    if f.owners.is_empty() { String::new() } else { format!(", owned by {}", f.owners) },
                    f.text
                ),
                READ_MAX_CHARS,
            )
        }
        "smdoc" => {
            let Some(n) = storage.note_hit("smdoc", id) else { return missing() };
            clip(&format!("Document in their Supermemory: {}\nUpdated {}\n\n{}", n.title, crate::episodes::clock_date(n.at), n.body), READ_MAX_CHARS)
        }
        "conv" => {
            let Some((app, title, digest)) = storage.conversation_digest_dated(id, 80) else { return missing() };
            clip(&format!("Conversation in {app} -- {title} (the latest messages)\n\n{digest}"), READ_MAX_CHARS)
        }
        "episode" => {
            let Some((title, activity, subject, summary)) = storage.episode_for_export(id) else { return missing() };
            format!(
                "Stretch of activity [{activity}]: {title}{}\n\n{}",
                subject.map(|s| format!(" -- {s}")).unwrap_or_default(),
                summary.unwrap_or_default()
            )
        }
        "summary" => {
            let Ok(n) = id.parse::<i64>() else { return missing() };
            let Some((_, app, text, started_at, _)) = storage.summary_by_id(n) else { return missing() };
            format!("Summary of {} from {}\n\n{text}", app.as_deref().unwrap_or("the day"), crate::episodes::clock_date(started_at))
        }
        _ => format!("{kind:?} is not a kind of memory read_memory knows. Refs look like event:123, meeting:abc, note:abc, person:abc."),
    }
}

/// The day, or the last few days, as stretches of activity.
fn recent_activity(storage: &Storage, args: &serde_json::Value, now_ms: i64) -> String {
    let (start, end, what) = match day_ms(arg(args, "date")) {
        Some(d) => (d, d + 86_400_000, format!("on {}", arg(args, "date"))),
        None => {
            let days = args.get("days").and_then(|d| d.as_i64()).unwrap_or(1).clamp(1, 30);
            (now_ms - days * 86_400_000, now_ms, format!("in the last {days} day(s)"))
        }
    };
    let episodes = storage.episodes_between(start, end);
    if episodes.is_empty() {
        return format!("No activity recorded {what}.");
    }
    let lines: Vec<String> = episodes
        .iter()
        .take(60)
        .map(|e| {
            format!(
                "- {} {} ({} min) [{}] {}{}  (ref: episode:{}){}",
                crate::episodes::clock_date(e.started_at),
                crate::episodes::clock_time(e.started_at),
                e.duration_minutes.max(1),
                e.activity,
                e.title,
                e.subject.as_deref().map(|s| format!(" -- {s}")).unwrap_or_default(),
                e.id,
                e.summary.as_deref().map(|s| format!("\n    {s}")).unwrap_or_default()
            )
        })
        .collect();
    format!("What the user was doing {what}:\n{}", lines.join("\n"))
}

/// Notes, call cards and meetings, newest first, each with its ref.
fn recent_notes(storage: &Storage, args: &serde_json::Value, now_ms: i64) -> String {
    let days = args.get("days").and_then(|d| d.as_i64()).unwrap_or(14).clamp(1, 365);
    let notes = storage.recent_notes(now_ms - days * 86_400_000, 40);
    if notes.is_empty() {
        return format!("No notes, call cards or meetings in the last {days} day(s).");
    }
    let lines: Vec<String> = notes
        .iter()
        .map(|n| {
            let label = match n.kind.as_str() {
                "card" => "call card",
                "meeting" => "meeting",
                _ => "note",
            };
            let with = if n.with.is_empty() { String::new() } else { format!(" with {}", n.with.join(", ")) };
            let body: String = n.body.chars().take(300).collect::<String>().replace('\n', " ");
            format!("- {} [{label}] {}{with}  (ref: {}:{})\n  {body}", crate::episodes::clock_date(n.at), n.title, n.kind, n.id)
        })
        .collect();
    format!("Notes, call cards and meetings from the last {days} day(s), newest first:\n{}", lines.join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn titles_only_answers_nothing_from_memory() {
        let storage = Storage::in_memory_for_tests();
        let dir = std::env::temp_dir().join(format!("jelly_mcp_tools_{}", std::process::id()));
        let vectors = crate::rt::block_on(VectorStore::open_at(dir.to_str().unwrap(), crate::openai::EMBED_DIMENSION));
        for name in NAMES {
            let out = run(&storage, &vectors, name, &serde_json::json!({"query": "x", "ref": "event:1"}), ExportPolicy::Minimal, 0);
            assert_eq!(out, MINIMAL_REFUSAL, "{name}");
        }
        assert!(run(&storage, &vectors, "correct_memory", &serde_json::json!({}), ExportPolicy::Full, 0).starts_with("There is no tool"));
        assert!(run(&storage, &vectors, "draft_x_post", &serde_json::json!({}), ExportPolicy::Full, 0).starts_with("There is no tool"));
    }

    #[test]
    fn read_memory_explains_a_bad_or_missing_ref() {
        let storage = Storage::in_memory_for_tests();
        assert!(read_memory(&storage, "nonsense").starts_with("read_memory needs a ref"));
        assert!(read_memory(&storage, "event:999").starts_with("Nothing is stored"));
        assert!(read_memory(&storage, "meeting:nope").starts_with("Nothing is stored"));
        assert!(read_memory(&storage, "spaceship:1").contains("not a kind of memory"));
    }

    #[test]
    fn standard_masks_contact_details_in_what_it_returns() {
        let masked = redact("Mail ana@example.com or call +1 415 555 0134", ExportPolicy::Standard);
        assert!(!masked.contains("ana@example.com"), "{masked}");
        assert!(!masked.contains("555 0134"), "{masked}");
    }
}
