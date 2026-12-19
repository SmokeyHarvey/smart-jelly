//! "Your words": Jelly learns how the reader says and spells things, and
//! every place speech becomes text uses it.
//!
//! Where it learns from:
//! * **What they type** (`daily`): names, products, jargon and non-English
//!   words that recur in their own messages.
//! * **What they say on calls** (`daily`): the same, from their side of
//!   meeting transcripts, plus words the transcript keeps getting wrong.
//! * **Memory** (`daily`): the people and things Jelly already knows.
//!
//! Code gathers candidates; a model decides which are real vocabulary and
//! what a mishearing meant. Nothing is learned from apps never read,
//! password fields or banking.
//!
//! Where it is used: the recogniser's key terms for meetings and Talk
//! (`terms_for`). Dictation, and with it the fixes it learned from and the
//! spoken shortcuts it typed, was removed (2026-11-25).

use crate::storage::{Storage, VocabRow};
use std::collections::{HashMap, HashSet};

/// The setting that switches learning off (the words already learned are
/// still used, and can still be added by hand).
pub const LEARN_KEY: &str = "vocab_learning";
const DAILY_KEY: &str = "vocab_daily_day";

pub fn learning_on(storage: &Storage) -> bool {
    storage.get_string_setting(LEARN_KEY, "on") != "off"
}

// ---- using it ----------------------------------------------------------------------------

/// The key terms for a recogniser, best first, at most `n`: what the reader
/// added or fixed, then what was seen in this app, then the most used.
/// `app` is the app (or site) the words are going into; empty for none.
pub fn terms_for(storage: &Storage, app: &str, n: usize) -> Vec<String> {
    rank_terms(&storage.vocab_rows(), app, n)
}

fn rank_terms(rows: &[VocabRow], app: &str, n: usize) -> Vec<String> {
    let app = app.trim().to_lowercase();
    let mut scored: Vec<(i64, &VocabRow)> = rows
        .iter()
        .filter(|r| r.state == "on" && (r.kind == "word" || r.kind == "sound"))
        .map(|r| {
            let base = match r.source.as_str() {
                "you" => 80,
                "corrected" => 70,
                "calls" => 25,
                "typed" => 20,
                _ => 10,
            };
            let here = if !app.is_empty() && r.apps.split(',').any(|a| a == app) { 30 } else { 0 };
            (base + here + r.count.min(20), r)
        })
        .collect();
    scored.sort_by(|a, b| b.0.cmp(&a.0).then(b.1.last_at.cmp(&a.1.last_at)));
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for (_, r) in scored {
        let t = r.text.trim();
        if t.split_whitespace().count() > 3 || t.chars().count() > 40 {
            continue;
        }
        if seen.insert(t.to_lowercase()) {
            out.push(t.to_string());
        }
        if out.len() >= n {
            break;
        }
    }
    out
}

/// Whether a term from elsewhere (memory, the screen) is one the reader
/// removed from their words, so no recogniser is biased toward it.
pub fn removed(storage: &Storage) -> HashSet<String> {
    storage.vocab_removed()
}

#[derive(Debug, Default)]
struct Item {
    kind: String,
    word: String,
    heard: String,
    source: String,
}

fn parse_items(raw: &str) -> Vec<Item> {
    let Some(v) = raw.find('{').and_then(|s| raw.rfind('}').map(|e| &raw[s..=e])).and_then(|j| serde_json::from_str::<serde_json::Value>(j).ok()) else {
        return Vec::new();
    };
    let s = |x: &serde_json::Value, k: &str| x.get(k).and_then(|v| v.as_str()).unwrap_or("").to_string();
    v.get("items")
        .and_then(|i| i.as_array())
        .into_iter()
        .flatten()
        .map(|x| Item { kind: s(x, "kind"), word: s(x, "word"), heard: s(x, "heard"), source: s(x, "source") })
        .collect()
}

// ---- learning from typing, calls and memory (once a day) ----------------------------------

