//! Jelly v2, experimental: a second, targeted search when the first
//! retrieval is not enough. Nothing in the app calls this yet; the BEAM
//! harness does (evals.rs, `JELLY_BEAM_ROUTER`), on a development split,
//! so Jelly v1 -- frozen at 87.57% on BEAM-100K -- is untouched.
//!
//! Two parts, kept apart so either can change alone:
//!
//! - a [`Router`] reads the question and the first evidence and returns a
//!   [`Route`]: whether a second search is needed and of what kind. It
//!   never answers. Any model can sit behind the trait -- gpt-5-nano first,
//!   Jev (TypeSafe) second -- and the pipeline around it does not change.
//! - [`second_retrieval`] turns a route into evidence with Jelly's own
//!   `memory_search`: captures the first retrieval did not already hold,
//!   within a token budget, in date order where order is the point.
//!
//! BEAM-100K, where this comes from: Jelly lost most of its remaining
//! points on counting across sessions (61%) and knowledge updates (76%),
//! questions whose evidence is several messages scattered through a long
//! history, and the answering model never used its search tool (0 of
//! 400) -- so the decision to look again has to be made for it.

use crate::memory_search::MemoryHit;
use crate::storage::Storage;
use crate::vector_store::VectorStore;

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SearchType {
    /// How many, a total, every item of a kind, across sessions.
    Count,
    /// The current value of something that changed: the newest mention and
    /// the ones it replaced.
    Update,
    /// Statements that may disagree: all of them.
    Contradiction,
    /// Earliest, latest, order, or time between events: dated mentions.
    Temporal,
    /// Several scattered messages -- progress over time, a summary.
    BroadRecall,
    None,
}

impl SearchType {
    pub const ALL: [SearchType; 6] =
        [SearchType::Count, SearchType::Update, SearchType::Contradiction, SearchType::Temporal, SearchType::BroadRecall, SearchType::None];

    pub fn key(self) -> &'static str {
        match self {
            SearchType::Count => "count",
            SearchType::Update => "update",
            SearchType::Contradiction => "contradiction",
            SearchType::Temporal => "temporal",
            SearchType::BroadRecall => "broad_recall",
            SearchType::None => "none",
        }
    }

    pub fn from_key(key: &str) -> Option<SearchType> {
        SearchType::ALL.into_iter().find(|t| t.key() == key.trim())
    }

    /// What each kind means, in the words a router reads.
    pub fn meaning(self) -> &'static str {
        match self {
            SearchType::Count => "the question asks how many, for a total, or for every item of some kind mentioned across several conversations, and the evidence may not hold all of them",
            SearchType::Update => "the question asks for the current value of something that may have changed over time, so the newest mention and the older ones it replaced are both needed",
            SearchType::Contradiction => "the user may have said conflicting things about this, so every statement about it is needed",
            SearchType::Temporal => "the question is about the earliest or latest occurrence, an order of events, or the time between them, so dated mentions are needed",
            SearchType::BroadRecall => "the answer needs several messages scattered through the history, such as progress over time or a summary, beyond what the evidence shows",
            SearchType::None => "the evidence already holds what the question needs",
        }
    }

    /// Whether the combined evidence reads best oldest first.
    fn chronological(self) -> bool {
        matches!(self, SearchType::Update | SearchType::Temporal)
    }
}

/// A router's decision. `query_rewrite` is empty when the router cannot
/// write one (Jev does not generate text); the question is searched then.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct Route {
    pub needs_second_search: bool,
    pub search_type: SearchType,
    pub confidence: f64,
    pub query_rewrite: String,
}

impl Route {
    pub fn none() -> Route {
        Route { needs_second_search: false, search_type: SearchType::None, confidence: 1.0, query_rewrite: String::new() }
    }

    /// A route acts only when it says to search and names a kind.
    pub fn acts(&self) -> bool {
        self.needs_second_search && self.search_type != SearchType::None
    }
}

pub trait Router {
    fn name(&self) -> String;
    fn route(&self, question: &str, evidence: &str) -> Result<Route, String>;
}

fn router_instructions() -> String {
    let kinds: Vec<String> = SearchType::ALL.iter().map(|t| format!("- {}: {}.", t.key(), t.meaning())).collect();
    router_instructions_from(&kinds.join("\n"))
}

