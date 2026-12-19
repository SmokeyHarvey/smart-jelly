//! "Write like me" step 1: what Jelly writes for someone should read as
//! theirs, not as a model's.
//!
//! Style written down as rules ("short, casual, Hinglish") is told, not
//! shown, and a model given rules drifts back to its own voice. So every
//! message Jelly writes for someone goes through here:
//!
//! * **Shown, not told.** The writer gets the person's own sent messages,
//!   to this person first, then in this app (`examples`).
//! * **Several takes, measured.** A "sounds like you" score compares each
//!   take with their real messages (character patterns, length, casing,
//!   punctuation, emoji) and the closest one wins (`score`, `best`).
//! * **Never their words.** Phrases models reach for and this person never
//!   uses are kept out (`never_say`): a starter list, minus any they do use,
//!   plus what they cut out of Jelly's drafts.
//! * **Learned from their fixes.** Each draft is kept; when they send an
//!   edited version, a model reads draft against sent and keeps the lesson
//!   for next time with that person or app (`tick`). The pairs are also the
//!   training data for step 2 (a personal rewriter on the Mac).
//!
//! The score is measured, not judged: form only (the model decides what a
//! message means; code only compares how it looks).

use std::collections::HashMap;

use rusqlite::{params, Connection};
use serde::Serialize;

use crate::storage::Storage;

/// Where a message is going: the app, and the chat in it when known.
#[derive(Clone, Debug, Default)]
pub struct Target {
    pub app: String,
    /// The chat's title ("Rowan Harne", "Family"), as the conversation is stored.
    pub thread: String,
    /// Measured on their writing here only, never topped up with their
    /// chats: an email must not borrow how they text.
    pub only_here: bool,
    /// A long piece (an article, a post, an email written in full): shown
    /// and measured on their longer writing, never their short chats.
    pub long: bool,
}

impl Target {
    pub fn new(app: &str, thread: &str) -> Self {
        Target { app: app.trim().to_string(), thread: thread.trim().to_string(), only_here: false, long: false }
    }

    /// A long piece Jelly writes for them, measured against their own
    /// writing. `app`
    /// is where it goes ("X", "LinkedIn", "Gmail" with the person as
    /// `thread`), or "Notepad" when it goes nowhere in particular.
    pub fn piece(app: &str, thread: &str) -> Self {
        Target { long: true, ..Target::new(app, thread) }
    }

    /// The chat a window shows: its title when Jelly knows that chat, else
    /// the chat last opened in that app in the last few minutes (WhatsApp's
    /// window is titled "WhatsApp", whatever chat is open).
    pub fn seen(storage: &Storage, app: &str, title: &str) -> Self {
        if !title.trim().is_empty() && storage.known_thread(app, title.trim()).is_some() {
            return Target::new(app, title);
        }
        let since = crate::jobs::now_ms() - 15 * 60_000;
        let open: Option<String> = storage.with_conn(|c| {
            c.query_row(
                "SELECT title FROM conversations WHERE app_name = ?1 AND last_opened_at >= ?2 ORDER BY last_opened_at DESC LIMIT 1",
                params![app, since],
                |r| r.get(0),
            )
            .ok()
        });
        Target::new(app, open.as_deref().unwrap_or(""))
    }

    /// Their email: measured on mail they wrote, never their chats.
    pub fn email() -> Self {
        Target { app: "Gmail".into(), thread: "Gmail".into(), only_here: true, long: false }
    }
}

pub(crate) fn create_tables(conn: &Connection) {
    let _ = conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS voice_drafts (
             id         TEXT PRIMARY KEY,
             batch      TEXT NOT NULL,
             at         INTEGER NOT NULL,
             purpose    TEXT NOT NULL,
             app        TEXT NOT NULL,
             thread     TEXT NOT NULL DEFAULT '',
             text       TEXT NOT NULL,
             score      INTEGER NOT NULL DEFAULT 0,
             sent_text  TEXT,
             sent_score INTEGER,
             outcome    TEXT NOT NULL DEFAULT 'waiting'
         );
         CREATE INDEX IF NOT EXISTS voice_drafts_at ON voice_drafts (at);
         CREATE TABLE IF NOT EXISTS voice_lessons (
             id         TEXT PRIMARY KEY,
             kind       TEXT NOT NULL,
             text       TEXT NOT NULL,
             app        TEXT NOT NULL DEFAULT '',
             thread     TEXT NOT NULL DEFAULT '',
             count      INTEGER NOT NULL DEFAULT 1,
             state      TEXT NOT NULL DEFAULT 'on',
             created_at INTEGER NOT NULL,
             last_at    INTEGER NOT NULL
         );
         CREATE UNIQUE INDEX IF NOT EXISTS voice_lessons_key ON voice_lessons (kind, lower(text), lower(app), lower(thread));",
    );
    // Settings › Your writing: what Jelly wrote before it
    // was put in their voice, and what their edit taught.
    // A piece (`purpose = 'piece'`): what kind it is, its title, and the
    // Notepad note it was saved as, so an edit there can teach.
    for col in ["first_try TEXT", "first_score INTEGER", "learned TEXT NOT NULL DEFAULT '[]'", "kind TEXT", "title TEXT", "note_id TEXT"] {
        let _ = conn.execute(&format!("ALTER TABLE voice_drafts ADD COLUMN {col}"), []);
    }
}

const ON_KEY: &str = "your_voice_on";

/// "Write in my voice" (Settings › Your writing); on unless switched off.
pub fn on(storage: &Storage) -> bool {
    storage.get_int_setting(ON_KEY, 1) != 0
}

// ------------------------------------------------------------------ examples

/// Messages shorter than this say nothing about style ("ok", "👍").
const MIN_CHARS: usize = 12;
const MAX_CHARS: usize = 400;
/// Real messages shown to the writer.
const SHOWN: usize = 8;
/// Real messages the score is measured against.
const MEASURED_ON: usize = 300;

/// Their own sent messages, to this chat first, then in this app, newest
/// first, without repeats. `limit` caps the whole list.
pub fn examples(storage: &Storage, t: &Target, limit: usize) -> (Vec<String>, Vec<String>) {
    let thread: Vec<String> = if t.thread.is_empty() || t.app.is_empty() {
        Vec::new()
    } else {
        let mut v = storage.own_messages_in_thread(&t.app, &t.thread, limit);
        v.reverse();
        v
    };
    let site = crate::conversations::site_from_url_or_title(None, &t.thread);
    let mut app: Vec<String> = storage
        .own_writing_samples(&t.app, site, limit * 3)
        .into_iter()
        .filter(|m| !thread.contains(m))
        .collect();
    app.dedup();
    app.truncate(limit.saturating_sub(thread.len().min(limit / 2)));
    (thread, app)
}

/// What the score is measured against: this chat and app first, topped up
/// with everything they sent lately so a new chat still has a voice.
fn corpus(storage: &Storage, t: &Target) -> Vec<String> {
    if t.long {
        return long_corpus(storage, t);
    }
    let (mut v, app) = examples(storage, t, 60);
    v.extend(app);
    if v.len() < MEASURED_ON && !t.only_here {
        let since = crate::jobs::now_ms() - 120 * 86_400_000;
        for (m, a) in storage.own_messages_since(since, 2000) {
            if v.len() >= MEASURED_ON {
                break;
            }
            let n = m.chars().count();
            if (MIN_CHARS..=MAX_CHARS).contains(&n) && !crate::guard::never_read_app(&a) && !v.contains(&m) {
                v.push(m);
            }
        }
    }
    v
}

// ------------------------------------------------------------------ long writing

/// A message this long says how they write at length: an email, a post, a
/// long message. Their "ok bhai" says nothing about how they write an article.
const LONG_MIN: usize = 120;
const LONG_MAX: usize = 4000;
/// Their own pieces shown to the writer of a long piece, each cut to this.
const SHOWN_LONG: usize = 8;
const SHOWN_LONG_CHARS: usize = 600;

/// Their own longer writing, newest first, each with where it came from
/// ("post on X", "email", "message"): where the piece goes first (their
/// posts there, their mail to this person), then their posts, mail and
/// long messages anywhere. Never a protected app.
fn long_writing(storage: &Storage, t: &Target, limit: usize) -> Vec<(String, String)> {
    let platform = match t.app.to_lowercase().as_str() {
        "x" | "twitter" => Some("x"),
        "linkedin" => Some("linkedin"),
        _ => None,
    };
    let mail = matches!(t.app.to_lowercase().as_str(), "gmail" | "outlook" | "email" | "mail");
    let (posts, msgs): (Vec<(String, String)>, Vec<(String, String, Option<String>, String)>) = storage.with_conn(|c| {
        let posts = c
            .prepare(
                "SELECT platform, text FROM social_posts WHERE is_mine = 1 AND replying_to IS NULL AND length(text) >= 60
                 ORDER BY COALESCE(posted_at, first_seen_at) DESC LIMIT 200",
            )
            .and_then(|mut st| st.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).map(|r| r.filter_map(Result::ok).collect()))
            .unwrap_or_default();
        let msgs = c
            .prepare(
                "SELECT m.text, c.app_name, c.url, COALESCE(c.title, '') FROM messages m JOIN conversations c ON c.id = m.conversation_id
                 WHERE m.direction = 'outgoing' AND length(m.text) BETWEEN ?1 AND ?2 ORDER BY m.ts_utc DESC LIMIT 400",
            )
            .and_then(|mut st| {
                st.query_map(params![LONG_MIN as i64, LONG_MAX as i64], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))).map(|r| r.filter_map(Result::ok).collect())
            })
            .unwrap_or_default();
        (posts, msgs)
    });
    let post_label = |p: &str| if p == "linkedin" { "post on LinkedIn" } else { "post on X" };
    let mut here: Vec<(String, String)> = Vec::new();
    let mut rest: Vec<(String, String)> = Vec::new();
    for (p, text) in posts {
        let item = (post_label(&p).to_string(), text);
        if platform == Some(p.as_str()) { here.push(item) } else { rest.push(item) }
    }
    let mut to_them: Vec<(String, String)> = Vec::new();
    for (text, app, url, title) in msgs {
        if crate::guard::never_read_app(&app) {
            continue;
        }
        let site = crate::conversations::site_from_url_or_title(url.as_deref(), &title).unwrap_or(app.as_str()).to_string();
        let is_mail = matches!(site.as_str(), "Gmail" | "Outlook" | "Mail");
        let item = (if is_mail { "email" } else { "message" }.to_string(), text);
        if mail && is_mail && !t.thread.is_empty() && title.to_lowercase().contains(&t.thread.to_lowercase()) {
            to_them.push(item);
        } else if (mail && is_mail) || (!mail && platform.is_none() && site.eq_ignore_ascii_case(&t.app)) {
            here.push(item);
        } else {
            rest.push(item);
        }
    }
    let mut out = to_them;
    out.extend(here);
    if !t.only_here {
        out.extend(rest);
    }
    let mut seen: Vec<String> = Vec::new();
    out.retain(|(_, x)| {
        let k = x.trim().to_lowercase();
        let fresh = !seen.contains(&k);
        seen.push(k);
        fresh
    });
    out.truncate(limit);
    out
}

