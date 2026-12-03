//! What is true now about each piece of the person's work, read first
//! (Jelly once wrote a piece from an old pitch that a week of later
//! decisions had replaced).
//!
//! The page itself is part of the work's brief (`work_briefs.rs`), written
//! by the model from dated evidence: newer evidence replaces older, and
//! says so. One store: the brief on the workstream. This module reads it
//! for every surface:
//!
//! - `whats_true_now`, a read-only tool for Ask Jelly, Talk on the Mac and
//!   the phone, agents and connected apps: the page for the work asked
//!   about, found by meaning (the pages are in the memory index).
//! - `lead_and_marks`: a search's results start with the page of the work
//!   they belong to, and a result the page names as replaced says so.
//! - `block_for`: writing starts from the page (`task_help::write_piece`).
//! - `said_about`: the dated evidence a brief is written from, beyond what
//!   was on screen: notes, chats and Talk, decisions from coding apps,
//!   Supermemory documents, meetings.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use crate::memory_search::MemoryHit;
use crate::storage::Storage;
use crate::vector_store::VectorStore;

/// The heading the current-state part of a brief starts with.
pub const HEADING: &str = "## What is true now";
/// The tool that reads it.
pub const TOOL: &str = "whats_true_now";
/// Pages carried at the head of a search or a piece of writing, at most.
const LEAD_PAGES: usize = 2;
/// One page, at most, where it leads something else.
const LEAD_PAGE_CHARS: usize = 1_800;
/// Evidence read for one brief: how far back, how many items, how long each.
const SAID_DAYS: i64 = 120;
const SAID_MAX: usize = 12;
const SAID_ITEM_CHARS: usize = 600;
/// The memory kinds that say what they thought, wrote and decided.
const SAID_KINDS: &[&str] = &["note", "talk", "decision", "smdoc", "meeting"];
/// A page a question is about must be at least this near it by meaning.
const PAGE_MAX_DISTANCE: f32 = 0.85;

const KEYS_KEY: &str = "work_now_keys";

/// The current-state part of a brief: from its heading to the next
/// section of the same level. Empty when the brief has none.
pub fn now_section(brief: &str) -> String {
    let Some(at) = brief.find(HEADING) else { return String::new() };
    let rest = &brief[at..];
    let end = rest[HEADING.len()..].find("\n## ").map(|i| i + HEADING.len()).unwrap_or(rest.len());
    rest[..end].trim().to_string()
}

/// A brief as a page to lead with: its current state, or its opening when
/// it has none yet, cut to `max` characters.
pub fn page_of(brief: &str, max: usize) -> String {
    let now = now_section(brief);
    crate::storage::page_head(if now.is_empty() { brief } else { &now }, max)
}

// ---- which memories each page cites, and which it names as replaced ----

#[derive(Default, Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Older {
    pub stream: String,
    pub title: String,
    /// "Replaced 23 Nov 2026: ... Now: ..."
    pub line: String,
}

#[derive(Default, Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Keys {
    /// memory key ("note:abc") -> the streams whose page cites it.
    pub cited: HashMap<String, Vec<String>>,
    /// memory key -> what replaced it.
    pub older: HashMap<String, Older>,
}

pub fn keys(storage: &Storage) -> Keys {
    serde_json::from_str(&storage.get_string_setting(KEYS_KEY, "")).unwrap_or_default()
}

/// What one stream's page cites and replaces, kept in place of what its
/// last page said.
pub fn record_keys(storage: &Storage, stream: &str, title: &str, cited: &[String], older: &[(String, String)]) {
    let mut k = keys(storage);
    for v in k.cited.values_mut() {
        v.retain(|s| s != stream);
    }
    k.cited.retain(|_, v| !v.is_empty());
    k.older.retain(|_, o| o.stream != stream);
    for key in cited {
        let v = k.cited.entry(key.clone()).or_default();
        if !v.iter().any(|s| s == stream) {
            v.push(stream.to_string());
        }
    }
    for (key, line) in older {
        k.older.insert(key.clone(), Older { stream: stream.into(), title: title.into(), line: line.clone() });
    }
    storage.set_string_setting(KEYS_KEY, &serde_json::to_string(&k).unwrap_or_default());
}

/// The mark a replaced memory carries where the model reads it.
pub fn older_mark(o: &Older) -> String {
    format!("[OLDER: what is true now for \"{}\" replaced this. {} Use what is true now, never this.]", o.title.trim(), o.line.trim())
}