/// The instructions around the list of kinds, so the named text can be
/// read as a template too.
fn router_instructions_from(kinds: &str) -> String {
    crate::prompts::named("second_search.router_instructions", &[("kinds", kinds)], &format!(
        "You decide whether a memory assistant's FIRST EVIDENCE (excerpts it retrieved from the user's past conversations) \
is enough to answer the user's QUESTION, and if not, what second search to run. You never answer the question.\n\n\
Reply with one JSON object and nothing else:\n\
{{\"needs_second_search\": true|false, \"search_type\": \"count|update|contradiction|temporal|broad_recall|none\", \"confidence\": 0.0-1.0, \"query_rewrite\": \"...\"}}\n\n\
search_type:\n{}\n\n\
needs_second_search is true exactly when search_type is not none. confidence is how sure you are of this decision. \
query_rewrite is a short search query (a few specific words, the names and things involved) aimed at what the evidence is missing; \
empty when search_type is none.",
        kinds
    ))
}

/// A generative model as router, through the app's own routing: purpose
/// "route" (gpt-5-nano, see `openai::model_for`).
pub struct ModelRouter;

impl Router for ModelRouter {
    fn name(&self) -> String {
        format!("model:{}", crate::openai::model_for("route"))
    }

    fn route(&self, question: &str, evidence: &str) -> Result<Route, String> {
        let prompt = format!("QUESTION: {question}\n\nFIRST EVIDENCE:\n{evidence}");
        let raw = crate::openai::generate_json(&router_instructions(), &prompt, "route").map_err(|e| e.0)?;
        parse_route(&raw)
    }
}

/// The router's JSON as a route; an unknown kind or a missing field is an
/// error, never a guess.
pub fn parse_route(raw: &str) -> Result<Route, String> {
    let v: serde_json::Value = serde_json::from_str(raw.trim()).map_err(|e| format!("route is not JSON: {e}: {raw}"))?;
    let kind = v["search_type"].as_str().and_then(SearchType::from_key).ok_or_else(|| format!("route has no known search_type: {raw}"))?;
    let needs = v["needs_second_search"].as_bool().ok_or_else(|| format!("route has no needs_second_search: {raw}"))?;
    Ok(Route {
        needs_second_search: needs,
        search_type: kind,
        confidence: v["confidence"].as_f64().unwrap_or(0.0).clamp(0.0, 1.0),
        query_rewrite: v["query_rewrite"].as_str().unwrap_or("").trim().to_string(),
    })
}

/// Jev (TypeSafe System One) as router: one yes/no and one choice over the
/// same state, answered independently. Jev reads literally and cannot
/// write, so it gives no query; the confidence is the choice's.
pub struct JevRouter;

impl Router for JevRouter {
    fn name(&self) -> String {
        format!("jev:{}", crate::typesafe::MODEL)
    }

    fn route(&self, question: &str, evidence: &str) -> Result<Route, String> {
        use crate::typesafe::{choice, judge, noul, Answer};
        let state = serde_json::json!({"question": question, "first_evidence": evidence});
        let options: Vec<(&str, &str)> = SearchType::ALL.iter().map(|t| (t.key(), t.meaning())).collect();
        let mut questions = std::collections::BTreeMap::new();
        questions.insert(
            "insufficient".to_string(),
            noul("Is first_evidence missing something the question needs -- a message, a later or earlier mention, or one of several items it asks about?"),
        );
        questions.insert("kind".to_string(), choice("What kind of second search would find what the question still needs?", &options));
        let answers = judge(&state, &questions, "route").map_err(|e| e.0)?;
        let p = match answers.get("insufficient") {
            Some(Answer::Noul { noul }) => *noul,
            _ => return Err("jev gave no answer on sufficiency".to_string()),
        };
        let (kind, confidence) = match answers.get("kind") {
            Some(Answer::Choice { choice, confidence, .. }) => (SearchType::from_key(choice).ok_or_else(|| format!("jev chose {choice:?}"))?, *confidence),
            _ => return Err("jev gave no search kind".to_string()),
        };
        Ok(Route { needs_second_search: p >= 0.5 && kind != SearchType::None, search_type: kind, confidence, query_rewrite: String::new() })
    }
}