/// A long text as the parts a style is measured on: its lines and
/// paragraphs, without stage directions ("[Screen: the Notepad]") or the
/// marks a list or heading starts with.
fn paragraphs(text: &str) -> Vec<String> {
    text.lines()
        .map(|l| l.trim().trim_start_matches(['#', '-', '*', '•', '>']).trim())
        .filter(|l| l.chars().count() >= MIN_CHARS && !(l.starts_with('[') && l.ends_with(']')))
        .map(str::to_string)
        .collect()
}

/// What a long piece is measured against: the paragraphs of their own
/// longer writing.
fn long_corpus(storage: &Storage, t: &Target) -> Vec<String> {
    long_corpus_of(storage, t).0
}

/// The paragraphs, and how many of their pieces they came from.
fn long_corpus_of(storage: &Storage, t: &Target) -> (Vec<String>, usize) {
    let mut v: Vec<String> = Vec::new();
    let mut pieces = 0;
    for (_, text) in long_writing(storage, t, 120) {
        let parts = paragraphs(&text);
        if parts.is_empty() {
            continue;
        }
        pieces += 1;
        for p in parts {
            if v.len() >= MEASURED_ON {
                return (v, pieces);
            }
            v.push(p);
        }
    }
    (v, pieces)
}

/// Whether Jelly has enough of their longer writing to write a piece the
/// way they write and to measure it. False while "Write in my voice" is off.
pub fn knows_long_writing(storage: &Storage) -> bool {
    on(storage) && long_corpus(storage, &Target::piece("Notepad", "")).len() >= 5
}

// ------------------------------------------------------------------ score

/// How someone writes, measured on their own messages.
#[derive(Clone, Debug, Default)]
pub struct Profile {
    grams: HashMap<String, f32>,
    norm: f32,
    /// Mean and spread of each form feature (`features`).
    means: Vec<f32>,
    spreads: Vec<f32>,
    /// What one of their own messages scores against the rest: 100%.
    own: f32,
    pub messages: usize,
}

fn grams(text: &str) -> HashMap<String, f32> {
    let flat: Vec<char> = format!(" {} ", text.split_whitespace().collect::<Vec<_>>().join(" ")).chars().collect();
    let mut out = HashMap::new();
    for w in flat.windows(3) {
        *out.entry(w.iter().collect::<String>()).or_insert(0.0) += 1.0;
    }
    out
}

fn is_emoji(c: char) -> bool {
    matches!(c as u32, 0x1F300..=0x1FAFF | 0x2600..=0x27BF | 0x1F1E6..=0x1F1FF)
}

/// The form of one message: how long, how it starts and ends, how much it
/// punctuates, whether it uses emoji, capitals and apostrophes, how many
/// lines. Nothing about what it says.
fn features(text: &str) -> Vec<f32> {
    let t = text.trim();
    let words: Vec<&str> = t.split_whitespace().collect();
    let n = words.len().max(1) as f32;
    let first = t.chars().find(|c| c.is_alphabetic());
    let last = t.chars().rev().find(|c| !c.is_whitespace() && !is_emoji(*c));
    let count = |f: &dyn Fn(char) -> bool| t.chars().filter(|c| f(*c)).count() as f32;
    let letters = count(&|c| c.is_alphabetic()).max(1.0);
    vec![
        (n + 1.0).ln(),
        first.is_some_and(|c| c.is_lowercase()) as i32 as f32,
        last.is_some_and(|c| matches!(c, '.' | '!' | '?')) as i32 as f32,
        count(&|c| c == '!') / n,
        count(&|c| c == '?') / n,
        count(&|c| c == ',') / n,
        count(&is_emoji) / n,
        count(&|c| c.is_uppercase()) / letters,
        count(&|c| c == '\'' || c == '’') / n,
        t.lines().filter(|l| !l.trim().is_empty()).count() as f32,
        words.iter().map(|w| w.chars().count()).sum::<usize>() as f32 / n,
    ]
}

fn cosine(a: &HashMap<String, f32>, b: &HashMap<String, f32>, b_norm: f32) -> f32 {
    let a_norm = a.values().map(|v| v * v).sum::<f32>().sqrt();
    if a_norm == 0.0 || b_norm == 0.0 {
        return 0.0;
    }
    a.iter().map(|(k, v)| v * b.get(k).copied().unwrap_or(0.0)).sum::<f32>() / (a_norm * b_norm)
}

fn closeness(f: &[f32], means: &[f32], spreads: &[f32]) -> f32 {
    if means.is_empty() {
        return 0.0;
    }
    let z: f32 = f.iter().zip(means).zip(spreads).map(|((x, m), s)| ((x - m).abs() / s).min(4.0)).sum::<f32>() / f.len() as f32;
    (-z / 1.5).exp()
}

impl Profile {
    pub fn from_messages(msgs: &[String]) -> Profile {
        if msgs.is_empty() {
            return Profile::default();
        }
        let mut g: HashMap<String, f32> = HashMap::new();
        for m in msgs {
            for (k, v) in grams(m) {
                *g.entry(k).or_insert(0.0) += v;
            }
        }
        let norm = g.values().map(|v| v * v).sum::<f32>().sqrt();
        let fs: Vec<Vec<f32>> = msgs.iter().map(|m| features(m)).collect();
        let k = fs[0].len();
        let means: Vec<f32> = (0..k).map(|i| fs.iter().map(|f| f[i]).sum::<f32>() / fs.len() as f32).collect();
        // A floor on the spread: one person who never uses "!" must not make
        // a single "!" count as four spreads away.
        let floors = [0.35, 0.25, 0.25, 0.05, 0.05, 0.05, 0.05, 0.05, 0.05, 0.5, 0.6];
        let spreads: Vec<f32> = (0..k)
            .map(|i| {
                let var = fs.iter().map(|f| (f[i] - means[i]).powi(2)).sum::<f32>() / fs.len() as f32;
                var.sqrt().max(floors[i.min(floors.len() - 1)])
            })
            .collect();
        let mut p = Profile { grams: g, norm, means, spreads, own: 1.0, messages: msgs.len() };
        // Their own messages, measured the same way: what "sounds like them"
        // scores. A held-out tenth, so a message is not compared with itself.
        let held: Vec<&String> = msgs.iter().step_by(10).take(30).collect();
        if msgs.len() >= 10 && !held.is_empty() {
            let rest: Vec<String> = msgs.iter().enumerate().filter(|(i, _)| i % 10 != 0).map(|(_, m)| m.clone()).collect();
            let without = Profile::from_messages_raw(&rest, &p);
            p.own = (held.iter().map(|m| without.raw(m)).sum::<f32>() / held.len() as f32).max(0.05);
        } else {
            p.own = (msgs.iter().map(|m| p.raw(m)).sum::<f32>() / msgs.len() as f32).max(0.05);
        }
        p
    }

    /// The same profile's grams over fewer messages, keeping its spreads.
    fn from_messages_raw(msgs: &[String], like: &Profile) -> Profile {
        let mut g: HashMap<String, f32> = HashMap::new();
        for m in msgs {
            for (k, v) in grams(m) {
                *g.entry(k).or_insert(0.0) += v;
            }
        }
        let norm = g.values().map(|v| v * v).sum::<f32>().sqrt();
        Profile { grams: g, norm, means: like.means.clone(), spreads: like.spreads.clone(), own: 1.0, messages: msgs.len() }
    }

    fn raw(&self, text: &str) -> f32 {
        0.5 * cosine(&grams(text), &self.grams, self.norm) + 0.5 * closeness(&features(text), &self.means, &self.spreads)
    }

    /// 0-100: how much this reads like their own messages, where a typical
    /// message of theirs is 100. None with too little of their writing.
    pub fn score(&self, text: &str, avoid: &[String]) -> Option<u8> {
        if self.messages < 5 || text.trim().is_empty() {
            return None;
        }
        let hits = slop_hits(text, avoid).len() as f32;
        let s = (self.raw(text) / self.own).min(1.0) * (1.0 - 0.2 * hits).max(0.0);
        Some((s * 100.0).round() as u8)
    }

    /// A long piece, measured paragraph by paragraph against paragraphs of
    /// theirs (an article is never as short as an email paragraph, so the
    /// whole would always score low on length), weighted by length.
    ///
    /// Never for a piece too short to say anything about a voice
    /// (`too_short_to_measure`): each paragraph is capped at 100, so two or
    /// three short lines could score a perfect 100 (a 60-word apology
    /// once "sounds 100% like you").
    pub fn score_long(&self, text: &str, avoid: &[String]) -> Option<u8> {
        let parts = paragraphs(text);
        if self.messages < 5 || parts.is_empty() || too_short_to_measure(text) {
            return None;
        }
        let (sum, weight) = parts.iter().fold((0.0f32, 0.0f32), |(s, w), p| {
            let n = p.chars().count() as f32;
            (s + (self.raw(p) / self.own).min(1.0) * n, w + n)
        });
        let hits = slop_hits(text, avoid).len() as f32;
        let s = (sum / weight.max(1.0)) * (1.0 - 0.2 * hits).max(0.0);
        Some((s * 100.0).round() as u8)
    }
}