fn page_block(title: &str, page: &str) -> String {
    format!("WHAT IS TRUE NOW about \"{}\" (start from this; anything older that disagrees with it was replaced):\n{}", title.trim(), page.trim())
}

/// For a search's results: the pages of the work they belong to, to lead
/// with (a page that is itself a result first), and the mark for each
/// result a page names as replaced, by key. Pure over storage.
pub fn lead_and_marks(storage: &Storage, hits: &[MemoryHit]) -> (String, HashMap<String, String>) {
    let k = keys(storage);
    let mut streams: Vec<String> = Vec::new();
    for h in hits {
        if let MemoryHit::Note(n) = h {
            if n.kind == "brief" && !streams.contains(&n.id) {
                streams.push(n.id.clone());
            }
        }
    }
    for h in hits {
        let key = h.key();
        for s in k.cited.get(&key).into_iter().flatten().chain(k.older.get(&key).map(|o| &o.stream)) {
            if !streams.contains(s) {
                streams.push(s.clone());
            }
        }
    }
    let mut lead = Vec::new();
    for id in streams.iter().take(LEAD_PAGES) {
        if let Some(hit) = storage.note_hit("brief", id) {
            lead.push(page_block(&hit.title, &page_of(&hit.body, LEAD_PAGE_CHARS)));
        }
    }
    let marks = hits.iter().filter_map(|h| k.older.get(&h.key()).map(|o| (h.key(), older_mark(o)))).collect();
    (lead.join("\n\n"), marks)
}

/// Whether the page of the work called `title` is already in `lead`.
pub fn leads(lead: &str, title: &str) -> bool {
    lead.contains(&format!("WHAT IS TRUE NOW about \"{}\"", title.trim()))
}

/// Search results as the model reads them: the pages first, then each
/// result (a page already leading is not repeated), a replaced one marked.
pub fn render_with_now(storage: &Storage, hits: &[MemoryHit], render: impl Fn(&MemoryHit) -> String) -> String {
    let (lead, marks) = lead_and_marks(storage, hits);
    let mut out: Vec<String> = Vec::new();
    for h in hits {
        if matches!(h, MemoryHit::Note(n) if n.kind == "brief" && leads(&lead, &n.title)) {
            continue;
        }
        let text = render(h);
        out.push(match marks.get(&h.key()) {
            Some(m) => format!("{m}\n{text}"),
            None => text,
        });
    }
    if !lead.is_empty() {
        out.insert(0, lead);
    }
    out.join("\n\n")
}

// ---- finding the page for what is asked ------------------------------------

/// The pages nearest `about` by meaning, nearest first: (stream id, title,
/// page). The model reading them decides which is meant.
pub fn pages_for(storage: &Storage, vectors: &VectorStore, about: &str, n: usize, max_distance: f32) -> Vec<(String, String, String)> {
    let about = about.trim();
    if about.is_empty() {
        return Vec::new();
    }
    let Ok(v) = crate::openai::embed_query(about) else { return Vec::new() };
    let found = crate::rt::block_on(vectors.search_questions_of(&v, &["brief"], n.max(1) * 2));
    let mut out: Vec<(String, String, String)> = Vec::new();
    for (_, id, distance) in found {
        if distance > max_distance || out.iter().any(|(i, _, _)| *i == id) {
            continue;
        }
        if let Some(hit) = storage.note_hit("brief", &id) {
            out.push((id, hit.title, hit.body));
        }
        if out.len() >= n {
            break;
        }
    }
    out
}

/// What a piece of writing starts from: the current state of the work it
/// is for, when there is one. Empty otherwise.
pub fn block_for(storage: &Storage, vectors: &VectorStore, about: &str) -> String {
    pages_for(storage, vectors, about, LEAD_PAGES, PAGE_MAX_DISTANCE)
        .iter()
        .map(|(_, title, page)| page_block(title, &page_of(page, LEAD_PAGE_CHARS)))
        .collect::<Vec<_>>()
        .join("\n\n")
}

/// Every piece of work with a page, as (title, one line), newest first.
fn all_pages(storage: &Storage) -> Vec<(String, String)> {
    storage
        .list_workstreams()
        .into_iter()
        .filter(|w| w.status == "active")
        .filter(|w| storage.workstream_brief(&w.id).is_some_and(|(b, _, _)| !b.trim().is_empty()))
        .map(|w| (w.title.clone(), w.summary.clone().unwrap_or_default()))
        .collect()
}

