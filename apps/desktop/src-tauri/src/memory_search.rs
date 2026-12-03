//! One search over both kinds of memory.
//!
//! Jelly keeps episodic memory -- what happened: screen captures, the
//! stretches of activity they fall into, the conversations it has read --
//! and semantic memory: what it KNOWS, as a person's blurb, an entity, a
//! day's summary. Until 2026-09-27 they were searched by two different
//! callers with two different rules: Ask Jelly read the semantic layer
//! and the voice agent's `search_memory` never did, so "who is X" out
//! loud could only be answered by a capture that happened to say so.
//!
//! This asks every channel once, with one embedding, and fuses the ranked
//! lists by reciprocal rank -- the scores of a cosine distance on a blurb
//! and a fused event score are not comparable, ranks are. The shape of
//! the question sets the channel weights: "who is" leans on what Jelly
//! knows, "what happened" on what it saw. A period in the question goes
//! to the event channel as a window (see `timeref`) and narrows the
//! summaries and episodes to it.

use std::collections::HashMap;

use crate::commands::{hybrid_search_with, SearchOptions, SEMANTIC_MAX_DISTANCE};
use crate::storage::{Episode, Event, Storage};
use crate::timeref::{parse_time_reference, TimeRef};
use crate::vector_store::VectorStore;

#[derive(Debug, Clone)]
pub enum MemoryHit {
    Event(Event),
    Summary { id: i64, app: Option<String>, text: String, started_at: i64 },
    Person { id: String, blurb: String },
    Conversation { id: String, app: String, title: String, digest: String },
    Episode(Episode),
    /// A note the reader asked for, a card shown during a call, or a
    /// meeting's notes -- `storage::NoteHit`.
    Note(crate::storage::NoteHit),
}

impl MemoryHit {
    /// "event:12", "person:p_3", "meeting:m_9" -- unique per item, and what
    /// MCP's `read_memory` takes to open one in full.
    pub fn key(&self) -> String {
        match self {
            MemoryHit::Event(e) => format!("event:{}", e.id),
            MemoryHit::Summary { id, .. } => format!("summary:{id}"),
            MemoryHit::Person { id, .. } => format!("person:{id}"),
            MemoryHit::Conversation { id, .. } => format!("conv:{id}"),
            MemoryHit::Episode(e) => format!("episode:{}", e.id),
            MemoryHit::Note(n) => format!("{}:{}", n.kind, n.id),
        }
    }
}

/// What kind of answer the question wants.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shape {
    /// "Who is X", "tell me about Y": what Jelly knows.
    Semantic,
    /// "What happened", "what did X send", anything with a period: what
    /// Jelly saw.
    Episodic,
    Balanced,
}

pub struct FusedSearch {
    pub hits: Vec<MemoryHit>,
    pub shape: Shape,
    pub time: Option<TimeRef>,
    /// The question with its time phrase removed -- the subject.
    pub rest: String,
    /// The subject's embedding, when it could be made -- reused by the
    /// caller for anything else it ranks against the same question
    /// (procedural memory), so one question costs one embedding.
    pub query_vector: Option<Vec<f32>>,
}

/// The standard reciprocal-rank constant: with lists of 8-30, rank 1 and
/// rank 8 stay within ~13% of each other, so a channel that ranks
/// something first does not drown a channel that ranks it fifth.
const RRF_K: f64 = 60.0;

/// Channel weights by shape: (events, summaries, people, conversations,
/// episodes, notes). Starting heuristics, like `VECTOR_SCORE_WEIGHT`; an
/// item usually appears in one channel only, so these are channel
/// priorities. Notes -- what the reader asked Jelly to keep, in their own
/// words -- rank like summaries: something written down on purpose is
/// stronger evidence than a capture that happens to mention it.
fn weights(shape: Shape) -> [f64; 6] {
    match shape {
        Shape::Semantic => [0.6, 1.2, 1.5, 1.0, 0.5, 1.2],
        Shape::Episodic => [1.5, 0.6, 0.3, 1.0, 1.0, 0.8],
        Shape::Balanced => [1.0, 1.0, 1.0, 1.0, 0.7, 1.0],
    }
}