/// Evidence after the second search: the first hits plus the captures the
/// second found that the first did not hold, as many as fit
/// `extra_tokens` (~ characters / 4). Oldest first for updates and
/// questions of time, rank order otherwise. Returns the hits and how many
/// were added.
pub fn second_retrieval(
    storage: &Storage,
    vectors: &VectorStore,
    route: &Route,
    question: &str,
    now_ms: i64,
    range: Option<(i64, i64)>,
    first: &[MemoryHit],
    extra_tokens: usize,
) -> (Vec<MemoryHit>, usize) {
    if !route.acts() {
        return (first.to_vec(), 0);
    }
    let query = if route.query_rewrite.is_empty() { question } else { route.query_rewrite.as_str() };
    let found = crate::memory_search::search(storage, vectors, query, now_ms, range, None).hits;
    merge(route, first, found, extra_tokens)
}

/// The merge step of `second_retrieval`, apart from the search so it can be
/// tested without one.
pub fn merge(route: &Route, first: &[MemoryHit], found: Vec<MemoryHit>, extra_tokens: usize) -> (Vec<MemoryHit>, usize) {
    let mut combined: Vec<MemoryHit> = first.to_vec();
    if !route.acts() {
        return (combined, 0);
    }
    let held: std::collections::HashSet<i64> = first
        .iter()
        .filter_map(|h| match h {
            MemoryHit::Event(e) => Some(e.id),
            _ => None,
        })
        .collect();
    let mut budget = extra_tokens * 4;
    let mut added = 0usize;
    for hit in found {
        let MemoryHit::Event(e) = &hit else { continue };
        if held.contains(&e.id) {
            continue;
        }
        let size = e.content.chars().count();
        if size > budget {
            break;
        }
        budget -= size;
        added += 1;
        combined.push(hit);
    }
    if route.search_type.chronological() {
        // Stable: what Jelly knows (non-captures) keeps its place ahead of
        // the captures, which go oldest first.
        combined.sort_by_key(|h| match h {
            MemoryHit::Event(e) => (1, e.ts_utc),
            _ => (0, 0),
        });
    }
    (combined, added)
}

/// How the multi-evidence second search gathers and selects.
#[derive(Clone, Copy, Debug)]
pub struct GatherOptions {
    /// Captures it may add, in tokens (~ characters / 4).
    pub extra_tokens: usize,
    /// Vector neighbours asked for, per search angle.
    pub vector_k: usize,
    /// Keyword matches kept per term, by relevance.
    pub keyword_k: i64,
    /// Spread picks across the history rather than taking the top in order.
    pub diverse: bool,
    /// Captures closer in time than this count as the same stretch of
    /// conversation for spreading.
    pub same_stretch_ms: i64,
}

/// Measured offline on BEAM 500K dev conversations 1-4 (2026-09-29), the
/// 23 questions whose first retrieval missed cited messages in the abilities
/// retrieval decides: ranked, with the router's query, at 8K tokens, brought
/// in at least one missing message for 18 and all of them for 12 (the
/// generic second search: 8 and 6). Spreading picks across time was worse at
/// every budget (at most 11 and 6) -- the missing message usually sits near
/// evidence already found -- so it is off.
impl Default for GatherOptions {
    fn default() -> Self {
        GatherOptions { extra_tokens: 8_000, vector_k: 100, keyword_k: 50, diverse: false, same_stretch_ms: 3 * 3_600_000 }
    }
}