/// `whats_true_now`: the page for the work asked about, or the work Jelly
/// has pages for when none is near.
pub fn tool_answer(storage: &Storage, vectors: &VectorStore, about: &str) -> String {
    let about = about.trim();
    if about.is_empty() {
        return format!("{TOOL} needs the project or piece of work it is about.");
    }
    let all = all_pages(storage);
    // Asked by its own name: that page.
    let named: Vec<(String, String, String)> = storage
        .list_workstreams()
        .into_iter()
        .filter(|w| w.status == "active" && w.title.trim().eq_ignore_ascii_case(about))
        .filter_map(|w| storage.note_hit("brief", &w.id).map(|h| (w.id, h.title, h.body)))
        .collect();
    let pages = if named.is_empty() { pages_for(storage, vectors, about, LEAD_PAGES, PAGE_MAX_DISTANCE) } else { named };
    if pages.is_empty() {
        if all.is_empty() {
            return "Jelly has no current-state page for their work yet. Search their memory for their most recent words on it (search_memory), and treat the newest as what is true now.".into();
        }
        let list: Vec<String> = all.iter().take(25).map(|(t, s)| if s.trim().is_empty() { format!("- {t}") } else { format!("- {t}: {}", s.trim()) }).collect();
        return format!("No page is clearly about \"{about}\". The work Jelly keeps a current page for:\n{}\nCall {TOOL} again with the one that is meant, by its name.", list.join("\n"));
    }
    let mut out: Vec<String> = pages.iter().map(|(_, title, body)| format!("\"{}\" (memories that disagree with this are older):\n{}", title.trim(), body.trim())).collect();
    let others: Vec<String> = all.iter().filter(|(t, _)| !pages.iter().any(|(_, pt, _)| pt == t)).take(8).map(|(t, _)| t.clone()).collect();
    if !others.is_empty() {
        out.push(format!("Other work with a page: {}.", others.join("; ")));
    }
    out.join("\n\n")
}

// ---- what a brief is written from -------------------------------------------

/// One dated piece of what they thought, wrote or decided.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Said {
    /// The memory key it is found by ("note:abc", "decision:d12").
    pub key: String,
    pub at: i64,
    /// What it is, in plain words: "their note", "Claude Code".
    pub source: String,
    pub title: String,
    pub text: String,
    /// Their own words (a note they wrote, what they said to Jelly, a
    /// decision they made), which weigh most.
    pub theirs: bool,
}

fn source_of(kind: &str, title: &str) -> (String, bool) {
    match kind {
        "note" => ("a note in their Notepad".into(), true),
        "talk" => ("their conversation with Jelly".into(), true),
        "decision" => (title.to_string(), true),
        "smdoc" => ("a document in their Supermemory".into(), false),
        "meeting" => ("a meeting".into(), false),
        _ => (kind.to_string(), false),
    }
}

/// A note in Notepad by who wrote it: their own (written, or their answer
/// to a check-in) weighs most; one Jelly wrote when asked is a draft, never
/// their decision (a draft Jelly wrote from an old pitch once came back as
/// the work's pitch now).
fn note_source(origin: Option<&str>) -> (String, bool) {
    match origin {
        Some(crate::storage::NOTE_ORIGIN_WRITTEN) | Some("checkin") => ("a note in their Notepad".into(), true),
        Some("spoken") | Some("typed") => ("a draft Jelly wrote for them when asked, not their decision".into(), false),
        _ => ("a note in their Notepad, kept by Jelly".into(), false),
    }
}

/// A conversation with Jelly, their own lines first: their words weigh most.
fn their_lines(body: &str) -> String {
    let theirs: Vec<&str> = body.lines().filter(|l| l.starts_with("They said:")).collect();
    if theirs.is_empty() {
        body.to_string()
    } else {
        theirs.join("\n")
    }
}

fn clip(s: &str, n: usize) -> String {
    let flat: String = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() <= n {
        flat
    } else {
        format!("{}…", flat.chars().take(n).collect::<String>().trim_end())
    }
}