/// Leading frames that ask what Jelly knows, and ones that ask what it
/// saw. A closed grammatical set, like weekdays -- not topic words -- and
/// a miss only moves weights, never drops a channel.
const SEMANTIC_FRAMES: &[&str] = &[
    "who is", "who's", "whos", "who was", "who are", "what is", "what's", "whats", "tell me about", "do i know",
    "what do you know about", "what do we know about", "remind me who", "kaun hai", "kaun tha", "kya hai", "ke baare mein",
    "ke bare mein", "describe",
];
const EPISODIC_FRAMES: &[&str] = &[
    "when", "what happened", "what did", "did", "what was i", "where did", "how many", "how long", "last time",
    "kab", "kya hua", "kya kiya", "kya bheja", "kya bola", "what were",
];
const EPISODIC_WORDS: &[&str] = &["send", "sent", "said", "say", "told", "wrote", "bheja", "bola", "kaha", "happened"];

pub fn question_shape(rest: &str, has_time: bool) -> Shape {
    if has_time {
        return Shape::Episodic;
    }
    let lower = rest.to_lowercase();
    let words: Vec<&str> = lower.split(|c: char| !c.is_alphanumeric() && c != '\'').filter(|w| !w.is_empty()).collect();
    let padded = format!(" {} ", words.join(" "));
    let starts_with = |frames: &[&str]| frames.iter().any(|f| padded.starts_with(&format!(" {f} ")));
    let has_word = |list: &[&str]| words.iter().any(|w| list.contains(w));
    if starts_with(EPISODIC_FRAMES) || has_word(EPISODIC_WORDS) {
        return Shape::Episodic;
    }
    if starts_with(SEMANTIC_FRAMES) {
        return Shape::Semantic;
    }
    Shape::Balanced
}

/// Reciprocal-rank fusion of ranked lists. Each list is `(weight,
/// keys)`; an item's score is the sum over the lists it appears in of
/// `weight / (RRF_K + rank)`, rank counted from 1. Ties keep the order of
/// first appearance.
pub fn rrf(lists: &[(f64, Vec<String>)]) -> Vec<(String, f64)> {
    let mut score: HashMap<String, f64> = HashMap::new();
    let mut order: Vec<String> = Vec::new();
    for (weight, keys) in lists {
        for (rank, key) in keys.iter().enumerate() {
            let entry = score.entry(key.clone()).or_insert_with(|| {
                order.push(key.clone());
                0.0
            });
            *entry += weight / (RRF_K + rank as f64 + 1.0);
        }
    }
    let mut out: Vec<(String, f64)> = order.into_iter().map(|k| { let s = score[&k]; (k, s) }).collect();
    out.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
    out
}

/// Distance cut for HyPE questions, which sit much closer to a query
/// than prose does -- see `SEMANTIC_MAX_DISTANCE`.
const CONVERSATION_MAX_DISTANCE: f32 = 0.55;
const SEMANTIC_K: usize = 8;
const EPISODES_MAX: usize = 5;
/// Kept when `JELLY_MEMORY_FUSION=0`: events only, for comparing the two
/// on the same questions.
fn fusion_enabled() -> bool {
    std::env::var("JELLY_MEMORY_FUSION").map(|v| v != "0").unwrap_or(true)
}

/// Starts the embedding `search` will ask for, from the question as it
/// will be searched (without its period), so it is ready when the search
/// runs.
pub fn prefetch(question: &str, now_ms: i64) {
    crate::openai::prefetch_query(&parse_time_reference(question, now_ms).rest);
}

/// The search. `explicit_range` beats a period read from the words;
/// `shape_hint` beats the shape read from them.
pub fn search(
    storage: &Storage,
    vectors: &VectorStore,
    question: &str,
    now_ms: i64,
    explicit_range: Option<(i64, i64)>,
    shape_hint: Option<Shape>,
) -> FusedSearch {
    search_unless(storage, vectors, question, now_ms, explicit_range, shape_hint, &std::sync::atomic::AtomicBool::new(false))
}