/// The multi-evidence second search. The generic one re-asked
/// `memory_search` -- the same 30-deep neighbourhood the first retrieval came
/// from -- and on BEAM's 500K dev conversations it brought in every missing
/// cited message for 6 of 37 questions, though 38 of the 47 missing messages
/// in the questions retrieval decides ranked in a plain vector top 100.
///
/// This one gathers wide and selects for coverage:
/// - candidates from several angles -- the question, the router's query when
///   there is one, and the question's keywords alone -- each contributing its
///   vector neighbours and its keyword matches by relevance, fused by rank;
/// - selection that prefers stretches of the conversation the evidence does
///   not already cover, so picks spread through the history instead of
///   crowding one session;
/// - updates, contradictions and questions of time read oldest first, a
///   timeline, so the newest value sits last.
pub fn gather(
    storage: &Storage,
    vectors: &VectorStore,
    route: &Route,
    question: &str,
    range: Option<(i64, i64)>,
    first: &[MemoryHit],
    opts: &GatherOptions,
) -> (Vec<MemoryHit>, usize) {
    if !route.acts() {
        return (first.to_vec(), 0);
    }
    let keywords = crate::retrieval::extract_keywords(question).join(" ");
    let mut angles: Vec<String> = vec![question.to_string()];
    for extra in [route.query_rewrite.clone(), keywords] {
        if !extra.trim().is_empty() && !angles.contains(&extra) {
            angles.push(extra);
        }
    }
    let in_range = |ts: i64| range.map_or(true, |(s, e)| ts >= s && ts < e);

    // Reciprocal-rank fusion over every angle's two lists.
    let mut fused: std::collections::HashMap<i64, f64> = std::collections::HashMap::new();
    let mut add_list = |ids: Vec<i64>| {
        for (rank, id) in ids.into_iter().enumerate() {
            *fused.entry(id).or_insert(0.0) += 1.0 / (60.0 + rank as f64 + 1.0);
        }
    };
    let embedded = crate::openai::embed_batch(&angles).unwrap_or_default();
    for v in &embedded {
        add_list(crate::rt::block_on(vectors.search(v, opts.vector_k)).into_iter().map(|(id, _)| id).collect());
    }
    for angle in &angles {
        let mut weight: std::collections::HashMap<i64, f64> = std::collections::HashMap::new();
        for term in crate::retrieval::extract_keywords(angle) {
            let count = storage.count_matching_events(&term);
            if count == 0 {
                continue;
            }
            let w = crate::retrieval::idf_weight(count);
            for e in storage.search_events(&term, opts.keyword_k) {
                *weight.entry(e.id).or_insert(0.0) += w;
            }
        }
        let mut ranked: Vec<(i64, f64)> = weight.into_iter().collect();
        ranked.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal).then(a.0.cmp(&b.0)));
        add_list(ranked.into_iter().map(|(id, _)| id).collect());
    }

    let held: std::collections::HashSet<i64> = first.iter().filter_map(|h| if let MemoryHit::Event(e) = h { Some(e.id) } else { None }).collect();
    let mut ids: Vec<(i64, f64)> = fused.into_iter().filter(|(id, _)| !held.contains(id)).collect();
    ids.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal).then(a.0.cmp(&b.0)));
    let score: std::collections::HashMap<i64, f64> = ids.iter().copied().collect();
    let pool: Vec<crate::storage::Event> = {
        let wanted: Vec<i64> = ids.iter().map(|(id, _)| *id).collect();
        let mut events = storage.get_events_by_ids(&wanted);
        events.retain(|e| in_range(e.ts_utc));
        events.sort_by(|a, b| score[&b.id].partial_cmp(&score[&a.id]).unwrap_or(std::cmp::Ordering::Equal).then(a.id.cmp(&b.id)));
        events
    };

    // Selection: best first, each candidate discounted by how many picks
    // (the first evidence included) already sit in its stretch of time.
    let mut covered: Vec<i64> = first.iter().filter_map(|h| if let MemoryHit::Event(e) = h { Some(e.ts_utc) } else { None }).collect();
    let mut remaining = pool;
    let mut budget = opts.extra_tokens * 4;
    let mut picked: Vec<crate::storage::Event> = Vec::new();
    while !remaining.is_empty() {
        let best = (0..remaining.len())
            .max_by(|&a, &b| {
                let adjusted = |i: usize| {
                    let e = &remaining[i];
                    let crowd = if opts.diverse { covered.iter().filter(|t| (**t - e.ts_utc).abs() < opts.same_stretch_ms).count() } else { 0 };
                    score[&e.id] / (1.0 + crowd as f64)
                };
                adjusted(a).partial_cmp(&adjusted(b)).unwrap_or(std::cmp::Ordering::Equal).then(b.cmp(&a))
            })
            .unwrap();
        let e = remaining.swap_remove(best);
        let size = e.content.chars().count();
        if size > budget {
            // Too big for what is left; a smaller one may still fit.
            continue;
        }
        budget -= size;
        covered.push(e.ts_utc);
        picked.push(e);
    }
    let added = picked.len();
    let mut combined: Vec<MemoryHit> = first.to_vec();
    combined.extend(picked.into_iter().map(MemoryHit::Event));
    if matches!(route.search_type, SearchType::Update | SearchType::Temporal | SearchType::Contradiction) {
        combined.sort_by_key(|h| match h {
            MemoryHit::Event(e) => (1, e.ts_utc),
            _ => (0, 0),
        });
    }
    (combined, added)
}