/// What they said, wrote and decided that is near `about` by meaning, the
/// newest first, from the last `SAID_DAYS` days. The model writing the
/// brief decides what of it is about the work.
pub fn said_about(storage: &Storage, vectors: &VectorStore, about: &str, now: i64) -> Vec<Said> {
    if about.trim().is_empty() {
        return Vec::new();
    }
    let Ok(v) = crate::openai::embed_query(about) else { return Vec::new() };
    let found = crate::rt::block_on(vectors.search_questions_of(&v, SAID_KINDS, SAID_MAX * 2));
    let mut out: Vec<Said> = Vec::new();
    for (kind, id, distance) in found {
        if distance > crate::commands::SEMANTIC_MAX_DISTANCE {
            continue;
        }
        let Some(hit) = storage.note_hit(&kind, &id) else { continue };
        if hit.at < now - SAID_DAYS * 86_400_000 || out.iter().any(|s| s.key == format!("{kind}:{id}")) {
            continue;
        }
        let (source, theirs) = match kind.as_str() {
            "note" => note_source(storage.get_jelly_note(&id).map(|n| n.origin).as_deref()),
            _ => source_of(&kind, &hit.title),
        };
        let body = if kind == "talk" { their_lines(&hit.body) } else { hit.body.clone() };
        out.push(Said { key: format!("{kind}:{id}"), at: hit.at, source, title: hit.title.clone(), text: clip(&body, SAID_ITEM_CHARS), theirs });
    }
    out.sort_by(|a, b| b.at.cmp(&a.at));
    out.truncate(SAID_MAX);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const BRIEF: &str = "## What is true now (as of 23 Nov 2026)\n\n- What it is: an assistant that finishes your to-dos.\n\n### Replaced\n\n- Replaced 23 Nov 2026: \"one app for everything\" (from 15 Oct 2026). Now: \"finishes your to-dos\" [s1]\n\n## About it\n\nA desktop app.\n\nStatus: shipping.";

    #[test]
    fn a_note_jelly_wrote_is_a_draft_and_never_their_own_words() {
        assert!(note_source(Some(crate::storage::NOTE_ORIGIN_WRITTEN)).1, "a note they wrote is theirs");
        assert!(note_source(Some("checkin")).1, "their answer to a check-in is theirs");
        for jelly in ["spoken", "typed"] {
            let (source, theirs) = note_source(Some(jelly));
            assert!(!theirs && source.contains("draft Jelly wrote"), "{jelly}: {source}");
        }
        assert!(!note_source(Some("backup")).1 && !note_source(None).1);
    }

    #[test]
    fn the_current_state_is_read_out_of_its_brief() {
        let now = now_section(BRIEF);
        assert!(now.starts_with(HEADING) && now.contains("### Replaced") && now.ends_with("[s1]"), "{now}");
        assert!(!now.contains("A desktop app"));
        assert_eq!(now_section("No page yet."), "");
        assert_eq!(page_of("No page yet.", 100), "No page yet.");
    }

    #[test]
    fn a_search_leads_with_the_page_and_marks_what_it_replaced() {
        let s = Storage::in_memory_for_tests();
        let id = s.find_or_create_workstream("Acme app", 10);
        s.set_workstream_brief(&id, BRIEF, "h", "The app.", 20);
        record_keys(&s, &id, "Acme app", &["note:old".into(), "decision:new".into()], &[("note:old".into(), "Replaced 23 Nov 2026: \"one app for everything\". Now: \"finishes your to-dos\".".into())]);
        let note = |id: &str, body: &str| MemoryHit::Note(crate::storage::NoteHit { kind: "note".into(), id: id.into(), title: "Pitch".into(), body: body.into(), with: vec![], at: 1 });
        let hits = vec![note("old", "One app for everything."), note("other", "Groceries.")];
        let out = render_with_now(&s, &hits, |h| crate::memory_search::render_hit(h, 0, &[], 400, true));
        let at = |x: &str| out.find(x).unwrap_or_else(|| panic!("{x} missing in {out}"));
        assert!(at("WHAT IS TRUE NOW about \"Acme app\"") < at("[OLDER: what is true now for \"Acme app\" replaced this."));
        assert!(at("[OLDER:") < at("One app for everything."));
        assert!(!out[at("Groceries")..].contains("[OLDER"), "only what the page replaced is marked");
        // A page written again keeps only what it says now.
        record_keys(&s, &id, "Acme app", &[], &[]);
        assert_eq!(keys(&s), Keys::default());
    }
}