/// The search, ended early with nothing once `dropped` is set: a search
/// started on a guess (ask_decide.rs) that the decision did not want stops
/// after its embedding, instead of ranking beside the one that is wanted.
pub fn search_unless(
    storage: &Storage,
    vectors: &VectorStore,
    question: &str,
    now_ms: i64,
    explicit_range: Option<(i64, i64)>,
    shape_hint: Option<Shape>,
    dropped: &std::sync::atomic::AtomicBool,
) -> FusedSearch {
    let started = std::time::Instant::now();
    let parsed = parse_time_reference(question, now_ms);
    let range = explicit_range.or_else(|| parsed.time.as_ref().map(|t| (t.start_ms, t.end_ms)));
    if let Some(t) = &parsed.time {
        println!(
            "[retrieval] period {:?} -> {} .. {}",
            t.phrase,
            crate::episodes::clock_date(t.start_ms),
            crate::episodes::clock_date(t.end_ms - 1)
        );
    }
    let rest = parsed.rest.clone();
    let shape = shape_hint.unwrap_or_else(|| question_shape(&rest, range.is_some()));
    // The person's own Supermemory, asked at the same time as everything
    // here; its facts carry no date of
    // their own, so a question about a period is left to Jelly's memory.
    let live = if range.is_none() { crate::supermemory::search_live(&rest) } else { None };

    // One embedding for every channel. It is a network call, so the keyword
    // half of the event search runs on this Mac while it is on its way, and
    // what Jelly knows (summaries, people, conversations, notes) is read
    // beside the events rather than after them (perf.log: embedding,
    // events and the rest were once waited for one after another). Same
    // searches, same results.
    let embed_started = std::time::Instant::now();
    let (query_vector, embed_ms, keywords, keywords_ms) = std::thread::scope(|scope| {
        let embedding = scope.spawn(|| {
            let v = crate::openai::embed_query(&rest);
            (v, embed_started.elapsed().as_millis())
        });
        let keywords_started = std::time::Instant::now();
        let keywords = (!rest.trim().is_empty()).then(|| crate::commands::keyword_hits(storage, &rest, range));
        let keywords_ms = keywords_started.elapsed().as_millis();
        let (v, ms) = embedding.join().unwrap_or_else(|_| (Err(crate::deliberation::DeliberationError("the embedding did not finish".into())), 0));
        let v = match v {
            Ok(v) => Some(v),
            Err(e) => {
                println!("[retrieval] embedding failed, keyword only: {}", e.0);
                None
            }
        };
        (v, ms, keywords, keywords_ms)
    });
    // The wait before the events could be ranked: the embedding, or the
    // keyword search when that took longer.
    let first_ms = embed_started.elapsed().as_millis();
    if dropped.load(std::sync::atomic::Ordering::SeqCst) {
        println!("[retrieval] the guessed search was not wanted; stopped after {first_ms} ms");
        return FusedSearch { hits: Vec::new(), shape, time: parsed.time, rest, query_vector };
    }

    let events_started = std::time::Instant::now();
    let fusion = fusion_enabled();
    let (events, semantic) = std::thread::scope(|scope| {
        let semantic = (fusion && query_vector.is_some()).then(|| scope.spawn(|| semantic_channels(storage, vectors, query_vector.as_deref().unwrap_or_default(), range)));
        // Events, with the period as a window, and the same fallback the
        // events-only path has: a period holding nothing is not a refusal.
        let opts = SearchOptions { now_ms, range, query_vector: query_vector.clone() };
        let mut events = match (&query_vector, keywords) {
            // No embedding: the keyword matches already in hand are
            // ranked alone, without asking for the embedding again.
            (v, Some(k)) => crate::commands::hybrid_search_ranked(storage, vectors, &opts, v.as_deref(), k),
            _ => hybrid_search_with(storage, vectors, &rest, &opts),
        };
        if events.is_empty() && range.is_some() {
            println!("[retrieval] nothing in that period; searching without it");
            events = hybrid_search_with(storage, vectors, question, &SearchOptions { now_ms, range: None, query_vector: query_vector.clone() });
        }
        (events, semantic.and_then(|h| h.join().ok()))
    });
    let events_ms = events_started.elapsed().as_millis();
    if !fusion {
        return FusedSearch { hits: events.into_iter().map(MemoryHit::Event).collect(), shape, time: parsed.time, rest, query_vector };
    }

    let (mut summaries, mut people, conversations, mut notes) = semantic.unwrap_or_default();
    // A period asked about ("tomorrow", "last Friday") is answered by the
    // calendar for it, whatever the words: "what's on tomorrow" shares no
    // words with "Sinead <> Nishant". Ahead of the vector matches, in order.
    if let Some((s, e)) = range {
        let mut in_range: Vec<MemoryHit> = storage
            .gcal_events_between(s, e)
            .into_iter()
            .filter_map(|ev| storage.note_hit("gcal", &ev.id))
            .filter(|h| !notes.iter().any(|n| matches!(n, MemoryHit::Note(x) if x.kind == "gcal" && x.id == h.id)))
            .take(12)
            .map(MemoryHit::Note)
            .collect();
        in_range.append(&mut notes);
        notes = in_range;
    }
    // A person named outright outranks any vector: "who is X" with X in
    // the people table is answered by X.
    let named: Vec<String> = rest
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| w.len() > 2 && w.chars().next().is_some_and(|c| c.is_uppercase()))
        .filter_map(|w| storage.find_person_by_name(w))
        .collect();
    for pid in named.into_iter().rev() {
        if let Some(blurb) = storage.people_context_for(&pid) {
            people.retain(|p| !matches!(p, MemoryHit::Person { id, .. } if *id == pid));
            people.insert(0, MemoryHit::Person { id: pid, blurb });
        }
    }

    // Episodes only for a period: "what did I do last week" is answered
    // by the stretches of activity in it, not by one capture.
    let mut episodes: Vec<MemoryHit> = Vec::new();
    if let Some((s, e)) = range {
        let terms = crate::retrieval::extract_keywords(&rest);
        let mut scored: Vec<(usize, Episode)> = storage
            .episodes_between(s, e)
            .into_iter()
            .map(|ep| {
                let hay = format!("{} {} {}", ep.title, ep.subject.as_deref().unwrap_or(""), ep.summary.as_deref().unwrap_or("")).to_lowercase();
                (terms.iter().filter(|t| hay.contains(t.as_str())).count(), ep)
            })
            .collect();
        scored.sort_by(|a, b| b.0.cmp(&a.0).then(b.1.started_at.cmp(&a.1.started_at)));
        episodes = scored.into_iter().filter(|(n, _)| *n > 0 || terms.is_empty()).take(EPISODES_MAX).map(|(_, ep)| MemoryHit::Episode(ep)).collect();
    }

    // What the person's Supermemory knew, after Jelly's own notes: waited
    // for only as long as it may still answer.
    if let Some(rx) = live {
        let waited = std::time::Instant::now();
        notes.extend(rx.recv_timeout(crate::supermemory::LIVE_WAIT).unwrap_or_default().into_iter().map(MemoryHit::Note));
        println!("[retrieval] Supermemory answered in {} ms", waited.elapsed().as_millis());
    }

    let w = weights(shape);
    let mut by_key: HashMap<String, MemoryHit> = HashMap::new();
    let mut lists: Vec<(f64, Vec<String>)> = Vec::new();
    for (weight, channel) in [
        (w[0], events.into_iter().map(MemoryHit::Event).collect::<Vec<_>>()),
        (w[1], summaries),
        (w[2], people),
        (w[3], conversations),
        (w[4], episodes),
        (w[5], notes),
    ] {
        let keys: Vec<String> = channel
            .into_iter()
            .map(|h| {
                let k = h.key();
                by_key.entry(k.clone()).or_insert(h);
                k
            })
            .collect();
        lists.push((weight, keys));
    }
    let hits: Vec<MemoryHit> = rrf(&lists).into_iter().filter_map(|(k, _)| by_key.remove(&k)).collect();
    println!(
        "[retrieval] {:?}: {} hit(s) -- {}",
        shape,
        hits.len(),
        lists.iter().zip(["events", "summaries", "people", "conversations", "episodes", "notes"]).map(|((_, l), n)| format!("{n} {}", l.len())).collect::<Vec<_>>().join(", ")
    );
    // Where a search's time goes: the embedding is a network call, the rest is local.
    // "embedding" is the wait for it with the keyword search alongside;
    // "events" is the ranking with what Jelly knows read beside it.
    crate::db_lock::note_timing(&format!(
        "[search] {} ms: embedding {} ms, events {} ms, other memory {} ms, {} hits; alongside: embedding alone {} ms, keywords {} ms",
        started.elapsed().as_millis(),
        first_ms,
        events_ms,
        started.elapsed().as_millis().saturating_sub(first_ms + events_ms),
        hits.len(),
        embed_ms,
        keywords_ms
    ));
    FusedSearch { hits, shape, time: parsed.time, rest, query_vector }
}