/// Once a day, with the other background work: memory's names, and words
/// that recur in what they type and say.
pub fn daily(storage: &Storage) {
    let day = chrono::Local::now().format("%Y-%m-%d").to_string();
    if storage.get_string_setting(DAILY_KEY, "") == day {
        return;
    }
    storage.set_string_setting(DAILY_KEY, &day);
    let now = crate::jobs::now_ms() as i64;
    // Memory: the people and things Jelly knows, as words.
    for p in storage.list_people_you_know().into_iter().take(80) {
        storage.vocab_learn("word", p.display_name.trim(), "", "memory", "", "on", now);
    }
    for e in storage.list_world_entities().into_iter().filter(|e| e.kind != "preference" && e.kind != "person").take(60) {
        storage.vocab_learn("word", e.name.trim(), "", "memory", "", "on", now);
    }
    if !learning_on(storage) {
        return;
    }
    let since = now - 30 * 86_400_000;
    let typed: Vec<(String, String)> = storage
        .own_messages_since(since, 3000)
        .into_iter()
        .filter(|(_, app)| !crate::guard::never_read_app(app))
        .collect();
    let spoken: Vec<String> = storage
        .list_meeting_notes(40)
        .into_iter()
        .filter(|m| m.started_at >= since)
        .flat_map(|m| m.transcript.lines().filter_map(|l| l.strip_prefix("You: ").map(str::to_string)).collect::<Vec<_>>())
        .collect();
    let dict = common_words();
    let typed_c = candidates(typed.iter().map(|(t, a)| (t.as_str(), a.as_str())), &dict, 3);
    let spoken_c = candidates(spoken.iter().map(|t| (t.as_str(), "")), &dict, 2);
    let known: Vec<String> = storage.vocab_rows().into_iter().filter(|r| r.kind == "word").map(|r| r.text).take(150).collect();
    if typed_c.is_empty() && spoken_c.is_empty() {
        return;
    }
    let prompt = daily_prompt(&typed_c, &spoken_c, &known);
    let raw = match crate::openai::generate_json(DAILY_SYSTEM, &prompt, "vocab_daily") {
        Ok(r) => r,
        Err(e) => {
            log(&format!("[vocab] daily pass failed: {}", e.0));
            return;
        }
    };
    let apps: HashMap<String, String> = typed_c.iter().map(|c| (c.word.to_lowercase(), c.app.clone())).collect();
    let (mut words, mut sounds) = (0, 0);
    for item in parse_items(&raw) {
        match item.kind.as_str() {
            "word" => {
                let w = item.word.trim();
                let source = if item.source == "calls" { "calls" } else { "typed" };
                let app = apps.get(&w.to_lowercase()).cloned().unwrap_or_default();
                if !w.is_empty() && storage.vocab_learn("word", w, "", source, &app, "on", now) {
                    words += 1;
                }
            }
            "sound" => {
                let (w, h) = (item.word.trim(), item.heard.trim().to_lowercase());
                if !w.is_empty() && !h.is_empty() && storage.vocab_learn("sound", w, &h, "calls", "", "on", now) {
                    sounds += 1;
                }
            }
            _ => {}
        }
    }
    log(&format!("[vocab] daily: {words} new word(s), {sounds} sound-alike(s)"));
}

const DAILY_SYSTEM: &str = crate::named_prompt!("vocab.daily_system", "You keep a person's personal vocabulary for speech recognition: the words a recogniser needs to be told so it writes them right. You are given words that recur in what they TYPE (WORDS THEY TYPE) and in what they SAY on calls, their own side of the transcript (WORDS THEY SAY ON CALLS), with counts and an example, and words ALREADY KNOWN. Return:\n- \"word\": a real name, product, company, technical term, acronym or non-English word they use (Hinglish such as \"theek hai\" counts), spelt the way they write it. Skip typos, ordinary English, numbers, fragments and anything already known. `source` is \"typed\" or \"calls\".\n- \"sound\": a word in what they SAY that is clearly a recogniser's mishearing of a known or typed word (\"open loads\" for Open Loops, \"smart geely\" for Smart Jelly). `heard` is the wrong words, `word` the right ones. Only when the example makes it plain.\nBe strict: fewer, certain items beat many. Respond with JSON only: {\"items\": [{\"kind\": \"word\"|\"sound\", \"word\": \"...\", \"heard\": \"...\", \"source\": \"typed\"|\"calls\"}]}");