/// The least a piece needs before "sounds like you" means anything.
const MEASURED_MIN_WORDS: usize = 150;
const MEASURED_MIN_PARAGRAPHS: usize = 3;

/// A piece under 150 words or with fewer than three paragraphs is not
/// scored, and nothing claims it matched their writing.
pub fn too_short_to_measure(text: &str) -> bool {
    text.split_whitespace().count() < MEASURED_MIN_WORDS || paragraphs(text).len() < MEASURED_MIN_PARAGRAPHS
}

/// How much `text` sounds like them where it is going, 0-100. None while
/// "Write in my voice" is off or with too little of their writing.
pub fn measure(storage: &Storage, t: &Target, text: &str) -> Option<u8> {
    if !on(storage) {
        return None;
    }
    let measured = corpus(storage, t);
    let profile = Profile::from_messages(&measured);
    let avoid = never_say(storage, t, &measured);
    if t.long { profile.score_long(text, &avoid) } else { profile.score(text, &avoid) }
}

// ------------------------------------------------------------------ never say

/// Phrases models reach for in messages. A starting point only: any the
/// person uses themselves are dropped (`never_say`), and what they cut from
/// Jelly's drafts is added.
const STARTER: &[&str] = &[
    "I hope this message finds you well",
    "I hope this finds you well",
    "hope you're doing well",
    "hope you are doing well",
    "I hope you're having a great",
    "just wanted to check in",
    "just wanted to follow up",
    "just following up",
    "I wanted to reach out",
    "thanks for reaching out",
    "thank you for reaching out",
    "circle back",
    "touch base",
    "I'd be happy to",
    "I would be happy to",
    "happy to help",
    "feel free to",
    "please don't hesitate",
    "don't hesitate to reach out",
    "let me know if you have any questions",
    "let me know if you need anything",
    "looking forward to hearing from you",
    "looking forward to it",
    "at your earliest convenience",
    "I appreciate your patience",
    "thanks for your patience",
    "I understand your concern",
    "great question",
    "absolutely!",
    "rest assured",
    "kindly",
    "delve",
    "seamless",
    "seamlessly",
    "leverage",
    "game-changer",
    "game changer",
    "elevate",
    "in today's fast-paced",
    "I trust this",
    "as per our conversation",
    "best regards",
    "warm regards",
    "quick update:",
    "it's worth noting",
];

fn lower_words(s: &str) -> String {
    s.to_lowercase().replace('’', "'")
}

/// The avoided phrases in `text`.
pub fn slop_hits(text: &str, avoid: &[String]) -> Vec<String> {
    let t = lower_words(text);
    avoid.iter().filter(|p| t.contains(&lower_words(p))).cloned().collect()
}

/// The phrases to keep out of this person's messages here: the starter
/// list minus any they use themselves, plus what they cut from Jelly's
/// drafts (anywhere, or in this app or chat).
pub fn never_say(storage: &Storage, t: &Target, their_messages: &[String]) -> Vec<String> {
    let theirs = lower_words(&their_messages.join("\n"));
    let allowed: Vec<String> = lessons(storage, &Target::default(), "allow", 200).iter().map(|a| lower_words(a)).collect();
    let mut out: Vec<String> = STARTER
        .iter()
        .filter(|p| theirs.matches(&lower_words(p)).count() < 2 && !allowed.contains(&lower_words(p)))
        .map(|p| p.to_string())
        .collect();
    for l in lessons(storage, t, "avoid", 40) {
        if !out.iter().any(|o| o.eq_ignore_ascii_case(&l)) {
            out.push(l);
        }
    }
    out
}

// ------------------------------------------------------------------ lessons

/// What they taught Jelly by fixing its drafts, for this chat, this app or
/// everywhere: the most confirmed and most recent first.
pub fn lessons(storage: &Storage, t: &Target, kind: &str, limit: usize) -> Vec<String> {
    storage.with_conn(|c| {
        c.prepare(
            "SELECT text FROM voice_lessons WHERE kind = ?1 AND state = 'on'
               AND (app = '' OR lower(app) = lower(?2))
               AND (thread = '' OR lower(thread) = lower(?3))
             ORDER BY (thread != '') DESC, count DESC, last_at DESC LIMIT ?4",
        )
        .and_then(|mut st| {
            st.query_map(params![kind, t.app, t.thread, limit as i64], |r| r.get::<_, String>(0)).map(|r| r.filter_map(Result::ok).collect())
        })
        .unwrap_or_default()
    })
}

fn learn(c: &Connection, kind: &str, text: &str, app: &str, thread: &str, now: i64) {
    let text = text.trim();
    if text.is_empty() || text.chars().count() > 200 {
        return;
    }
    let updated = c
        .execute(
            "UPDATE voice_lessons SET count = count + 1, last_at = ?5
             WHERE kind = ?1 AND lower(text) = lower(?2) AND lower(app) = lower(?3) AND lower(thread) = lower(?4) AND state = 'on'",
            params![kind, text, app, thread, now],
        )
        .unwrap_or(0);
    if updated == 0 {
        let _ = c.execute(
            "INSERT OR IGNORE INTO voice_lessons (id, kind, text, app, thread, count, state, created_at, last_at)
             VALUES (?1, ?2, ?3, ?4, ?5, 1, 'on', ?6, ?6)",
            params![uuid::Uuid::new_v4().to_string(), kind, text, app, thread, now],
        );
    }
}

// ------------------------------------------------------------------ the block

/// Everything the writer needs to sound like them here, for a prompt.
/// Empty when Jelly has none of their writing yet.
pub fn block(storage: &Storage, t: &Target) -> String {
    if !on(storage) {
        return String::new();
    }
    if t.long {
        return long_block(storage, t);
    }
    let (thread, app) = examples(storage, t, SHOWN);
    let measured = corpus(storage, t);
    let avoid = never_say(storage, t, &measured);
    let rules = lessons(storage, t, "rule", 6);
    let mut out = String::new();
    if !thread.is_empty() || !app.is_empty() {
        out.push_str("HOW THEY WRITE. Write the way these real messages of theirs are written: their length, language and script, casing, punctuation, emoji, how they open and close. Take the manner only, never their content or whole sentences.\n");
        if !thread.is_empty() {
            out.push_str(&format!("Their own messages in this chat ({}{}):\n", t.app, if t.thread.is_empty() { String::new() } else { format!(", \"{}\"", t.thread) }));
            for m in &thread {
                out.push_str(&format!("- {}\n", m.replace('\n', " / ")));
            }
        }
        if !app.is_empty() {
            out.push_str(&format!("Their messages elsewhere in {}:\n", if t.app.is_empty() { "their chats" } else { &t.app }));
            for m in &app {
                out.push_str(&format!("- {}\n", m.replace('\n', " / ")));
            }
        }
    }
    if !rules.is_empty() {
        out.push_str("WHAT THEY CHANGED IN JELLY'S EARLIER DRAFTS (do it their way):\n");
        for r in &rules {
            out.push_str(&format!("- {r}\n"));
        }
    }
    out.push_str(&format!(
        "NEVER WRITE THESE, they do not talk like this: {}.\n",
        avoid.iter().map(|a| format!("\"{a}\"")).collect::<Vec<_>>().join(", ")
    ));
    out
}

/// What they taught Jelly by editing its pieces there. Never the rules
/// learned from chats everywhere ("lowercase, no full stop") which would
/// wreck an article.
fn piece_lessons(storage: &Storage, t: &Target, limit: usize) -> Vec<String> {
    storage.with_conn(|c| {
        c.prepare(
            "SELECT text FROM voice_lessons WHERE kind = 'rule' AND state = 'on' AND app != '' AND lower(app) = lower(?1)
               AND (thread = '' OR lower(thread) = lower(?2))
             ORDER BY (thread != '') DESC, count DESC, last_at DESC LIMIT ?3",
        )
        .and_then(|mut st| st.query_map(params![t.app, t.thread, limit as i64], |r| r.get::<_, String>(0)).map(|r| r.filter_map(Result::ok).collect()))
        .unwrap_or_default()
    })
}

/// The block for a long piece: their own longer writing, grouped by where
/// it came from, so a post reads like their posts and an email like their
/// mail. Says so plainly when Jelly has none yet, so the piece is written
/// in a general style and nobody claims it is in their voice.
fn long_block(storage: &Storage, t: &Target) -> String {
    let theirs = long_writing(storage, t, SHOWN_LONG);
    let measured = long_corpus(storage, t);
    let avoid = never_say(storage, t, &measured);
    let rules = piece_lessons(storage, t, 6);
    let mut out = String::new();
    if measured.len() >= 5 && !theirs.is_empty() {
        out.push_str("HOW THEY WRITE. Write the piece the way these real pieces of their own writing are written: their sentence length, language and script, casing, punctuation, how plainly they put things, how they open and close. Take the manner only, never their content or whole sentences. If the piece goes to one of these places, write the way they write there.\n");
        let mut labels: Vec<&str> = Vec::new();
        for (l, _) in &theirs {
            if !labels.contains(&l.as_str()) {
                labels.push(l);
            }
        }
        for label in labels {
            let heading = match label {
                "email" => "Their emails",
                "post on X" => "Their posts on X",
                "post on LinkedIn" => "Their posts on LinkedIn",
                _ => "Their longer messages",
            };
            out.push_str(&format!("{heading}:\n"));
            for (_, x) in theirs.iter().filter(|(l, _)| l == label) {
                let shown: String = x.chars().take(SHOWN_LONG_CHARS).collect();
                out.push_str(&format!("- {}\n", shown.trim().replace('\n', " / ")));
            }
        }
    } else {
        out.push_str("THEIR OWN WRITING: Jelly has not seen enough of their longer writing yet. Write in a plain, general style and do not imitate anyone.\n");
    }
    if !rules.is_empty() {
        out.push_str("WHAT THEY CHANGED IN JELLY'S EARLIER PIECES (do it their way):\n");
        for r in &rules {
            out.push_str(&format!("- {r}\n"));
        }
    }
    out.push_str(&format!(
        "NEVER WRITE THESE, they do not write like this: {}.\n",
        avoid.iter().map(|a| format!("\"{a}\"")).collect::<Vec<_>>().join(", ")
    ));
    out
}