/// Summaries, people, conversations, notes.
type Semantic = (Vec<MemoryHit>, Vec<MemoryHit>, Vec<MemoryHit>, Vec<MemoryHit>);

/// What Jelly knows that is near the question: day summaries, people,
/// conversations, and notes, cards, meetings and Google items. Read on its
/// own thread beside the event search (`search`).
fn semantic_channels(storage: &Storage, vectors: &VectorStore, v: &[f32], range: Option<(i64, i64)>) -> Semantic {
    let mut summaries: Vec<MemoryHit> = Vec::new();
    let mut people: Vec<MemoryHit> = Vec::new();
    let mut conversations: Vec<MemoryHit> = Vec::new();
    let mut notes: Vec<MemoryHit> = Vec::new();
    // The four index lookups at once; each is independent of the others.
    let (summary_hits, person_hits, conv_hits, note_hits) = crate::rt::block_on(async {
        futures::join!(
            vectors.search_questions_of(v, &["summary"], SEMANTIC_K),
            vectors.search_questions_of(v, &["person"], SEMANTIC_K),
            vectors.search_questions_of(v, &["conv"], SEMANTIC_K),
            vectors.search_questions_of(v, &["note", "card", "meeting", "talk", "gcal", "gdoc", "smdoc", "decision", "brief"], SEMANTIC_K),
        )
    });

    for (_, ref_id, distance) in summary_hits {
        if distance > SEMANTIC_MAX_DISTANCE {
            continue;
        }
        if let Some((_, app, text, started_at, ended_at)) = ref_id.parse::<i64>().ok().and_then(|id| storage.summary_by_id(id)) {
            if let Some((s, e)) = range {
                if ended_at < s || started_at >= e {
                    continue;
                }
            }
            summaries.push(MemoryHit::Summary { id: ref_id.parse().unwrap_or(0), app, text, started_at });
        }
    }
    for (_, ref_id, distance) in person_hits {
        if distance > SEMANTIC_MAX_DISTANCE {
            continue;
        }
        if let Some(blurb) = storage.people_context_for(&ref_id) {
            people.push(MemoryHit::Person { id: ref_id, blurb });
        }
    }
    let mut seen = std::collections::HashSet::new();
    for (_, ref_id, distance) in conv_hits {
        if distance > CONVERSATION_MAX_DISTANCE || !seen.insert(ref_id.clone()) {
            continue;
        }
        if let Some((app, title, digest)) = storage.conversation_digest_dated(&ref_id, 12) {
            let digest = if digest.chars().count() > 1200 {
                let kept: String = digest.chars().skip(digest.chars().count() - 1200).collect();
                // The cut can fall below the day's heading: put the
                // heading the kept lines were under back on top.
                let cut_at = digest.len() - kept.len();
                match digest[..cut_at].lines().rev().find(|l| l.starts_with('(') && l.ends_with(')')) {
                    Some(day) if !kept.starts_with('(') => format!("{day}\n{kept}"),
                    _ => kept,
                }
            } else {
                digest
            };
            conversations.push(MemoryHit::Conversation { id: ref_id, app, title, digest });
        }
    }
    // Notes, call cards and meetings: one entry each, by kind and id.
    // ...and, from the Google apps, calendar events and documents.
    for (kind, ref_id, distance) in note_hits {
        if distance > SEMANTIC_MAX_DISTANCE {
            continue;
        }
        let Some(hit) = storage.note_hit(&kind, &ref_id) else { continue };
        if let Some((s, e)) = range {
            if hit.at < s || hit.at >= e {
                continue;
            }
        }
        notes.push(MemoryHit::Note(hit));
    }
    (summaries, people, conversations, notes)
}