#[derive(Debug, Clone)]
struct Candidate {
    word: String,
    count: usize,
    example: String,
    app: String,
}

/// Ordinary English, from the Mac's own word list: what a recogniser
/// already knows needs no teaching.
fn common_words() -> HashSet<String> {
    std::fs::read_to_string("/usr/share/dict/words")
        .map(|s| s.lines().map(|l| l.trim().to_lowercase()).collect())
        .unwrap_or_default()
}

/// Tokens worth asking about: not ordinary English, or shaped like a name
/// (inner capitals, a dot inside, all capitals), seen at least `min` times.
fn candidates<'a>(texts: impl Iterator<Item = (&'a str, &'a str)>, dict: &HashSet<String>, min: usize) -> Vec<Candidate> {
    let mut by: HashMap<String, Candidate> = HashMap::new();
    for (text, app) in texts {
        if text.contains("://") && text.split_whitespace().count() < 3 {
            continue;
        }
        let mut seen_here = HashSet::new();
        for raw in text.split_whitespace() {
            let w = raw.trim_matches(|c: char| !c.is_alphanumeric() && c != '.' && c != '-' && c != '\'').trim_end_matches(['.', '-', '\'']);
            let n = w.chars().count();
            if !(3..=30).contains(&n) || w.contains('@') || w.contains("://") || w.chars().all(|c| c.is_ascii_digit() || c == '.' || c == '-') {
                continue;
            }
            let lower = w.to_lowercase();
            let shaped = w.chars().skip(1).any(|c| c.is_uppercase())
                || (w.contains('.') && w.chars().any(|c| c.is_alphabetic()))
                || (n >= 2 && w.chars().all(|c| c.is_uppercase() || c.is_ascii_digit()));
            let unknown = !dict.contains(&lower) && !dict.contains(lower.trim_end_matches('s'));
            if !(shaped || unknown) || !seen_here.insert(lower.clone()) {
                continue;
            }
            let e = by.entry(lower).or_insert_with(|| Candidate { word: w.to_string(), count: 0, example: text.chars().take(120).collect(), app: app.to_string() });
            e.count += 1;
        }
    }
    let mut out: Vec<Candidate> = by.into_values().filter(|c| c.count >= min).collect();
    out.sort_by(|a, b| b.count.cmp(&a.count));
    out.truncate(80);
    out
}

fn daily_prompt(typed: &[Candidate], spoken: &[Candidate], known: &[String]) -> String {
    let list = |c: &[Candidate]| c.iter().map(|c| format!("- {} ({}x): \u{201c}{}\u{201d}", c.word, c.count, c.example.replace('\n', " "))).collect::<Vec<_>>().join("\n");
    let mut p = String::new();
    if !typed.is_empty() {
        p.push_str(&format!("WORDS THEY TYPE:\n{}\n\n", list(typed)));
    }
    if !spoken.is_empty() {
        p.push_str(&format!("WORDS THEY SAY ON CALLS:\n{}\n\n", list(spoken)));
    }
    p.push_str(&format!("ALREADY KNOWN: {}", known.join(", ")));
    p
}

fn log(line: &str) {
    println!("{line}");
}

// ---- commands -----------------------------------------------------------------------------

#[derive(serde::Serialize)]
pub struct WordsView {
    pub learning: bool,
    pub rows: Vec<VocabRow>,
}

#[tauri::command(async)]
pub fn your_words(storage: tauri::State<Storage>) -> WordsView {
    WordsView { learning: learning_on(&storage), rows: storage.vocab_rows() }
}