/// Several takes of one message, ranked by how much they sound like them.
#[derive(Clone, Debug, Serialize)]
pub struct Ranked {
    pub text: String,
    pub score: Option<u8>,
}

/// Ranks takes, best first. Takes with the same score keep their order.
pub fn rank(storage: &Storage, t: &Target, takes: &[String]) -> Vec<Ranked> {
    if !on(storage) {
        return takes.iter().map(|x| Ranked { text: x.clone(), score: None }).collect();
    }
    let measured = corpus(storage, t);
    let profile = Profile::from_messages(&measured);
    let avoid = never_say(storage, t, &measured);
    let mut out: Vec<Ranked> = takes.iter().map(|x| Ranked { text: x.clone(), score: profile.score(x, &avoid) }).collect();
    out.sort_by(|a, b| b.score.unwrap_or(0).cmp(&a.score.unwrap_or(0)));
    println!(
        "[voice] {} take(s) for {}, measured on {} of their messages: {}",
        out.len(),
        t.app,
        profile.messages,
        out.iter().map(|r| r.score.map(|s| format!("{s}%")).unwrap_or("?".into())).collect::<Vec<_>>().join(", ")
    );
    out
}

// ------------------------------------------------------------------ rewrite

const REWRITE_SYSTEM: &str = crate::named_prompt!("your_voice.rewrite_system", "You rewrite a message (a chat or an email) that Jelly, an assistant, is about to type for the person you are writing as, so that it reads as if they typed it themselves.\n\nYou are given what they asked for (WHAT THEY ASKED FOR), the message Jelly wrote (THE MESSAGE JELLY WROTE), and real messages they sent before.\n- Keep every fact, name, date, time, number, link and @mention of Jelly's message exactly. Add nothing new, drop nothing they asked to say.\n- Write it the way their real messages are written: the same language and script with this person (Hinglish stays Hinglish in Latin letters), their usual length, their casing, their punctuation, their emoji or none, how they open and close or that they do not.\n- No greeting, sign-off, apology, thanks or filler their messages do not use.\n- If they said the exact words to type (dictated them), return those words unchanged and set verbatim true.\n\nReturn JSON only: {\"verbatim\": false, \"takes\": [\"<take 1>\", \"<take 2>\", \"<take 3>\"]}, three different takes of the same message.");

fn rewrite_prompt(asked: &str, text: &str, voice: &str) -> String {
    format!("WHAT THEY ASKED FOR:\n{asked}\n\nTHE MESSAGE JELLY WROTE:\n{text}\n\n{voice}")
}

fn json_in(raw: &str) -> Option<serde_json::Value> {
    let start = raw.find('{')?;
    let end = raw.rfind('}')?;
    serde_json::from_str(raw.get(start..=end)?).ok()
}

fn parse_takes(raw: &str) -> Option<(bool, Vec<String>)> {
    let v = json_in(raw)?;
    let verbatim = v.get("verbatim").and_then(|b| b.as_bool()).unwrap_or(false);
    let takes = v
        .get("takes")?
        .as_array()?
        .iter()
        .filter_map(|t| t.as_str())
        .map(|t| t.trim().to_string())
        .filter(|t| !t.is_empty())
        .take(4)
        .collect();
    Some((verbatim, takes))
}

/// The tokens a take must keep: @mentions, links, numbers. Checked in code
/// so a rewrite never changes a time or drops a tag.
fn kept(original: &str) -> Vec<String> {
    original
        .split_whitespace()
        .map(|w| w.trim_matches(|c: char| matches!(c, '.' | ',' | '!' | '?' | ')' | '(' | '"' | ';')))
        .filter(|w| w.starts_with('@') || w.starts_with("http") || w.chars().any(|c| c.is_ascii_digit()))
        .map(str::to_lowercase)
        .collect()
}

fn keeps_all(take: &str, must: &[String]) -> bool {
    let t = take.to_lowercase();
    must.iter().all(|m| t.contains(m.as_str()))
}

/// What Talk is about to type, in their voice: three takes beside Jelly's
/// own, the one that sounds most like them wins. Jelly's own text comes
/// back when they dictated it, when Jelly has too little of their writing,
/// or when the call fails. (text, score of Jelly's, score of the pick).
pub fn in_their_voice(storage: &Storage, t: &Target, asked: &str, text: &str) -> (String, Option<u8>, Option<u8>) {
    if !on(storage) {
        return (text.to_string(), None, None);
    }
    let measured = corpus(storage, t);
    let profile = Profile::from_messages(&measured);
    let avoid = never_say(storage, t, &measured);
    let before = profile.score(text, &avoid);
    if profile.messages < 5 {
        return (text.to_string(), before, before);
    }
    let started = std::time::Instant::now();
    let raw = match crate::openai::generate_json(&format!("{REWRITE_SYSTEM}\n\n{}", crate::deliberation::NO_DASHES), &rewrite_prompt(asked, text, &block(storage, t)), "voice_rewrite") {
        Ok(r) => r,
        Err(e) => {
            println!("[voice] rewrite failed: {}", e.0.chars().take(160).collect::<String>());
            return (text.to_string(), before, before);
        }
    };
    let Some((verbatim, takes)) = parse_takes(&raw) else { return (text.to_string(), before, before) };
    if verbatim {
        println!("[voice] dictated, typed as said");
        return (text.to_string(), before, before);
    }
    let must = kept(text);
    let mut best = (text.to_string(), before);
    for take in takes.into_iter().filter(|x| keeps_all(x, &must)) {
        let s = profile.score(&take, &avoid);
        if s.unwrap_or(0) > best.1.unwrap_or(0) {
            best = (take, s);
        }
    }
    println!(
        "[voice] {} ms, {} on {} of their messages: sounds like them {}% -> {}%",
        started.elapsed().as_millis(),
        t.app,
        profile.messages,
        before.map(|s| s.to_string()).unwrap_or("?".into()),
        best.1.map(|s| s.to_string()).unwrap_or("?".into())
    );
    (best.0, before, best.1)
}

// ------------------------------------------------------------------ drafts kept

/// Keeps what Jelly wrote for them, so their edit can teach it. `takes`
/// are the drafts offered together (a reply card's one to three).
/// `first` is what Jelly wrote before it was put in their voice, with its
/// score; kept only when the typed text differs from it.
pub fn record(storage: &Storage, purpose: &str, t: &Target, takes: &[Ranked], first: Option<(&str, Option<u8>)>) -> Option<String> {
    if t.app.is_empty() || takes.is_empty() || !on(storage) {
        return None;
    }
    let first = first.filter(|(f, _)| takes.first().is_some_and(|d| d.text.trim() != f.trim()));
    let batch = uuid::Uuid::new_v4().to_string();
    let now = crate::jobs::now_ms();
    storage.with_conn(|c| {
        for d in takes {
            let _ = c.execute(
                "INSERT INTO voice_drafts (id, batch, at, purpose, app, thread, text, score, first_try, first_score) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
                params![
                    uuid::Uuid::new_v4().to_string(),
                    batch,
                    now,
                    purpose,
                    t.app,
                    t.thread,
                    d.text,
                    d.score.unwrap_or(0) as i64,
                    first.map(|f| f.0),
                    first.and_then(|f| f.1).map(|x| x as i64)
                ],
            );
        }
    });
    Some(batch)
}

/// Keeps a long piece Jelly wrote (`purpose = 'piece'`), with what kind it
/// is, its title and the Notepad note it was saved as: Settings › Your
/// writing lists it, and their edit of the note teaches the next one.
pub fn record_piece(storage: &Storage, t: &Target, kind: &str, title: &str, text: &str, score: Option<u8>, note_id: &str) -> Option<String> {
    // A retry folded into the note already written (`insert_jelly_note`)
    // is the same piece, kept once.
    let known: bool = storage.with_conn(|c| c.query_row("SELECT 1 FROM voice_drafts WHERE note_id = ?1", params![note_id], |_| Ok(true)).unwrap_or(false));
    if known {
        return None;
    }
    let batch = record(storage, "piece", t, &[Ranked { text: text.to_string(), score }], None)?;
    storage.with_conn(|c| {
        let _ = c.execute("UPDATE voice_drafts SET kind = ?2, title = ?3, note_id = ?4 WHERE batch = ?1", params![batch, kind, title, note_id]);
    });
    Some(batch)
}

/// A batch of drafts waiting to be compared with what was sent.
struct Waiting {
    batch: String,
    at: i64,
    app: String,
    thread: String,
    drafts: Vec<(String, String)>,
}

const LESSON_SYSTEM: &str = crate::named_prompt!("your_voice.lesson_system", "Jelly, an assistant, drafted a message for someone (JELLY'S DRAFTS). Then they sent a message of their own (WHAT THEY SENT AFTERWARDS). Each has an id. You compare the two to learn how they write.\n\nFirst decide which sent message, if any, is their version of one of the drafts: the same thing said, kept as it was or edited. A sent message about something else is not.\nIf one is, write what their edit teaches about HOW they write, as short rules Jelly can follow next time, e.g. \"No greeting\", \"Lowercase, no full stop at the end\", \"Hinglish with this friend\", \"Shorter: one line\". Only rules the edit actually shows; none when they sent it as drafted. Say whether each rule is for this chat only, this app, or everywhere. Also list exact phrases of the draft they cut out because they would not say them (not content they dropped, words they would not use).\n\nReturn JSON only: {\"draft\": \"<id of the draft they sent, or empty>\", \"sent\": \"<id of the sent message, or empty>\", \"rules\": [{\"rule\": \"...\", \"scope\": \"chat\" | \"app\" | \"everywhere\"}], \"cut\": [\"<phrase>\"]}");