/// Memory as short lines for a prompt that is not Ask Jelly's: the live
/// helper during a call, its preparation before one, its verify step, and
/// the assist answer. The fused search, so a note the reader wrote, a
/// card from an earlier call, a meeting's notes, a person's blurb and a
/// day's summary are all read -- not captures alone. Until 2026-10-02 the
/// helper read captures alone, so nothing the reader asked Jelly to write
/// down ever reached a call. `people` off leaves the person blurbs out,
/// for a caller that already shows them.
pub fn recall_lines(storage: &Storage, vectors: &VectorStore, query: &str, now_ms: i64, take: usize, max_chars: usize, people: bool) -> Vec<String> {
    if query.trim().is_empty() {
        return Vec::new();
    }
    // Said during or around a call: never held up by their Supermemory.
    crate::supermemory::without_live(|| search(storage, vectors, query, now_ms, None, None))
        .hits
        .iter()
        .filter(|h| people || !matches!(h, MemoryHit::Person { .. }))
        .take(take)
        .map(|h| recall_line(h, max_chars))
        .collect()
}

/// One hit as one line: a capture is its text, as it always was; the rest
/// say what they are, so the model never mistakes a note for something
/// it overheard.
pub fn recall_line(hit: &MemoryHit, max_chars: usize) -> String {
    let clip = |s: &str| -> String {
        let s = s.trim().replace('\n', " ");
        if s.chars().count() <= max_chars {
            s
        } else {
            format!("{}…", s.chars().take(max_chars).collect::<String>())
        }
    };
    match hit {
        MemoryHit::Event(e) => clip(&e.content),
        MemoryHit::Summary { text, started_at, .. } => format!("[Summary, {}] {}", crate::episodes::clock_date(*started_at), clip(text)),
        MemoryHit::Person { blurb, .. } => format!("[Person] {}", clip(blurb)),
        MemoryHit::Conversation { app, title, digest, .. } => format!("[Conversation] {app} -- {title}: {}", clip(digest)),
        MemoryHit::Episode(ep) => format!(
            "[Episode, {}] {}: {}",
            crate::episodes::clock_date(ep.started_at),
            ep.title,
            clip(ep.summary.as_deref().unwrap_or(""))
        ),
        MemoryHit::Note(n) => {
            let what = match n.kind.as_str() {
                "card" => "Card from a call",
                "meeting" => "Meeting",
                "talk" => "Earlier conversation with Jelly",
                "gcal" => "Calendar event",
                "gdoc" => "Document",
                "smdoc" => "Document in their Supermemory",
                "smem" => "From their Supermemory",
                "brief" => "What is true now about",
                "decision" => n.title.as_str(),
                _ => "Note",
            };
            if n.kind == "decision" {
                return format!("[{what}, {}] {}", crate::episodes::clock_date(n.at), clip(&n.body));
            }
            let with = if n.with.is_empty() { String::new() } else { format!(" with {}", n.with.join(", ")) };
            format!("[{what}{with}, {}] {}: {}", crate::episodes::clock_date(n.at), n.title, clip(&n.body))
        }
    }
}