/// The reader adds a word or a sound-alike by hand.
#[tauri::command(async)]
pub fn add_your_word(storage: tauri::State<Storage>, kind: String, text: String, heard: Option<String>) -> Result<WordsView, String> {
    let kind = match kind.as_str() {
        "word" | "sound" => kind,
        _ => return Err("Unknown kind.".into()),
    };
    let heard = heard.unwrap_or_default().trim().to_lowercase();
    if text.trim().is_empty() || (kind == "sound" && heard.is_empty()) {
        return Err("Say what to write, and for a sound-alike what is heard.".into());
    }
    let now = crate::jobs::now_ms() as i64;
    // Added by hand beats a removal: it was asked for.
    for r in storage.vocab_rows_all_for(&kind, &heard, text.trim()) {
        storage.vocab_set_state(&r, "on");
    }
    storage.vocab_learn(&kind, text.trim(), &heard, "you", "", "on", now);
    Ok(your_words(storage))
}

/// Removes a word (never learned again), or puts it back.
#[tauri::command(async)]
pub fn set_your_word(storage: tauri::State<Storage>, id: String, state: String) -> Result<WordsView, String> {
    if !matches!(state.as_str(), "on" | "off") {
        return Err("Unknown state.".into());
    }
    storage.vocab_set_state(&id, &state);
    Ok(your_words(storage))
}

#[tauri::command(async)]
pub fn set_words_learning(storage: tauri::State<Storage>, on: bool) -> WordsView {
    storage.set_string_setting(LEARN_KEY, if on { "on" } else { "off" });
    your_words(storage)
}

/// Every named prompt in this file, for the registry test.
#[cfg(test)]
pub(crate) fn named_prompts() -> Vec<String> {
    vec![DAILY_SYSTEM.to_string()]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(kind: &str, text: &str, heard: &str, source: &str, apps: &str, count: i64) -> VocabRow {
        VocabRow { id: text.into(), kind: kind.into(), text: text.into(), heard: heard.into(), source: source.into(), count, apps: apps.into(), state: "on".into(), created_at: 0, last_at: 0 }
    }

    #[test]
    fn terms_put_what_they_fixed_and_this_app_first() {
        let rows = vec![
            row("word", "Yannick Bergstrom", "", "memory", "", 1),
            row("word", "Northfield", "", "typed", "slack", 6),
            row("word", "Deepgram", "", "corrected", "", 2),
            row("word", "theek hai", "", "typed", "whatsapp", 9),
            row("sound", "Pranav", "pierce", "corrected", "", 2),
        ];
        let t = rank_terms(&rows, "WhatsApp", 3);
        assert_eq!(t[0], "Deepgram");
        assert_eq!(t[1], "Pranav");
        assert_eq!(t[2], "theek hai", "seen here beats seen elsewhere");
    }

    #[test]
    fn candidates_are_names_and_unknown_words_seen_often() {
        let dict: HashSet<String> = ["send", "the", "we", "use", "for", "notes", "today", "it", "to"].iter().map(|s| s.to_string()).collect();
        let texts = ["we use Deepgram for notes", "send it to Deepgram today", "Deepgram today", "the notes", "BEAM today", "BEAM notes", "BEAM it"];
        let c = candidates(texts.iter().map(|t| (*t, "Slack")), &dict, 3);
        let names: Vec<&str> = c.iter().map(|c| c.word.as_str()).collect();
        assert!(names.contains(&"Deepgram") && names.contains(&"BEAM"), "{names:?}");
        assert!(!names.contains(&"notes"), "ordinary words are not asked about");
    }

    #[test]
    fn model_items_are_read() {
        let items = parse_items("{\"items\": [{\"kind\": \"misheard\", \"word\": \"Pranav\", \"heard\": \"pierce\"}, {\"kind\": \"rewrite\"}]}");
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].word, "Pranav");
        assert!(parse_items("nope").is_empty());
    }
}