fn lesson_prompt(w: &Waiting, sent: &[(i64, String)]) -> String {
    let mut p = format!("App: {}{}\n\nJELLY'S DRAFTS:\n", w.app, if w.thread.is_empty() { String::new() } else { format!(", chat \"{}\"", w.thread) });
    for (id, text) in &w.drafts {
        p.push_str(&format!("[{id}] {text}\n"));
    }
    p.push_str("\nWHAT THEY SENT AFTERWARDS:\n");
    for (id, text) in sent {
        p.push_str(&format!("[S{id}] {text}\n"));
    }
    p
}

#[derive(Debug, Default, PartialEq)]
struct Lesson {
    draft: String,
    sent: Option<i64>,
    rules: Vec<(String, String)>,
    cut: Vec<String>,
}

fn parse_lesson(raw: &str) -> Option<Lesson> {
    let v = json_in(raw)?;
    let s = |k: &str| v.get(k).and_then(|x| x.as_str()).unwrap_or("").trim().to_string();
    let sent = s("sent").trim_start_matches('S').parse::<i64>().ok();
    let rules = v
        .get("rules")
        .and_then(|r| r.as_array())
        .map(|a| {
            a.iter()
                .filter_map(|r| Some((r.get("rule")?.as_str()?.trim().to_string(), r.get("scope").and_then(|x| x.as_str()).unwrap_or("app").to_string())))
                .filter(|(r, _)| !r.is_empty())
                .take(4)
                .collect()
        })
        .unwrap_or_default();
    let cut = v
        .get("cut")
        .and_then(|r| r.as_array())
        .map(|a| a.iter().filter_map(|x| x.as_str()).map(|x| x.trim().to_string()).filter(|x| (2..=60).contains(&x.chars().count())).take(6).collect())
        .unwrap_or_default();
    Some(Lesson { draft: s("draft"), sent, rules, cut })
}

/// How long after a draft their own message is looked for.
const SEND_WINDOW_MS: i64 = 2 * 3_600_000;
/// A draft is compared once its window has passed, or sooner when a
/// message was already sent: never while they may still be typing.
const SETTLE_MS: i64 = 10 * 60_000;
const TICK_KEY: &str = "your_voice_last_tick";

/// Compares Jelly's drafts with what was sent, every few minutes, and keeps
/// what their edits teach. One model call per draft that was followed by a
/// message of theirs; none when nothing was sent.
pub fn tick(storage: &Storage) {
    let now = crate::jobs::now_ms();
    if now - storage.get_int_setting(TICK_KEY, 0) < 5 * 60_000 {
        return;
    }
    storage.set_int_setting(TICK_KEY, now);
    // An email Jelly drafted is marked when it is sent (`email_sent`); one
    // never sent in a day was not sent.
    storage.with_conn(|c| {
        let _ = c.execute("UPDATE voice_drafts SET outcome = 'not_sent' WHERE purpose = 'email' AND outcome = 'waiting' AND at < ?1", params![now - 86_400_000]);
    });
    let waiting: Vec<Waiting> = storage.with_conn(|c| {
        let rows: Vec<(String, i64, String, String, String, String)> = c
            .prepare("SELECT batch, at, app, thread, id, text FROM voice_drafts WHERE outcome = 'waiting' AND purpose NOT IN ('email', 'piece') AND at <= ?1 ORDER BY at")
            .and_then(|mut st| {
                st.query_map(params![now - SETTLE_MS], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?))).map(|r| r.filter_map(Result::ok).collect())
            })
            .unwrap_or_default();
        let mut out: Vec<Waiting> = Vec::new();
        for (batch, at, app, thread, id, text) in rows {
            match out.iter_mut().find(|w| w.batch == batch) {
                Some(w) => w.drafts.push((id, text)),
                None => out.push(Waiting { batch, at, app, thread, drafts: vec![(id, text)] }),
            }
        }
        out
    });
    for w in waiting.into_iter().take(6) {
        let sent = storage.with_conn(|c| sent_after(c, &w.app, &w.thread, w.at, w.at + SEND_WINDOW_MS));
        if sent.is_empty() {
            if now - w.at > SEND_WINDOW_MS {
                set_outcome(storage, &w.batch, "not_sent", None, None);
            }
            continue;
        }
        let raw = match crate::openai::generate_json(LESSON_SYSTEM, &lesson_prompt(&w, &sent), "voice_lesson") {
            Ok(r) => r,
            Err(e) => {
                println!("[voice] lesson failed: {}", e.0.chars().take(160).collect::<String>());
                continue;
            }
        };
        let Some(l) = parse_lesson(&raw) else {
            set_outcome(storage, &w.batch, "unread", None, None);
            continue;
        };
        let Some(sent_text) = l.sent.and_then(|id| sent.iter().find(|(s, _)| *s == id)).map(|(_, t)| t.clone()).filter(|_| w.drafts.iter().any(|(id, _)| *id == l.draft)) else {
            if now - w.at > SEND_WINDOW_MS {
                set_outcome(storage, &w.batch, "not_sent", None, None);
            }
            continue;
        };
        let t = Target::new(&w.app, &w.thread);
        let measured = corpus(storage, &t);
        let profile = Profile::from_messages(&measured);
        let score = profile.score(&sent_text, &[]);
        let draft_text = w.drafts.iter().find(|(id, _)| *id == l.draft).map(|(_, x)| x.clone()).unwrap_or_default();
        let unchanged = draft_text.split_whitespace().collect::<Vec<_>>() == sent_text.split_whitespace().collect::<Vec<_>>();
        set_outcome(storage, &w.batch, if unchanged { "sent_as_is" } else { "edited" }, Some(&l.draft), Some((&sent_text, score)));
        storage.with_conn(|c| {
            let taught: Vec<&str> = l.rules.iter().map(|(r, _)| r.as_str()).collect();
            let _ = c.execute("UPDATE voice_drafts SET learned = ?2 WHERE id = ?1", params![l.draft, serde_json::to_string(&taught).unwrap_or_else(|_| "[]".into())]);
            for (rule, scope) in &l.rules {
                let (app, thread) = match scope.as_str() {
                    "chat" => (w.app.as_str(), w.thread.as_str()),
                    "everywhere" => ("", ""),
                    _ => (w.app.as_str(), ""),
                };
                learn(c, "rule", rule, app, thread, now);
            }
            for phrase in &l.cut {
                // Only words that were in the draft and are gone from what they sent.
                if lower_words(&draft_text).contains(&lower_words(phrase)) && !lower_words(&sent_text).contains(&lower_words(phrase)) {
                    learn(c, "avoid", phrase, "", "", now);
                }
            }
        });
        println!("[voice] {} draft in {}: {} rule(s), {} cut", if unchanged { "sent as drafted" } else { "edited" }, w.app, l.rules.len(), l.cut.len());
    }
    pieces_edited(storage, now);
}

/// A piece Jelly wrote whose note they edited, once the edit has settled:
/// (draft id, batch, app, thread, what Jelly wrote, the note now).
fn edited_pieces(storage: &Storage, now: i64) -> Vec<(String, String, String, String, String, String)> {
    storage.with_conn(|c| {
        c.prepare(
            "SELECT d.id, d.batch, d.app, d.thread, d.text, n.body FROM voice_drafts d JOIN jelly_notes n ON n.id = d.note_id
             WHERE d.purpose = 'piece' AND d.outcome = 'waiting' AND n.edited_at IS NOT NULL AND n.edited_at <= ?1
             ORDER BY d.at LIMIT 3",
        )
        .and_then(|mut st| {
            st.query_map(params![now - SETTLE_MS], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?))).map(|r| r.filter_map(Result::ok).collect())
        })
        .unwrap_or_default()
    })
}

/// A piece is kept in the Notepad, not sent, so their edit there is what
/// teaches: read like a sent reply (`LESSON_SYSTEM`), its rules kept for
/// pieces going to the same place, never for every chat. The note's
/// "sounds like you" then measures the text as it now reads.
fn pieces_edited(storage: &Storage, now: i64) {
    for (id, batch, app, thread, text, body) in edited_pieces(storage, now) {
        let t = Target::piece(&app, &thread);
        let score = measure(storage, &t, &body);
        let unchanged = text.split_whitespace().collect::<Vec<_>>() == body.split_whitespace().collect::<Vec<_>>();
        let note_id: Option<String> = storage.with_conn(|c| c.query_row("SELECT note_id FROM voice_drafts WHERE id = ?1", params![id], |r| r.get(0)).ok().flatten());
        if unchanged {
            set_outcome(storage, &batch, "sent_as_is", Some(&id), Some((&body, score)));
            continue;
        }
        let w = Waiting { batch: batch.clone(), at: 0, app: app.clone(), thread: thread.clone(), drafts: vec![(id.clone(), text.clone())] };
        let prompt = format!("This is a long piece Jelly wrote that they kept in their Notepad; what they sent is their edit of it.\n{}", lesson_prompt(&w, &[(1, body.clone())]));
        let lesson = match crate::openai::generate_json(LESSON_SYSTEM, &prompt, "voice_lesson") {
            Ok(raw) => parse_lesson(&raw).unwrap_or_default(),
            Err(e) => {
                println!("[voice] piece lesson failed: {}", e.0.chars().take(160).collect::<String>());
                continue;
            }
        };
        set_outcome(storage, &batch, "edited", Some(&id), Some((&body, score)));
        storage.with_conn(|c| {
            let taught: Vec<&str> = lesson.rules.iter().map(|(r, _)| r.as_str()).collect();
            let _ = c.execute("UPDATE voice_drafts SET learned = ?2 WHERE id = ?1", params![id, serde_json::to_string(&taught).unwrap_or_else(|_| "[]".into())]);
            for (rule, scope) in &lesson.rules {
                learn(c, "rule", rule, &app, if scope == "chat" { thread.as_str() } else { "" }, now);
            }
            for phrase in &lesson.cut {
                if lower_words(&text).contains(&lower_words(phrase)) && !lower_words(&body).contains(&lower_words(phrase)) {
                    learn(c, "avoid", phrase, "", "", now);
                }
            }
        });
        if let Some(note) = note_id {
            storage.set_jelly_note_score(&note, score);
        }
        println!("[voice] piece edited in the Notepad: {} rule(s), {} cut", lesson.rules.len(), lesson.cut.len());
    }
}