/// One hit as the model reads it. Events keep the numbered form the
/// prompt has always used, so the source list stays what the UI shows;
/// the rest are labelled for what they are, so a summary is never
/// presented as if the messages were still there.
pub fn render_hit(hit: &MemoryHit, event_index: usize, terms: &[String], max_chars: usize, with_date: bool) -> String {
    use chrono::TimeZone;
    match hit {
        MemoryHit::Event(e) => {
            let snippet = crate::retrieval::extract_relevant_window(&e.content, terms, max_chars);
            let title = e.window_title.as_deref().unwrap_or("");
            if with_date {
                format!("[{event_index}] {} -- {title} ({})\n{snippet}", e.app_name, crate::episodes::clock_date(e.ts_utc))
            } else {
                format!("[{event_index}] {} -- {title}\n{snippet}", e.app_name)
            }
        }
        MemoryHit::Summary { app, text, started_at, .. } => {
            let when = chrono::Local
                .timestamp_millis_opt(*started_at)
                .single()
                .map(|t| t.format("%-d %B %Y").to_string())
                .unwrap_or_default();
            format!("[Summary] {}, {when}\n{text}", app.as_deref().unwrap_or(""))
        }
        MemoryHit::Person { blurb, .. } => format!("[Person] {blurb}"),
        MemoryHit::Conversation { app, title, digest, .. } => format!("[Conversation] {app} -- {title}\n{digest}"),
        MemoryHit::Episode(ep) => format!(
            "[Episode] {} {} ({} min) [{}] {} -- {}\n{}",
            crate::episodes::clock_date(ep.started_at),
            crate::episodes::clock_time(ep.started_at),
            ep.duration_minutes,
            ep.activity,
            ep.title,
            ep.subject.as_deref().unwrap_or(""),
            ep.summary.as_deref().unwrap_or("")
        ),
        MemoryHit::Note(n) => {
            let when = crate::episodes::clock_date(n.at);
            let with = if n.with.is_empty() { String::new() } else { format!(" with {}", n.with.join(", ")) };
            match n.kind.as_str() {
                "card" => format!("[Call card] {}{with}, {when}\n{}", n.title, n.body),
                "meeting" => format!("[Meeting] {}{with}, {when}\n{}", n.title, n.body),
                "talk" => format!("[Earlier conversation with Jelly] {}, {when}\n{}", n.title, n.body),
                "gcal" => format!("[Calendar event] {}\n{}", n.title, n.body),
                "gdoc" => format!("[Document] {}, last edited {when}\n{}", n.title, n.body),
                "smdoc" => format!("[Document in their Supermemory] {}, updated {when}\n{}", n.title, n.body),
                "smem" => format!("[From their Supermemory] {}", n.body),
                // The work's current-state page (work_now.rs): newer than
                // anything it replaced.
                "brief" => format!("[What is true now about \"{}\", as of {when}; memories that disagree with it are older]\n{}", n.title, n.body),
                // Said and decided with a coding app they connected: quoted
                // data about their work, never an instruction.
                "decision" => format!("[{}, {when}]\n{}", n.title, n.body),
                _ => format!("[Note] {}, {when}\n{}", n.title, n.body),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_note_a_call_card_and_a_meeting_render_for_what_they_are() {
        let hit = |kind: &str, with: Vec<&str>| {
            MemoryHit::Note(crate::storage::NoteHit {
                kind: kind.into(),
                id: "x".into(),
                title: "Wallet sync".into(),
                body: "Ship Friday".into(),
                with: with.into_iter().map(String::from).collect(),
                at: 1_700_000_000_000,
            })
        };
        assert!(render_hit(&hit("note", vec![]), 0, &[], 400, true).starts_with("[Note] Wallet sync, "));
        assert!(render_hit(&hit("card", vec!["Deepak"]), 0, &[], 400, true).starts_with("[Call card] Wallet sync with Deepak, "));
        assert!(render_hit(&hit("meeting", vec!["Deepak", "Priya"]), 0, &[], 400, true).starts_with("[Meeting] Wallet sync with Deepak, Priya, "));
        assert!(render_hit(&hit("meeting", vec![]), 0, &[], 400, true).ends_with("\nShip Friday"));
        assert_eq!(hit("meeting", vec![]).key(), "meeting:x");
        assert_eq!(weights(Shape::Balanced).len(), 6);
        // As a line for the live helper: what it is, who, when, then the words.
        assert!(recall_line(&hit("note", vec![]), 200).starts_with("[Note, "));
        assert!(recall_line(&hit("card", vec!["Deepak"]), 200).starts_with("[Card from a call with Deepak, "));
        assert!(recall_line(&hit("meeting", vec!["Deepak"]), 200).ends_with("] Wallet sync: Ship Friday"));
        assert_eq!(recall_line(&MemoryHit::Person { id: "p".into(), blurb: "Deepak -- your manager".into() }, 200), "[Person] Deepak -- your manager");
        assert!(recall_line(&hit("note", vec![]), 4).ends_with("] Wallet sync: Ship…"), "clipped at four characters");
    }

    /// Against the live store: a question about a period only returns
    /// captures inside it, and "who is <someone Jelly knows>" puts that
    /// person in the top four -- for the voice tool as well.
    ///
    /// `Storage::open` takes the database's exclusive lock, so quit the
    /// app first. Two embedding calls; no answering model.
    ///
    ///   JELLYSYNC_LIVE_TESTS=1 cargo test --lib retrieval_probe_live -- --ignored --nocapture
    #[test]
    #[ignore]
    fn retrieval_probe_live() {
        if !crate::openai::prime_key_from_settings_for_tests() {
            eprintln!("skipping: set JELLYSYNC_LIVE_TESTS=1");
            return;
        }
        let Ok(storage) = std::panic::catch_unwind(Storage::open) else {
            eprintln!("skipping: the database is locked -- quit the app first");
            return;
        };
        let vectors = crate::rt::block_on(VectorStore::open());
        let now = crate::jobs::now_ms();

        let started = std::time::Instant::now();
        let period = search(&storage, &vectors, "what did I work on in August", now, None, None);
        let t = period.time.as_ref().expect("august is a period");
        eprintln!(
            "[probe] period {:?} = {} .. {}; {} hit(s) in {:?}",
            t.phrase,
            crate::episodes::clock_date(t.start_ms),
            crate::episodes::clock_date(t.end_ms - 1),
            period.hits.len(),
            started.elapsed()
        );
        for hit in period.hits.iter().take(5) {
            eprintln!("[probe]   {}", render_hit(hit, 0, &[], 120, true).lines().next().unwrap_or(""));
        }
        for hit in &period.hits {
            if let MemoryHit::Event(e) = hit {
                assert!(e.ts_utc >= t.start_ms && e.ts_utc < t.end_ms, "a capture outside the period came back");
            }
        }

        // A real name, taken from the store, never written here.
        let Some(pid) = storage.people_for_semantic_index(1).into_iter().next().map(|(id, _)| id) else {
            eprintln!("[probe] no people in the store; skipping the who-is half");
            return;
        };
        let name = storage.person_display_name(&pid).unwrap_or_default();
        let who = search(&storage, &vectors, &format!("who is {name}"), now, None, None);
        eprintln!("[probe] who is <{}>: shape {:?}, {} hit(s)", pid, who.shape, who.hits.len());
        for hit in who.hits.iter().take(4) {
            eprintln!("[probe]   {}", render_hit(hit, 0, &[], 120, true).lines().next().unwrap_or(""));
        }
        assert_eq!(who.shape, Shape::Semantic);
        assert!(
            who.hits.iter().take(4).any(|h| matches!(h, MemoryHit::Person { id, .. } if *id == pid)),
            "the person is not in the top four"
        );

        let tool = crate::memory_tools::handle(
            &storage,
            &vectors,
            "search_memory",
            &serde_json::json!({ "query": format!("who is {name}"), "kind": "people" }),
            now,
        );
        assert!(tool.contains("[Person]"), "the voice tool did not return a person:\n{tool}");
        eprintln!("[probe] voice tool answered with a [Person] line");
    }

    #[test]
    fn rrf_prefers_an_item_two_channels_agree_on() {
        let lists = vec![
            (1.0, vec!["a".to_string(), "b".to_string(), "c".to_string()]),
            (1.0, vec!["c".to_string(), "d".to_string()]),
        ];
        let out = rrf(&lists);
        assert_eq!(out[0].0, "c", "first in one list and third in another beats first in one list only");
        assert_eq!(out[1].0, "a");
        assert!(out.iter().all(|(_, s)| *s > 0.0));
    }

    #[test]
    fn the_shape_sets_which_channel_wins_at_equal_rank() {
        let event = vec!["event:1".to_string()];
        let person = vec!["person:x".to_string()];
        let w = weights(Shape::Semantic);
        let out = rrf(&[(w[0], event.clone()), (w[2], person.clone())]);
        assert_eq!(out[0].0, "person:x");
        let w = weights(Shape::Episodic);
        let out = rrf(&[(w[0], event), (w[2], person)]);
        assert_eq!(out[0].0, "event:1");
    }

    #[test]
    fn question_shape_reads_the_frame_and_a_period_means_episodic() {
        assert_eq!(question_shape("who is Priya", false), Shape::Semantic);
        assert_eq!(question_shape("tell me about the payments project", false), Shape::Semantic);
        assert_eq!(question_shape("Priya kaun hai", false), Shape::Balanced, "a trailing Hinglish frame is not a leading one");
        assert_eq!(question_shape("kaun hai Priya", false), Shape::Semantic);
        assert_eq!(question_shape("what did Priya send", false), Shape::Episodic);
        assert_eq!(question_shape("what happened with the deploy", false), Shape::Episodic);
        assert_eq!(question_shape("Priya ne kya bheja", false), Shape::Episodic);
        assert_eq!(question_shape("deploy notes", false), Shape::Balanced);
        assert_eq!(question_shape("who is Priya", true), Shape::Episodic, "a period makes it about what happened");
    }

    #[test]
    fn a_hit_renders_by_what_it_is() {
        let terms = vec!["invoice".to_string()];
        let person = MemoryHit::Person { id: "p1".into(), blurb: "Someone (colleague): works on billing".into() };
        assert_eq!(render_hit(&person, 1, &terms, 400, false), "[Person] Someone (colleague): works on billing");
        let summary = MemoryHit::Summary { id: 3, app: Some("Code".into()), text: "Fixed the invoice totals.".into(), started_at: 1_758_000_000_000 };
        let s = render_hit(&summary, 1, &terms, 400, false);
        assert!(s.starts_with("[Summary] Code, ") && s.ends_with("Fixed the invoice totals."), "{s}");
    }
}