/// Every named prompt in this file, for the registry test.
#[cfg(test)]
pub(crate) fn named_prompts() -> Vec<String> {
    vec![router_instructions_from("{kinds}")]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_route_parses_strictly() {
        let r = parse_route(r#"{"needs_second_search": true, "search_type": "count", "confidence": 0.8, "query_rewrite": "columns transactions table"}"#).unwrap();
        assert!(r.acts());
        assert_eq!(r.search_type, SearchType::Count);
        assert_eq!(r.query_rewrite, "columns transactions table");
        assert!(!parse_route(r#"{"needs_second_search": false, "search_type": "none", "confidence": 1.2}"#).unwrap().acts());
        assert!(parse_route(r#"{"needs_second_search": true, "search_type": "everything"}"#).is_err(), "an unknown kind is an error");
        assert!(parse_route(r#"{"search_type": "count"}"#).is_err(), "a missing decision is an error");
        assert!(parse_route("not json").is_err());
        // Says to search but names no kind: does not act.
        assert!(!parse_route(r#"{"needs_second_search": true, "search_type": "none", "confidence": 0.5}"#).unwrap().acts());
    }

    #[test]
    fn every_kind_round_trips_and_the_instructions_name_them_all() {
        let text = router_instructions();
        for t in SearchType::ALL {
            assert_eq!(SearchType::from_key(t.key()), Some(t));
            assert!(text.contains(&format!("- {}:", t.key())), "{}", t.key());
        }
    }

    /// Captures the first retrieval held are not added twice, the budget
    /// bounds what is added, and an update reads oldest first.
    #[test]
    fn the_merge_adds_only_new_captures_within_budget() {
        let storage = Storage::in_memory_for_tests();
        let mut ids = Vec::new();
        for (i, text) in ["the dashboard api answers in 400 ms", "caching brought the dashboard api to 300 ms", "the dashboard api now averages 250 ms"].iter().enumerate() {
            if let crate::storage::EventWrite::Inserted(id) =
                storage.insert_event("Chat", None, Some("Chat"), "chat", text, &format!("h{i}"), text.len() as i64, 0, crate::retrieval::simhash(text), 1.0)
            {
                storage.backdate_event_for_tests(id, 1_700_000_000_000 + i as i64 * 86_400_000);
                ids.push(id);
            }
        }
        let hits = |which: &[i64]| -> Vec<MemoryHit> { storage.get_events_by_ids(which).into_iter().map(MemoryHit::Event).collect() };
        let first = hits(&[ids[2]]);
        // The search found them newest first, the held one among them.
        let found: Vec<MemoryHit> = [ids[2], ids[1], ids[0]].iter().flat_map(|id| hits(&[*id])).collect();
        let order = |v: &[MemoryHit]| -> Vec<i64> { v.iter().filter_map(|h| if let MemoryHit::Event(e) = h { Some(e.id) } else { None }).collect() };

        let update = Route { needs_second_search: true, search_type: SearchType::Update, confidence: 0.9, query_rewrite: "dashboard api".to_string() };
        let (combined, added) = merge(&update, &first, found.clone(), 1_000);
        assert_eq!(added, 2);
        assert_eq!(order(&combined), ids, "oldest first for an update, the held capture not repeated");

        let count = Route { search_type: SearchType::Count, ..update.clone() };
        let (combined, _) = merge(&count, &first, found.clone(), 1_000);
        assert_eq!(order(&combined), vec![ids[2], ids[1], ids[0]], "rank order kept for a count");

        assert_eq!(merge(&Route::none(), &first, found.clone(), 1_000).1, 0, "no route, nothing added");
        assert_eq!(merge(&update, &first, found, 5).1, 0, "a budget smaller than any capture adds nothing");
    }

    /// Both routers on one small case, live: that each reaches its model
    /// and returns a route. Costs a fraction of a cent.
    #[test]
    #[ignore]
    fn routers_answer_live() {
        if !crate::deliberation::is_available() {
            eprintln!("skipping: not signed in");
            return;
        }
        let question = "How many new columns did I want to add to the transactions table across my requests?";
        let evidence = "[1] Chat -- Chat on March 20, 2024\nUser: can we add a category column to the transactions table?";
        for router in [Box::new(ModelRouter) as Box<dyn Router>, Box::new(JevRouter)] {
            let started = std::time::Instant::now();
            let got = router.route(question, evidence);
            eprintln!("[route] {} in {} ms -> {:?}", router.name(), started.elapsed().as_millis(), got);
        }
    }
}