/// An email Jelly drafted went out through Gmail: as drafted, or as the
/// reader changed it in the card.
pub fn email_sent(storage: &Storage, body: &str) {
    let since = crate::jobs::now_ms() - 86_400_000;
    let row: Option<(String, String)> = storage.with_conn(|c| {
        c.query_row(
            "SELECT id, text FROM voice_drafts WHERE purpose = 'email' AND outcome = 'waiting' AND at >= ?1 ORDER BY at DESC LIMIT 1",
            params![since],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .ok()
    });
    let Some((id, text)) = row else { return };
    let same = text.split_whitespace().collect::<Vec<_>>() == body.split_whitespace().collect::<Vec<_>>();
    storage.with_conn(|c| {
        let _ = c.execute(
            "UPDATE voice_drafts SET outcome = ?2, sent_text = ?3 WHERE id = ?1",
            params![id, if same { "sent_as_is" } else { "edited" }, body],
        );
    });
}

fn set_outcome(storage: &Storage, batch: &str, outcome: &str, draft: Option<&str>, sent: Option<(&str, Option<u8>)>) {
    storage.with_conn(|c| {
        let _ = c.execute("UPDATE voice_drafts SET outcome = ?2 WHERE batch = ?1", params![batch, if draft.is_some() { "offered" } else { outcome }]);
        if let (Some(id), Some((text, score))) = (draft, sent) {
            let _ = c.execute(
                "UPDATE voice_drafts SET outcome = ?2, sent_text = ?3, sent_score = ?4 WHERE id = ?1",
                params![id, outcome, text, score.map(|s| s as i64)],
            );
        }
    });
}

/// Their own messages in this app (and chat, when known) between two times.
fn sent_after(c: &Connection, app: &str, thread: &str, from: i64, to: i64) -> Vec<(i64, String)> {
    c.prepare(
        "SELECT m.id, m.text FROM messages m JOIN conversations c ON c.id = m.conversation_id
         WHERE m.direction = 'outgoing' AND lower(c.app_name) = lower(?1) AND (?2 = '' OR lower(c.title) = lower(?2))
           AND m.ts_utc >= ?3 AND m.ts_utc <= ?4
         ORDER BY m.ts_utc LIMIT 6",
    )
    .and_then(|mut st| st.query_map(params![app, thread, from - 60_000, to], |r| Ok((r.get(0)?, r.get(1)?))).map(|r| r.filter_map(Result::ok).collect()))
    .unwrap_or_default()
}

/// Of Jelly's drafts that were sent, how many went as drafted, last 30 days:
/// (sent, as drafted). The one number that says whether Jelly sounds like them.
pub fn sent_as_drafted(storage: &Storage) -> (i64, i64) {
    let since = crate::jobs::now_ms() - 30 * 86_400_000;
    storage.with_conn(|c| {
        c.query_row(
            "SELECT COUNT(*), COALESCE(SUM(outcome = 'sent_as_is'), 0) FROM voice_drafts WHERE at >= ?1 AND outcome IN ('sent_as_is', 'edited') AND purpose != 'piece'",
            params![since],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap_or((0, 0))
    })
}

// ------------------------------------------------------------------ shown

/// What a reply card's drafts were measured against, for "How Jelly
/// matched your writing".
#[derive(Clone, Debug, Default, Serialize, serde::Deserialize, PartialEq)]
pub struct VoiceMatch {
    /// Each draft's "sounds like you", in the card's order.
    pub scores: Vec<Option<u8>>,
    pub measured_on: usize,
    /// "your WhatsApp messages to Rowan Harne".
    #[serde(rename = "where")]
    pub where_: String,
    pub examples: Vec<String>,
    pub kept_out: Vec<String>,
    pub learned: Vec<String>,
}

/// None while "Write in my voice" is off, or with too little of their
/// writing to measure against.
pub fn match_note(storage: &Storage, t: &Target, scores: Vec<Option<u8>>) -> Option<VoiceMatch> {
    if !on(storage) || scores.iter().all(Option::is_none) {
        return None;
    }
    if t.long {
        return Some(long_match_note(storage, t, scores));
    }
    let measured = corpus(storage, t);
    let (thread, app) = examples(storage, t, 3);
    let where_ = match (thread.is_empty(), t.app.is_empty()) {
        (false, _) => format!("your {} messages to {}", t.app, t.thread),
        (true, false) if !app.is_empty() => format!("your {} messages", t.app),
        _ => "your recent messages".to_string(),
    };
    let mut shown = thread;
    shown.extend(app);
    shown.truncate(3);
    // What they cut from Jelly's drafts first, then the starter list.
    let mut kept_out = lessons(storage, t, "avoid", 3);
    for p in never_say(storage, t, &measured) {
        if kept_out.len() >= 3 {
            break;
        }
        if !kept_out.contains(&p) {
            kept_out.push(p);
        }
    }
    Some(VoiceMatch {
        scores,
        measured_on: measured.len(),
        where_,
        examples: shown,
        kept_out,
        learned: lessons(storage, t, "rule", 3),
    })
}

/// "How Jelly matched your writing" for a long piece: compared with their
/// own pieces (not the paragraphs it counts), a few of them, cut short.
fn long_match_note(storage: &Storage, t: &Target, scores: Vec<Option<u8>>) -> VoiceMatch {
    let (measured, pieces) = long_corpus_of(storage, t);
    let here = long_writing(storage, &Target { only_here: true, ..t.clone() }, 1);
    let where_ = match t.app.to_lowercase().as_str() {
        "x" if !here.is_empty() => "your posts on X".to_string(),
        "linkedin" if !here.is_empty() => "your posts on LinkedIn".to_string(),
        "gmail" | "outlook" if !here.is_empty() => "your emails".to_string(),
        _ => "your posts, emails and longer messages".to_string(),
    };
    let examples = long_writing(storage, t, 3)
        .into_iter()
        .map(|(_, x)| {
            let one = x.split_whitespace().collect::<Vec<_>>().join(" ");
            if one.chars().count() > 220 { format!("{}…", one.chars().take(220).collect::<String>().trim_end()) } else { one }
        })
        .collect();
    let mut kept_out = lessons(storage, t, "avoid", 3);
    for p in never_say(storage, t, &measured) {
        if kept_out.len() >= 3 {
            break;
        }
        if !kept_out.contains(&p) {
            kept_out.push(p);
        }
    }
    VoiceMatch { scores, measured_on: pieces, where_, examples, kept_out, learned: piece_lessons(storage, t, 3) }
}

/// Settings › Your writing.
#[derive(Clone, Debug, Serialize)]
pub struct WritingView {
    pub on: bool,
    pub this_month: (i64, i64),
    pub last_month: (i64, i64),
    pub average: Option<i64>,
    pub measured_on: i64,
    pub drafts: Vec<WritingDraft>,
    pub lessons: Vec<WritingLesson>,
    pub avoid: Vec<WritingLesson>,
}

#[derive(Clone, Debug, Serialize)]
pub struct WritingDraft {
    pub id: String,
    pub at: i64,
    pub app: String,
    pub thread: String,
    pub purpose: String,
    pub first_try: Option<String>,
    pub first_score: Option<i64>,
    pub text: String,
    pub score: Option<i64>,
    pub sent_text: Option<String>,
    pub outcome: String,
    pub learned: Vec<String>,
    /// A piece only: "article", "post", "note"..., its title, the note it
    /// lives in, and how their edit of it scores.
    pub kind: Option<String>,
    pub title: Option<String>,
    pub note_id: Option<String>,
    pub sent_score: Option<i64>,
}

#[derive(Clone, Debug, Serialize)]
pub struct WritingLesson {
    pub id: String,
    pub kind: String,
    pub text: String,
    /// "Rowan Harne · WhatsApp", "WhatsApp", "" for everywhere; on a
    /// phrase, "cut" when they cut it or added it themselves.
    pub scope: String,
    pub count: i64,
}

const DAY: i64 = 86_400_000;

fn counts(c: &Connection, from: i64, to: i64) -> (i64, i64) {
    c.query_row(
        "SELECT COUNT(DISTINCT batch), COALESCE(SUM(outcome = 'sent_as_is'), 0) FROM voice_drafts
         WHERE at >= ?1 AND at < ?2 AND outcome IN ('sent_as_is', 'edited') AND purpose != 'piece'",
        params![from, to],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )
    .unwrap_or((0, 0))
}

pub fn writing_view(storage: &Storage) -> WritingView {
    let now = crate::jobs::now_ms();
    let general = Target::default();
    let measured = corpus(storage, &general);
    let starter = never_say(storage, &general, &measured);
    storage.with_conn(|c| {
        let this_month = counts(c, now - 30 * DAY, now + DAY);
        let last_month = counts(c, now - 60 * DAY, now - 30 * DAY);
        let average: Option<f64> = c
            .query_row("SELECT AVG(score) FROM voice_drafts WHERE at >= ?1 AND score > 0", params![now - 30 * DAY], |r| r.get(0))
            .ok()
            .flatten();
        let measured_on: i64 = c
            .query_row(
                "SELECT COUNT(*) FROM messages WHERE direction = 'outgoing' AND length(text) BETWEEN 12 AND 400 AND ts_utc >= ?1",
                params![now - 120 * DAY],
                |r| r.get(0),
            )
            .unwrap_or(0);
        let rows: Vec<WritingDraft> = c
            .prepare(
                "SELECT id, batch, at, app, thread, purpose, first_try, first_score, text, score, sent_text, outcome, COALESCE(learned, '[]'),
                        kind, title, note_id, sent_score
                 FROM voice_drafts ORDER BY at DESC, score DESC LIMIT 150",
            )
            .and_then(|mut st| {
                st.query_map([], |r| {
                    let learned: String = r.get(12)?;
                    Ok((
                        r.get::<_, String>(1)?,
                        WritingDraft {
                            id: r.get(0)?,
                            at: r.get(2)?,
                            app: r.get(3)?,
                            thread: r.get(4)?,
                            purpose: r.get(5)?,
                            first_try: r.get(6)?,
                            first_score: r.get(7)?,
                            text: r.get(8)?,
                            score: r.get::<_, i64>(9).ok().filter(|s| *s > 0),
                            sent_text: r.get(10)?,
                            outcome: r.get(11)?,
                            learned: serde_json::from_str(&learned).unwrap_or_default(),
                            kind: r.get(13)?,
                            title: r.get(14)?,
                            note_id: r.get(15)?,
                            sent_score: r.get(16)?,
                        },
                    ))
                })
                .map(|r| {
                    // One row a batch: the draft that was sent, else the best one.
                    let mut out: Vec<(String, WritingDraft)> = Vec::new();
                    for (batch, d) in r.filter_map(Result::ok) {
                        match out.iter_mut().find(|(b, _)| *b == batch) {
                            Some((_, kept)) => {
                                if kept.outcome == "offered" && d.outcome != "offered" {
                                    *kept = d;
                                }
                            }
                            None => out.push((batch, d)),
                        }
                    }
                    out.into_iter().map(|(_, mut d)| {
                        if d.outcome == "offered" {
                            d.outcome = "not_sent".into();
                        }
                        d
                    }).take(30).collect()
                })
            })
            .unwrap_or_default();
        let lessons_of = |kind: &str| -> Vec<WritingLesson> {
            c.prepare("SELECT id, kind, text, app, thread, count FROM voice_lessons WHERE kind = ?1 AND state = 'on' ORDER BY count DESC, last_at DESC LIMIT 60")
                .and_then(|mut st| {
                    st.query_map(params![kind], |r| {
                        let (app, thread): (String, String) = (r.get(3)?, r.get(4)?);
                        Ok(WritingLesson {
                            id: r.get(0)?,
                            kind: r.get(1)?,
                            text: r.get(2)?,
                            scope: if kind == "avoid" { "cut".into() } else { [thread, app].into_iter().filter(|x| !x.is_empty()).collect::<Vec<_>>().join(" · ") },
                            count: r.get(5)?,
                        })
                    })
                    .map(|r| r.filter_map(Result::ok).collect())
                })
                .unwrap_or_default()
        };
        let mut avoid = lessons_of("avoid");
        for p in starter {
            if !avoid.iter().any(|a| a.text.eq_ignore_ascii_case(&p)) {
                avoid.push(WritingLesson { id: format!("starter:{p}"), kind: "avoid".into(), text: p, scope: String::new(), count: 0 });
            }
        }
        WritingView {
            on: storage_on(c),
            this_month,
            last_month,
            average: average.map(|a| a.round() as i64),
            measured_on,
            drafts: rows,
            lessons: lessons_of("rule"),
            avoid,
        }
    })
}

/// `on`, read on a connection already held.
fn storage_on(c: &Connection) -> bool {
    c.query_row("SELECT value FROM settings WHERE key = ?1", params![ON_KEY], |r| r.get::<_, String>(0))
        .ok()
        .and_then(|v| v.parse::<i64>().ok())
        .unwrap_or(1)
        != 0
}

#[tauri::command]
pub fn your_writing(storage: tauri::State<Storage>) -> WritingView {
    writing_view(&storage)
}

#[tauri::command]
pub fn set_writing_on(storage: tauri::State<Storage>, on: bool) -> WritingView {
    storage.set_int_setting(ON_KEY, on as i64);
    writing_view(&storage)
}

/// Removes a lesson, or a phrase from the never-say list. A starter phrase
/// is allowed from then on; a removed lesson is never learned again.
#[tauri::command]
pub fn remove_writing_lesson(storage: tauri::State<Storage>, id: String) -> WritingView {
    let now = crate::jobs::now_ms();
    storage.with_conn(|c| match id.strip_prefix("starter:") {
        Some(phrase) => learn(c, "allow", phrase, "", "", now),
        None => {
            let _ = c.execute("UPDATE voice_lessons SET state = 'off' WHERE id = ?1", params![id]);
        }
    });
    writing_view(&storage)
}

#[tauri::command]
pub fn add_writing_avoid(storage: tauri::State<Storage>, text: String) -> WritingView {
    let now = crate::jobs::now_ms();
    let text = text.trim().to_string();
    storage.with_conn(|c| {
        let _ = c.execute("DELETE FROM voice_lessons WHERE kind = 'allow' AND lower(text) = lower(?1)", params![text]);
        let _ = c.execute("UPDATE voice_lessons SET state = 'on' WHERE kind = 'avoid' AND lower(text) = lower(?1)", params![text]);
        learn(c, "avoid", &text, "", "", now);
    });
    writing_view(&storage)
}

/// Every named prompt in this file, for the registry test.
#[cfg(test)]
pub(crate) fn named_prompts() -> Vec<String> {
    vec![REWRITE_SYSTEM.to_string(), LESSON_SYSTEM.to_string()]
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    fn his() -> Vec<String> {
        [
            "haan bhai kal milte hain",
            "ok sending it now",
            "bro the build is done, check karo",
            "kal 4 baje call karte hain",
            "done bhai",
            "acha theek hai, main dekh leta hu",
            "send me the deck once its ready",
            "haan wo wala link bhej de",
            "arre kal pakka",
            "nahi yaar aaj nahi ho payega",
            "ok cool, lets do sat",
            "check kar ke batata hu",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect()
    }

    #[test]
    fn his_kind_of_message_outscores_a_polished_one() {
        let p = Profile::from_messages(&his());
        let avoid: Vec<String> = STARTER.iter().map(|s| s.to_string()).collect();
        let casual = p.score("haan bhai kal 4 baje call karte hain", &avoid).unwrap();
        let polished = p.score("Hi Rowan! I hope you're doing well. Just wanted to follow up on our call tomorrow at 4 PM. Looking forward to it!", &avoid).unwrap();
        assert!(casual > polished + 30, "casual {casual} vs polished {polished}");
        assert!(casual >= 70, "{casual}");
    }

    #[test]
    fn a_phrase_they_use_is_not_avoided() {
        let mut msgs = his();
        msgs.push("looking forward to it bhai".into());
        msgs.push("haan looking forward to it".into());
        let s = Storage::in_memory_for_tests();
        let avoid = never_say(&s, &Target::new("WhatsApp", ""), &msgs);
        assert!(!avoid.iter().any(|a| a == "looking forward to it"));
        assert!(avoid.iter().any(|a| a == "hope you're doing well"));
    }

    #[test]
    fn too_little_writing_has_no_score() {
        assert_eq!(Profile::from_messages(&his()[..3]).score("hello", &[]), None);
    }

    #[test]
    fn a_rewrite_must_keep_times_tags_and_links() {
        let must = kept("@Rowan call at 4:30 tomorrow, link https://meet.google.com/abc");
        assert!(keeps_all("@rowan 4:30 kal, https://meet.google.com/abc", &must));
        assert!(!keeps_all("rowan 4:30 kal https://meet.google.com/abc", &must), "dropped the tag");
        assert!(!keeps_all("@Rowan 5 baje https://meet.google.com/abc", &must), "changed the time");
    }

    #[test]
    fn takes_and_lessons_are_read() {
        let (v, t) = parse_takes("{\"verbatim\": false, \"takes\": [\"a\", \" \", \"b\"]}").unwrap();
        assert!(!v);
        assert_eq!(t, vec!["a", "b"]);
        let l = parse_lesson(r#"{"draft": "d1", "sent": "S42", "rules": [{"rule": "No greeting", "scope": "everywhere"}, {"rule": ""}], "cut": ["Hope you're doing well", "x"]}"#).unwrap();
        assert_eq!(l.draft, "d1");
        assert_eq!(l.sent, Some(42));
        assert_eq!(l.rules, vec![("No greeting".to_string(), "everywhere".to_string())]);
        assert_eq!(l.cut, vec!["Hope you're doing well".to_string()]);
    }

    #[test]
    fn lessons_count_up_and_scope_to_the_chat() {
        let s = Storage::in_memory_for_tests();
        s.with_conn(|c| {
            learn(c, "rule", "No greeting", "WhatsApp", "", 1);
            learn(c, "rule", "no greeting", "WhatsApp", "", 2);
            learn(c, "rule", "Hinglish with Rowan", "WhatsApp", "Rowan", 3);
            learn(c, "avoid", "kindly revert", "", "", 4);
        });
        assert_eq!(lessons(&s, &Target::new("WhatsApp", "Rowan"), "rule", 5), vec!["Hinglish with Rowan", "No greeting"]);
        assert_eq!(lessons(&s, &Target::new("WhatsApp", "Pappa"), "rule", 5), vec!["No greeting"]);
        assert!(lessons(&s, &Target::new("Slack", ""), "rule", 5).is_empty());
        assert!(never_say(&s, &Target::new("Slack", ""), &[]).iter().any(|a| a == "kindly revert"));
    }

    #[test]
    fn a_draft_and_what_was_sent_are_matched_by_the_lesson() {
        let s = Storage::in_memory_for_tests();
        let t = Target::new("WhatsApp", "Rowan");
        record(&s, "talk", &t, &[Ranked { text: "Hi Rowan, hope you're doing well! Call at 4?".into(), score: Some(40) }], None);
        let rows: i64 = s.with_conn(|c| c.query_row("SELECT COUNT(*) FROM voice_drafts WHERE outcome = 'waiting'", [], |r| r.get(0)).unwrap());
        assert_eq!(rows, 1);
        let batch: String = s.with_conn(|c| c.query_row("SELECT batch FROM voice_drafts", [], |r| r.get(0)).unwrap());
        let id: String = s.with_conn(|c| c.query_row("SELECT id FROM voice_drafts", [], |r| r.get(0)).unwrap());
        set_outcome(&s, &batch, "edited", Some(&id), Some(("rowan 4 baje call?", Some(90))));
        assert_eq!(sent_as_drafted(&s), (1, 0));
    }

    #[test]
    fn the_writing_page_shows_first_try_lessons_and_phrases() {
        let s = Storage::in_memory_for_tests();
        let t = Target::new("WhatsApp", "Rowan Harne");
        record(&s, "talk", &t, &[Ranked { text: "haan bhai pakka".into(), score: Some(93) }], Some(("Hey Rowan! Saturday works.", Some(34))));
        record(&s, "talk", &t, &[Ranked { text: "same".into(), score: Some(80) }], Some(("same", Some(80))));
        s.with_conn(|c| learn(c, "rule", "No greeting", "WhatsApp", "Rowan Harne", 1));
        let v = writing_view(&s);
        assert!(v.on);
        assert_eq!(v.drafts.len(), 2);
        let first = v.drafts.iter().find(|d| d.text == "haan bhai pakka").unwrap();
        assert_eq!(first.first_try.as_deref(), Some("Hey Rowan! Saturday works."));
        assert_eq!(first.first_score, Some(34));
        assert!(v.drafts.iter().find(|d| d.text == "same").unwrap().first_try.is_none(), "unchanged: no first try");
        assert_eq!(v.lessons[0].scope, "Rowan Harne · WhatsApp");
        let starter = v.avoid.iter().find(|a| a.text == "kindly").unwrap().id.clone();
        drop(v);
        // Allowing a starter phrase takes it off; adding it back puts it on.
        s.with_conn(|c| learn(c, "allow", starter.strip_prefix("starter:").unwrap(), "", "", 2));
        assert!(!never_say(&s, &Target::default(), &[]).iter().any(|a| a == "kindly"));
        s.with_conn(|c| {
            let _ = c.execute("DELETE FROM voice_lessons WHERE kind = 'allow'", []);
            learn(c, "avoid", "kindly revert", "", "", 3);
        });
        let v = writing_view(&s);
        assert_eq!(v.avoid[0].text, "kindly revert");
        assert_eq!(v.avoid[0].scope, "cut");
        // Switched off: nothing is shown to the writer or kept.
        s.set_int_setting(ON_KEY, 0);
        assert!(block(&s, &t).is_empty());
        assert!(!writing_view(&s).on);
    }

    /// A person's own posts, the way they write at length.
    pub(crate) fn his_posts() -> Vec<&'static str> {
        vec![
            "shipped dictation today. hold fn, talk, it types where your cursor is. no app switching, no copy paste",
            "most AI notetakers join your call as a bot. we don't. jelly listens on your mac and the notes are just there after",
            "spent the whole week on memory search. it was 1.4s, now its under a second. small thing but you feel it every time",
            "people keep asking what jelly is. simplest answer: it remembers what you saw and said, so you don't have to",
            "built this because i kept forgetting what i promised people on calls. now the open loops just show up",
            "hot take: the best assistant is the one that already read your mail before you asked. context is the product",
            "tried 6 meeting apps last month. all of them want a bot in the call. thats the part people hate",
            "if you write in hinglish, jelly writes back in hinglish. took us a while to get that right but its worth it",
        ]
    }

    pub(crate) fn add_posts(s: &Storage, posts: &[&str]) {
        s.with_conn(|c| {
            for (i, p) in posts.iter().enumerate() {
                c.execute(
                    "INSERT INTO social_posts (id, platform, url, handle, text, is_mine, first_seen_at, last_seen_at) VALUES (?1, 'x', ?2, 'nishant', ?3, 1, ?4, ?4)",
                    params![format!("p{i}"), format!("x.com/nishant/status/{i}"), p, 1_000 + i as i64],
                )
                .unwrap();
            }
        });
    }

    /// `paras` repeated, a blank line apart, until the piece is long
    /// enough to be measured.
    pub(crate) fn at_length(paras: &[&str]) -> String {
        let mut out: Vec<&str> = Vec::new();
        while out.join(" ").split_whitespace().count() < MEASURED_MIN_WORDS + 10 || out.len() < MEASURED_MIN_PARAGRAPHS {
            out.extend(paras);
        }
        out.join("\n\n")
    }

    #[test]
    fn a_piece_in_his_manner_outscores_a_polished_one() {
        let msgs: Vec<String> = his_posts().iter().map(|s| s.to_string()).collect();
        let p = Profile::from_messages(&msgs);
        let avoid: Vec<String> = STARTER.iter().map(|s| s.to_string()).collect();
        let his = p
            .score_long(&format!("# Why Jelly\n\n[Screen: the Notepad]\n\n{}", at_length(&["most assistants forget you the moment the chat ends. jelly doesn't", "it reads what you read and remembers it. thats the whole idea"])), &avoid)
            .unwrap();
        let polished = p
            .score_long(&at_length(&["In today's fast-paced world, staying organized is more important than ever.", "That's why we are thrilled to introduce Jelly, a seamless assistant designed to elevate your productivity."]), &avoid)
            .unwrap();
        assert!(his > polished + 25, "his {his} vs polished {polished}");
        // Stage directions and headings are not his writing, and are left out.
        assert_eq!(paragraphs("# Why\n[Screen: the Notepad]\n- it reads what you read"), vec!["it reads what you read"]);
    }

    /// A 60-word apology scored "100% like you". A
    /// piece under 150 words or three paragraphs is never scored, however
    /// much its few lines look like his, and no tiny sample can reach 100.
    #[test]
    fn a_short_piece_gets_no_score() {
        let msgs: Vec<String> = his_posts().iter().map(|s| s.to_string()).collect();
        let p = Profile::from_messages(&msgs);
        let apology = "Article recovery\n\nsorry, the article was cleared. i can write it again if you want, just say the word\n\nnothing is posted";
        assert!(too_short_to_measure(apology));
        assert_eq!(p.score_long(apology, &[]), None);
        // His own post, word for word, is still too little to measure.
        assert_eq!(p.score_long(his_posts()[0], &[]), None);
        // Many words in one or two paragraphs: still not measured.
        let one_block = his_posts().join(" ").repeat(2);
        assert!(one_block.split_whitespace().count() >= 150);
        assert_eq!(p.score_long(&one_block, &[]), None);
        assert_eq!(p.score_long("", &[]), None);
        // Long enough: measured.
        let long = at_length(&his_posts()[..3]);
        assert!(!too_short_to_measure(&long));
        assert!(p.score_long(&long, &[]).is_some());
    }

    #[test]
    fn a_piece_is_shown_his_posts_and_measured_on_them() {
        let s = Storage::in_memory_for_tests();
        // A new person: no claim of their voice anywhere.
        let general = Target::piece("Notepad", "");
        assert!(!knows_long_writing(&s));
        assert_eq!(measure(&s, &general, "a long piece about something, written plainly"), None);
        assert!(block(&s, &general).contains("general style"), "{}", block(&s, &general));
        add_posts(&s, &his_posts());
        assert!(knows_long_writing(&s));
        let b = block(&s, &general);
        assert!(b.contains("Their posts on X:") && b.contains("shipped dictation today"), "{b}");
        assert!(!b.contains("general style"));
        // Rules from chats everywhere never reach a piece; rules from his
        // edits of pieces for X do.
        s.with_conn(|c| {
            learn(c, "rule", "Lowercase, no full stop", "", "", 1);
            learn(c, "rule", "No hashtags", "X", "", 2);
        });
        let x = block(&s, &Target::piece("X", ""));
        assert!(x.contains("No hashtags") && !x.contains("Lowercase, no full stop"), "{x}");
        let score = measure(&s, &Target::piece("X", ""), &at_length(&["shipped memory search today. its under a second now, you feel it every time"]));
        assert!(score.unwrap_or(0) >= 60, "{score:?}");
        let note = match_note(&s, &Target::piece("X", ""), vec![score]).unwrap();
        assert_eq!(note.where_, "your posts on X");
        assert_eq!(note.measured_on, 8);
        assert!(note.examples.len() == 3 && note.learned == vec!["No hashtags".to_string()]);
    }

    #[test]
    fn a_kept_piece_is_listed_and_its_edit_is_found_once_settled() {
        let s = Storage::in_memory_for_tests();
        let t = Target::piece("Notepad", "");
        let note = s.insert_jelly_note("Why Jelly", "jelly remembers what you saw so you dont have to", "spoken", None);
        record_piece(&s, &t, "article", "Why Jelly", "jelly remembers what you saw so you dont have to", Some(81), &note);
        // A retry folded into the same note is kept once.
        assert!(record_piece(&s, &t, "article", "Why Jelly", "jelly remembers what you saw so you dont have to", Some(81), &note).is_none());
        let v = writing_view(&s);
        assert_eq!(v.drafts.len(), 1);
        let d = &v.drafts[0];
        assert_eq!((d.purpose.as_str(), d.kind.as_deref(), d.title.as_deref(), d.note_id.as_deref()), ("piece", Some("article"), Some("Why Jelly"), Some(note.as_str())));
        assert_eq!(d.score, Some(81));
        let now = crate::jobs::now_ms();
        assert!(edited_pieces(&s, now).is_empty(), "never edited");
        assert!(s.update_jelly_note(&note, "Why Jelly", "jelly remembers what you saw. thats it"));
        assert!(edited_pieces(&s, crate::jobs::now_ms()).is_empty(), "still being edited");
        let settled = edited_pieces(&s, crate::jobs::now_ms() + SETTLE_MS + 1);
        assert_eq!(settled.len(), 1);
        assert_eq!(settled[0].5, "jelly remembers what you saw. thats it");
        // An edited piece was never sent: it does not count as a draft sent.
        set_outcome(&s, &settled[0].1, "edited", Some(&settled[0].0), Some(("jelly remembers what you saw. thats it", Some(90))));
        assert_eq!(sent_as_drafted(&s), (0, 0));
        assert_eq!(writing_view(&s).drafts[0].sent_score, Some(90));
        assert!(edited_pieces(&s, crate::jobs::now_ms() + SETTLE_MS + 1).is_empty(), "learned from once");
    }
}
