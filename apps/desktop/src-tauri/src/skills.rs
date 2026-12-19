//! Studio, phase 2: the skill compiler. Posts read off X (`social.rs`)
//! become a writing SKILL -- a folder in the Agent Skills format that the
//! drafting phase reads before it writes a post.
//!
//! A pile of saved posts is not something a drafting model can use: a
//! hundred posts is too long to put in every prompt, and a model shown
//! them raw copies the loudest one. What it needs is the distilled
//! pattern -- what these posts do, measured where it can be counted and
//! described where it has to be read -- plus a handful of real examples.
//! So each skill is a folder:
//!
//! - `SKILL.md`: YAML frontmatter (name, description, kind, source, when
//!   it was compiled, from how many posts, which version), then the
//!   sections the model wrote, then a "Measured" section rendered by code,
//!   then a short note on how to use it.
//! - `examples.md`: up to 15 real posts, the best by engagement first.
//! - `stats.json`: everything measured, plus which posts each bullet
//!   rests on and what the checks threw away.
//!
//! **Four kinds, by source.**
//! - `taste`: what the reader bookmarks and likes. Other people's posts
//!   they chose to keep: the closest thing to "what I would want to read".
//! - `pattern`: a named collection (`collection_posts`), e.g. a hundred
//!   launch posts filed while scrolling a search.
//! - `style`: one author's posts, by handle.
//! - `voice`: the reader's own posts. Empty until they scroll their own
//!   profile, and it says so instead of failing.
//!
//! **Numbers come from code, meaning comes from the model.** The same
//! split as `portrait.rs`. Everything countable -- length, lines, emoji,
//! media, engagement rate, posting hour, and how the top quarter differs
//! from the rest -- is measured here, and a sample too small to mean
//! anything is reported as too small instead of as a number. What the
//! posts are ABOUT, how they open, what tone they take, is judgment, and
//! goes to the reasoning model (language understanding is never
//! hand-rolled).
//!
//! **The model proposes, code verifies.** One call. The model sees the
//! measurements and the posts, each with a token (P1, P2...), and returns
//! sections of bullets that each cite the posts they rest on. Code then
//! drops any bullet that cites no post it was shown, states a number the
//! material does not contain (the same whole-number gate as the
//! portrait's traits), or quotes a whole sentence as a template -- and
//! every drop is named in the report, never silently swallowed.
//!
//! **The reader's edits win.** A section of SKILL.md whose heading ends
//! in "(pinned)" is carried into every recompile verbatim, the way a
//! `user_confirmed` procedure is never rewritten. The file being replaced
//! is first copied to `versions/`, so a recompile never loses anything.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use chrono::{Datelike, Local, TimeZone, Timelike};
use rusqlite::{params, OptionalExtension};
use serde::{Deserialize, Serialize};

use crate::social::StoredPost;
use crate::storage::Storage;

pub const KINDS: [&str; 4] = ["taste", "pattern", "style", "voice"];

/// Fewer posts than this and there is no pattern to find, only posts.
const MIN_POSTS: usize = 5;
/// Engagement is only read off posts that were really seen: below this
/// many views one like moves the rate by whole percentage points.
const MIN_VIEWS: i64 = 500;
/// Fewer posts with `MIN_VIEWS` than this, and a median engagement rate
/// (or a "top quarter" of three posts) is noise, so it is not stated.
const MIN_WITH_VIEWS: usize = 12;
/// Fewer posts with a known hour than this, and an hour histogram is a
/// list of coincidences.
const MIN_TIMED: usize = 10;
const MAX_EXAMPLES: usize = 15;
/// Of `MAX_EXAMPLES`, how many are picked by engagement; the rest are the
/// most recent, so a skill also shows what is being saved NOW.
const BEST_EXAMPLES: usize = 12;
/// No one author fills examples.md, when there are several.
const PER_AUTHOR: usize = 2;
/// The posts the model is shown. A bookmark list of a few hundred fits;
/// beyond that, the best and most recent are enough to read a pattern.
const MAX_MATERIAL_POSTS: usize = 150;
const MAX_POST_CHARS: usize = 1500;
const MAX_SECTIONS: usize = 8;
const MAX_BULLETS: usize = 7;
/// A quote longer than this in a bullet is a sentence lifted whole, and a
/// drafting model given a whole sentence uses it as a template.
const MAX_QUOTE_WORDS: usize = 12;
const GATHER_LIMIT: usize = 2000;

/// Sections that code writes; a model section by these names is dropped.
const MEASURED: &str = "Measured";
const HOW_TO_USE: &str = "How to use this skill";

/// The skill folders, beside this build's database (staging keeps its own).
pub fn skills_dir() -> PathBuf {
    crate::app_paths::db_dir().join("skills")
}

// ------------------------------------------------------------------ source

/// What a skill was compiled from. `key` is empty for taste and voice on
/// X and "linkedin" for them on LinkedIn, the collection id for a
/// pattern, the handle (no "@") for a style.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct Source {
    pub kind: String,
    pub key: String,
    pub label: String,
    /// "x" or "linkedin"; empty for a pattern, whose collection may hold
    /// both. Skills compiled before LinkedIn have none and are X.
    #[serde(default)]
    pub platform: String,
}

/// The platform a taste or voice key names: "linkedin", or X.
fn keyed_platform(key: &str) -> &'static str {
    if key.trim().eq_ignore_ascii_case("linkedin") { "linkedin" } else { "x" }
}

/// LinkedIn profiles are "in/slug" or "company/slug"; X handles never
/// have a slash.
fn handle_platform(handle: &str) -> &'static str {
    if handle.contains('/') { "linkedin" } else { "x" }
}

fn platform_name(p: &str) -> &'static str {
    if p == "linkedin" { "LinkedIn" } else { "X" }
}

/// "Launch posts!" -> "launch-posts". ASCII only, as the Agent Skills
/// format asks of a skill's name.
fn slugify(s: &str) -> String {
    let mut out = String::new();
    for c in s.to_lowercase().chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c);
        } else if !out.ends_with('-') && !out.is_empty() {
            out.push('-');
        }
    }
    out.trim_end_matches('-').chars().take(48).collect::<String>().trim_end_matches('-').to_string()
}

/// The folder name, which is also the skill's `name` and its row id. It is
/// derived from the source, never from what the model calls the skill, so
/// a recompile finds the same folder -- and with it the reader's pinned
/// edits and the earlier versions.
fn slug_for(source: &Source) -> String {
    match source.kind.as_str() {
        "taste" | "voice" if source.platform == "linkedin" => format!("{}-linkedin", source.kind),
        "taste" | "voice" => source.kind.clone(),
        "style" => format!("style-{}", slugify(&source.key)),
        _ => {
            let s = slugify(&source.label);
            format!("pattern-{}", if s.is_empty() { slugify(&source.key) } else { s })
        }
    }
}

fn norm_text(s: &str) -> String {
    s.to_lowercase().split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Drops repeats (by id, and by identical text -- the same post seen as a
/// repost) and posts with no text: there is nothing in them to learn.
fn clean(posts: Vec<StoredPost>) -> Vec<StoredPost> {
    let mut ids = HashSet::new();
    let mut texts = HashSet::new();
    posts
        .into_iter()
        .filter(|p| !p.text.trim().is_empty())
        .filter(|p| ids.insert(p.id.clone()))
        .filter(|p| texts.insert(norm_text(&p.text)))
        .collect()
}

/// The posts behind a skill, deduplicated. An error says plainly why
/// there is nothing to compile, in words the reader can act on.
pub fn gather(storage: &Storage, kind: &str, key: &str) -> Result<(Source, Vec<StoredPost>), String> {
    let key = key.trim();
    let (source, posts) = match kind {
        "taste" => {
            let on = keyed_platform(key);
            let mut posts = crate::social::posts_where_on(storage, "bookmarks", Some(on), GATHER_LIMIT);
            posts.extend(crate::social::posts_where_on(storage, "likes", Some(on), GATHER_LIMIT));
            let (kept, liked) = if on == "linkedin" { ("save", "react to") } else { ("bookmark", "like") };
            let name = platform_name(on);
            let source = Source { kind: kind.into(), key: if on == "linkedin" { on.into() } else { String::new() }, label: format!("what you {kept} and {liked} on {name}"), platform: on.into() };
            let posts = clean(posts);
            if posts.is_empty() {
                return Err(if on == "linkedin" {
                    "No saved posts or posts you reacted to have been read from LinkedIn yet. Open My items › Saved posts, or your activity's Reactions, and scroll, then try again.".into()
                } else {
                    "No bookmarked or liked posts have been read from X yet. Open your bookmarks or likes on X and scroll, then try again.".into()
                });
            }
            (source, posts)
        }
        "pattern" => {
            let col = crate::social::collections(storage)
                .into_iter()
                .find(|c| c.id == key || c.name.eq_ignore_ascii_case(key))
                .ok_or_else(|| format!("There is no collection called {key:?}."))?;
            let posts = clean(crate::social::collection_posts(storage, &col.id, GATHER_LIMIT));
            if posts.is_empty() {
                return Err(format!("The collection \"{}\" has no posts with text yet.", col.name));
            }
            (Source { kind: kind.into(), key: col.id, label: col.name, platform: String::new() }, posts)
        }
        "style" => {
            let resolved = crate::social::resolve_author(storage, key);
            let handle = resolved.as_str();
            if handle.is_empty() {
                return Err("A style skill needs the author's handle, name or profile link.".into());
            }
            let posts = clean(crate::social::posts_by_handle(storage, handle, GATHER_LIMIT));
            let on = handle_platform(handle);
            if posts.is_empty() {
                return Err(if on == "linkedin" {
                    format!("No posts by {handle} have been read yet. Open their LinkedIn profile, then their posts, and scroll, then try again.")
                } else {
                    format!("No posts by @{handle} have been read yet. Open their profile on X and scroll, then try again.")
                });
            }
            let handle = posts[0].handle.clone();
            // A LinkedIn profile is named by its author, not its address.
            let label = if on == "linkedin" { format!("{} on LinkedIn", posts[0].author.trim()).trim().to_string() } else { format!("@{handle}") };
            (Source { kind: kind.into(), key: handle.clone(), label, platform: on.into() }, posts)
        }
        "voice" => {
            let on = keyed_platform(key);
            let posts = clean(crate::social::posts_where_on(storage, "mine", Some(on), GATHER_LIMIT));
            if posts.is_empty() {
                return Err(if on == "linkedin" {
                    "None of your own posts have been read from LinkedIn yet, so there is no voice to learn. Open your profile, then Activity › Posts, and scroll through them, then try again.".into()
                } else {
                    "None of your own posts have been read from X yet, so there is no voice to learn. Open your profile on X and scroll through your posts, then try again.".into()
                });
            }
            let source = Source { kind: kind.into(), key: if on == "linkedin" { on.into() } else { String::new() }, label: format!("your own posts on {}", platform_name(on)), platform: on.into() };
            (source, posts)
        }
        other => return Err(format!("Unknown kind of skill {other:?}; the kinds are {}.", KINDS.join(", "))),
    };
    if posts.len() < MIN_POSTS {
        return Err(format!(
            "Only {} post(s) with text in {}; a skill needs at least {MIN_POSTS} to find a pattern.",
            posts.len(),
            source.label
        ));
    }
    Ok((source, posts))
}

// ----------------------------------------------------------------- measure

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct Spread {
    pub median: i64,
    pub p25: i64,
    pub p75: i64,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct Engagement {
    /// Posts with `MIN_VIEWS` or more: the only ones a rate is read from.
    pub posts: usize,
    /// (likes + reposts + replies) / views, as a percentage, two decimals.
    pub median_pct: f64,
    pub p75_pct: f64,
}

/// One measured feature, in the top quarter by engagement and in the rest.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct Contrast {
    pub feature: String,
    pub top: String,
    pub rest: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct TopQuarter {
    pub top: usize,
    pub rest: usize,
    pub contrasts: Vec<Contrast>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct Timing {
    /// Posts whose time is known to the hour or minute.
    pub posts: usize,
    /// Local clock hour, 0-23.
    pub by_hour: Vec<usize>,
    /// Monday first.
    pub by_weekday: Vec<usize>,
    /// "18:00–21:00 (9 of 14)": the three hours holding the most posts.
    pub peak: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct Stats {
    pub posts: usize,
    pub authors: usize,
    pub chars: Spread,
    pub lines: Spread,
    pub line_breaks_pct: i64,
    pub emoji_pct: i64,
    pub link_card_pct: i64,
    pub question_pct: i64,
    pub mention_pct: i64,
    pub hashtag_pct: i64,
    pub media_none_pct: i64,
    pub media_image_pct: i64,
    pub media_video_pct: i64,
    pub median_video_seconds: Option<i64>,
    pub quote_pct: i64,
    pub engagement: Option<Engagement>,
    pub top_quarter: Option<TopQuarter>,
    pub timing: Option<Timing>,
    /// What was NOT measured and why, said plainly.
    pub notes: Vec<String>,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Media {
    None,
    Image,
    Video,
}

/// The countable facts about one post.
struct Feat {
    chars: i64,
    lines: i64,
    breaks: bool,
    emoji: bool,
    card: bool,
    question: bool,
    mention: bool,
    hashtag: bool,
    media: Media,
    video_secs: Option<i64>,
    quote: bool,
}

/// Pictographic code points: the emoji blocks, the symbol and dingbat
/// blocks, and the handful of older symbols that render as emoji. A
/// count of characters, not a reading of them.
fn is_emoji(c: char) -> bool {
    let u = c as u32;
    matches!(u,
        0x1F000..=0x1FAFF | 0x2600..=0x27BF | 0x2B05..=0x2B07 | 0x2B1B | 0x2B1C | 0x2B50 | 0x2B55
        | 0x231A | 0x231B | 0x23E9..=0x23F3 | 0x23F8..=0x23FA | 0x203C | 0x2049 | 0x2934 | 0x2935 | 0x3030 | 0x303D)
}

fn mention_re() -> &'static regex::Regex {
    static RE: OnceLock<regex::Regex> = OnceLock::new();
    RE.get_or_init(|| regex::Regex::new(r"(?:^|[^\w@])@[A-Za-z0-9_]{1,15}").unwrap())
}

/// "#launch", never "#1": a tag has at least one letter.
fn hashtag_re() -> &'static regex::Regex {
    static RE: OnceLock<regex::Regex> = OnceLock::new();
    RE.get_or_init(|| regex::Regex::new(r"(?:^|[^\w&#])#\w*[^\W\d_]\w*").unwrap())
}

/// "video 40s" -> 40.
fn video_secs(m: &str) -> Option<i64> {
    m.strip_prefix("video ")?.trim().trim_end_matches('s').parse().ok()
}

fn features(p: &StoredPost) -> Feat {
    let text = p.text.trim();
    let media = if p.media.iter().any(|m| m.starts_with("video")) {
        Media::Video
    } else if p.media.iter().any(|m| m.starts_with("image")) {
        Media::Image
    } else {
        Media::None
    };
    Feat {
        chars: text.chars().count() as i64,
        lines: text.lines().filter(|l| !l.trim().is_empty()).count().max(1) as i64,
        breaks: text.contains('\n'),
        emoji: text.chars().any(is_emoji),
        card: p.card.as_deref().is_some_and(|c| !c.trim().is_empty()),
        question: text.contains('?'),
        mention: mention_re().is_match(text),
        hashtag: hashtag_re().is_match(text),
        media,
        video_secs: p.media.iter().find_map(|m| video_secs(m)),
        quote: p.quoted_handle.as_deref().is_some_and(|q| !q.is_empty()),
    }
}

/// Engagement rate in percent, for a post seen by enough people.
fn rate(p: &StoredPost) -> Option<f64> {
    let views = p.views.filter(|v| *v >= MIN_VIEWS)?;
    let acts = p.likes.unwrap_or(0) + p.reposts.unwrap_or(0) + p.replies.unwrap_or(0);
    Some(acts as f64 * 100.0 / views as f64)
}

fn pct(part: usize, whole: usize) -> i64 {
    if whole == 0 { 0 } else { ((part * 100 + whole / 2) / whole) as i64 }
}

/// Nearest-rank percentile of a sorted list.
fn at<T: Copy>(sorted: &[T], q: f64) -> T {
    sorted[((sorted.len() - 1) as f64 * q).round() as usize]
}

fn spread(mut v: Vec<i64>) -> Spread {
    if v.is_empty() {
        return Spread::default();
    }
    v.sort_unstable();
    Spread { median: at(&v, 0.5), p25: at(&v, 0.25), p75: at(&v, 0.75) }
}

fn round2(x: f64) -> f64 {
    (x * 100.0).round() / 100.0
}

/// A rate as written everywhere -- the material, SKILL.md and the gate all
/// see the same string, so a number the model copies is one code wrote.
fn fmt_rate(x: f64) -> String {
    if x >= 10.0 {
        format!("{x:.0}%")
    } else if x >= 1.0 {
        format!("{x:.1}%")
    } else {
        format!("{x:.2}%")
    }
}

fn share(feats: &[&Feat], f: impl Fn(&Feat) -> bool) -> i64 {
    pct(feats.iter().filter(|x| f(x)).count(), feats.len())
}

fn median_of(feats: &[&Feat], f: impl Fn(&Feat) -> i64) -> i64 {
    spread(feats.iter().map(|x| f(x)).collect()).median
}

/// Every feature measured, in the top quarter by engagement against the
/// rest. The comparison the skill's "what the best ones do differently"
/// rests on -- counted here so the model never has to estimate it.
fn contrasts(top: &[&Feat], rest: &[&Feat]) -> Vec<Contrast> {
    let pcts: [(&str, fn(&Feat) -> bool); 10] = [
        ("video", |f| f.media == Media::Video),
        ("an image", |f| f.media == Media::Image),
        ("no media", |f| f.media == Media::None),
        ("line breaks", |f| f.breaks),
        ("emoji", |f| f.emoji),
        ("a link card", |f| f.card),
        ("a question mark", |f| f.question),
        ("@mentions", |f| f.mention),
        ("#hashtags", |f| f.hashtag),
        ("quoting another post", |f| f.quote),
    ];
    let mut v: Vec<Contrast> = pcts
        .iter()
        .map(|(name, f)| Contrast { feature: (*name).into(), top: format!("{}%", share(top, f)), rest: format!("{}%", share(rest, f)) })
        .collect();
    v.push(Contrast {
        feature: "median length".into(),
        top: format!("{} characters", median_of(top, |f| f.chars)),
        rest: format!("{} characters", median_of(rest, |f| f.chars)),
    });
    v.push(Contrast {
        feature: "median lines".into(),
        top: median_of(top, |f| f.lines).to_string(),
        rest: median_of(rest, |f| f.lines).to_string(),
    });
    v
}

const WEEKDAYS: [&str; 7] = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];

/// When a post went up, when that is known to the hour.
fn posted_local(p: &StoredPost) -> Option<chrono::DateTime<Local>> {
    if p.posted_precision == "day" {
        return None;
    }
    Local.timestamp_millis_opt(p.posted_at?).single()
}

pub fn measure(posts: &[StoredPost]) -> Stats {
    let feats: Vec<Feat> = posts.iter().map(features).collect();
    let all: Vec<&Feat> = feats.iter().collect();
    let authors: HashSet<String> = posts.iter().map(|p| p.handle.to_lowercase()).collect();
    let mut s = Stats {
        posts: posts.len(),
        authors: authors.len(),
        chars: spread(all.iter().map(|f| f.chars).collect()),
        lines: spread(all.iter().map(|f| f.lines).collect()),
        line_breaks_pct: share(&all, |f| f.breaks),
        emoji_pct: share(&all, |f| f.emoji),
        link_card_pct: share(&all, |f| f.card),
        question_pct: share(&all, |f| f.question),
        mention_pct: share(&all, |f| f.mention),
        hashtag_pct: share(&all, |f| f.hashtag),
        media_none_pct: share(&all, |f| f.media == Media::None),
        media_image_pct: share(&all, |f| f.media == Media::Image),
        media_video_pct: share(&all, |f| f.media == Media::Video),
        quote_pct: share(&all, |f| f.quote),
        ..Stats::default()
    };
    let secs: Vec<i64> = all.iter().filter_map(|f| f.video_secs).collect();
    if !secs.is_empty() {
        s.median_video_seconds = Some(spread(secs).median);
    } else if s.media_video_pct > 0 {
        s.notes.push("Video length is not measured: no video showed its length.".into());
    }

    // Engagement, and the top quarter against the rest.
    let mut rated: Vec<(f64, usize)> = posts.iter().enumerate().filter_map(|(i, p)| rate(p).map(|r| (r, i))).collect();
    if rated.len() >= MIN_WITH_VIEWS {
        rated.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)));
        let mut asc: Vec<f64> = rated.iter().map(|r| r.0).collect();
        asc.sort_by(f64::total_cmp);
        s.engagement = Some(Engagement { posts: rated.len(), median_pct: round2(at(&asc, 0.5)), p75_pct: round2(at(&asc, 0.75)) });
        let n_top = rated.len().div_ceil(4);
        let top: Vec<&Feat> = rated[..n_top].iter().map(|r| &feats[r.1]).collect();
        let rest: Vec<&Feat> = rated[n_top..].iter().map(|r| &feats[r.1]).collect();
        s.top_quarter = Some(TopQuarter { top: top.len(), rest: rest.len(), contrasts: contrasts(&top, &rest) });
    } else {
        s.notes.push(format!(
            "Engagement is not measured: only {} post(s) had {MIN_VIEWS}+ views, and at least {MIN_WITH_VIEWS} are needed.",
            rated.len()
        ));
    }

    // When they went up, in the reader's local time.
    let times: Vec<chrono::DateTime<Local>> = posts.iter().filter_map(posted_local).collect();
    if times.len() >= MIN_TIMED {
        let mut by_hour = vec![0usize; 24];
        let mut by_weekday = vec![0usize; 7];
        for t in &times {
            by_hour[t.hour() as usize] += 1;
            by_weekday[t.weekday().num_days_from_monday() as usize] += 1;
        }
        // The three hours holding the most posts, trimmed of empty hours
        // at either end: six posts all at 09 are "09:00–10:00", not a
        // three-hour window that merely contains them.
        let (mut start, most) = (0..24usize)
            .map(|h| (h, (0..3).map(|k| by_hour[(h + k) % 24]).sum::<usize>()))
            .fold((0, 0), |best, cur| if cur.1 > best.1 { cur } else { best });
        let mut len = 3;
        while len > 1 && by_hour[start % 24] == 0 {
            start += 1;
            len -= 1;
        }
        while len > 1 && by_hour[(start + len - 1) % 24] == 0 {
            len -= 1;
        }
        let peak = format!("{:02}:00–{:02}:00 ({most} of {})", start % 24, (start + len) % 24, times.len());
        s.timing = Some(Timing { posts: times.len(), by_hour, by_weekday, peak });
    } else {
        s.notes.push(format!(
            "Posting time is not measured: only {} post(s) have an exact hour, and at least {MIN_TIMED} are needed.",
            times.len()
        ));
    }
    s
}

/// The measurements in plain lines. One rendering for both the model's
/// material and SKILL.md's "Measured" section, so every number a bullet
/// may repeat is written exactly the way the reader will see it.
fn measured_lines(s: &Stats) -> Vec<String> {
    let mut v = vec![
        format!("{} posts by {} author(s)", s.posts, s.authors),
        format!("length: median {} characters (middle half {}–{})", s.chars.median, s.chars.p25, s.chars.p75),
        format!("lines per post: median {} (middle half {}–{}); {}% use line breaks", s.lines.median, s.lines.p25, s.lines.p75, s.line_breaks_pct),
        format!("emoji: {}% of posts have at least one", s.emoji_pct),
        format!(
            "a link card in {}% · a question mark in {}% · @mentions in {}% · #hashtags in {}%",
            s.link_card_pct, s.question_pct, s.mention_pct, s.hashtag_pct
        ),
        format!(
            "media: none {}% · image {}% · video {}%{}",
            s.media_none_pct,
            s.media_image_pct,
            s.media_video_pct,
            s.median_video_seconds.map(|v| format!(" (median video {v} seconds)")).unwrap_or_default()
        ),
        format!("quoting another post: {}%", s.quote_pct),
    ];
    if let Some(e) = &s.engagement {
        v.push(format!(
            "engagement rate, (likes + reposts + replies) / views, over the {} posts with {MIN_VIEWS}+ views: median {}, 75th percentile {}",
            e.posts,
            fmt_rate(e.median_pct),
            fmt_rate(e.p75_pct)
        ));
    }
    if let Some(t) = &s.top_quarter {
        v.push(format!("the top quarter by engagement ({} posts) against the rest ({} posts):", t.top, t.rest));
        for c in &t.contrasts {
            v.push(if c.top.ends_with('%') {
                format!("  - {}: {} of top posts vs {} of the rest", c.feature, c.top, c.rest)
            } else {
                format!("  - {}: {} in top posts vs {} in the rest", c.feature, c.top, c.rest)
            });
        }
    }
    if let Some(t) = &s.timing {
        let hours: Vec<String> = t.by_hour.iter().enumerate().filter(|(_, n)| **n > 0).map(|(h, n)| format!("{h:02}h {n}")).collect();
        let days: Vec<String> = t.by_weekday.iter().enumerate().filter(|(_, n)| **n > 0).map(|(d, n)| format!("{} {n}", WEEKDAYS[d])).collect();
        v.push(format!(
            "posting time, local, over the {} posts with an exact hour: busiest {}; by hour {}; by weekday {}",
            t.posts,
            t.peak,
            hours.join(" · "),
            days.join(" · ")
        ));
    }
    for n in &s.notes {
        v.push(format!("not measured: {n}"));
    }
    v
}

// ---------------------------------------------------------------- examples

/// Up to `MAX_EXAMPLES` real posts: the best by engagement (only posts
/// with enough views can be ranked), at most `PER_AUTHOR` from any one
/// author so one prolific account does not become the skill, then the
/// most recent to fill.
fn pick_examples<'a>(posts: &'a [StoredPost], one_author: bool) -> Vec<&'a StoredPost> {
    let cap = if one_author { usize::MAX } else { PER_AUTHOR };
    let mut ranked: Vec<(f64, &StoredPost)> = posts.iter().filter_map(|p| rate(p).map(|r| (r, p))).collect();
    ranked.sort_by(|a, b| b.0.total_cmp(&a.0));
    let mut per: HashMap<String, usize> = HashMap::new();
    let mut chosen: Vec<&StoredPost> = Vec::new();
    let mut take = |p: &'a StoredPost, chosen: &mut Vec<&'a StoredPost>| {
        let n = per.entry(p.handle.to_lowercase()).or_default();
        if *n < cap && !chosen.iter().any(|c| c.id == p.id) {
            *n += 1;
            chosen.push(p);
        }
    };
    for (_, p) in ranked {
        if chosen.len() >= BEST_EXAMPLES {
            break;
        }
        take(p, &mut chosen);
    }
    let mut recent: Vec<&StoredPost> = posts.iter().collect();
    recent.sort_by_key(|p| std::cmp::Reverse(p.posted_at.unwrap_or(p.last_seen_at)));
    for p in recent {
        if chosen.len() >= MAX_EXAMPLES {
            break;
        }
        take(p, &mut chosen);
    }
    chosen
}

fn date_label(p: &StoredPost) -> String {
    let Some(t) = p.posted_at.and_then(|ms| Local.timestamp_millis_opt(ms).single()) else {
        return "date unknown".into();
    };
    if p.posted_precision == "day" {
        t.format("%-d %b %Y").to_string()
    } else {
        t.format("%-d %b %Y, around %H:00").to_string()
    }
}

fn stat_line(p: &StoredPost) -> String {
    let mut parts = Vec::new();
    for (n, label) in [(p.likes, "likes"), (p.reposts, "reposts"), (p.replies, "replies"), (p.bookmarks, "bookmarks"), (p.views, "views")] {
        if let Some(n) = n {
            parts.push(format!("{n} {label}"));
        }
    }
    if let Some(r) = rate(p) {
        parts.push(format!("engagement {}", fmt_rate(r)));
    }
    parts.join(" · ")
}

fn media_label(p: &StoredPost) -> String {
    p.media.iter().map(|m| m.chars().take(100).collect::<String>()).collect::<Vec<_>>().join(", ")
}

fn saved_label(p: &StoredPost) -> &'static str {
    match (p.bookmarked, p.liked) {
        (true, true) => "bookmarked and liked",
        (true, false) => "bookmarked",
        (false, true) => "liked",
        _ => "",
    }
}

fn render_examples(title: &str, examples: &[&StoredPost]) -> String {
    let mut out = format!(
        "# Examples: {title}\n\nThe real posts this skill was learned from: the best by engagement first (posts with {MIN_VIEWS}+ views, at most {PER_AUTHOR} per author when there are several), then the most recent. For reference only -- borrow the moves, never the words.\n"
    );
    for (i, p) in examples.iter().enumerate() {
        out.push_str(&format!("\n## {}. @{} · {}\n\n", i + 1, p.handle, date_label(p)));
        let stats = stat_line(p);
        if !stats.is_empty() {
            out.push_str(&format!("{stats}\n"));
        }
        let mut extras = Vec::new();
        if !p.media.is_empty() {
            extras.push(format!("Media: {}", media_label(p)));
        }
        if let Some(q) = p.quoted_handle.as_deref().filter(|q| !q.is_empty()) {
            extras.push(format!("Quotes @{q}"));
        }
        if p.card.as_deref().is_some_and(|c| !c.trim().is_empty()) {
            extras.push("Link card".into());
        }
        let saved = saved_label(p);
        if !saved.is_empty() {
            extras.push(format!("You {saved} it"));
        }
        if !extras.is_empty() {
            out.push_str(&format!("{}\n", extras.join(" · ")));
        }
        if !p.url.is_empty() {
            out.push_str(&format!("[Open on {}]({})\n", platform_name(&p.platform), p.url));
        }
        out.push('\n');
        for line in p.text.trim().lines() {
            out.push_str(&format!("> {line}\n").replace("> \n", ">\n"));
        }
    }
    out
}

// ---------------------------------------------------------------- material

/// What the model is shown, and what its tokens stand for.
pub struct Material {
    pub text: String,
    /// "P3" -> the post's id.
    pub tokens: HashMap<String, String>,
}

fn clip(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_string();
    }
    let cut: String = s.chars().take(max).collect();
    format!("{}…", cut.rsplit_once(' ').map(|(a, _)| a).unwrap_or(&cut))
}

fn kind_brief(kind: &str) -> &'static str {
    match kind {
        "taste" => TASTE_SKILL_INSTRUCTIONS,
        "pattern" => PATTERN_SKILL_INSTRUCTIONS,
        "style" => STYLE_SKILL_INSTRUCTIONS,
        _ => VOICE_SKILL_INSTRUCTIONS,
    }
}

/// The measurements, then the posts: best engagement first, then the
/// rest by recency, each with its token, its author's handle (never a
/// display name -- the model needs no names), how it did, its media and
/// its text.
pub fn material(source: &Source, posts: &[StoredPost], stats: &Stats) -> Material {
    let mut order: Vec<&StoredPost> = Vec::new();
    let mut ranked: Vec<(f64, &StoredPost)> = posts.iter().filter_map(|p| rate(p).map(|r| (r, p))).collect();
    ranked.sort_by(|a, b| b.0.total_cmp(&a.0));
    order.extend(ranked.iter().map(|r| r.1));
    let mut rest: Vec<&StoredPost> = posts.iter().filter(|p| rate(p).is_none()).collect();
    rest.sort_by_key(|p| std::cmp::Reverse(p.posted_at.unwrap_or(p.last_seen_at)));
    order.extend(rest);
    order.truncate(MAX_MATERIAL_POSTS);

    let platform = match source.platform.as_str() {
        "" if source.kind == "pattern" => "a collection; each post's handle shows where it is from (LinkedIn profiles look like in/name)".to_string(),
        p => platform_name(p).to_string(),
    };
    let mut text = format!("SKILL KIND: {}\nPLATFORM: {platform}\nSOURCE: {}\n\nMEASURED (counted by code)\n", source.kind, source.label);
    for l in measured_lines(stats) {
        text.push_str(&format!("- {l}\n"));
    }
    text.push_str(&format!(
        "\nPOSTS ({} shown: best engagement first, then the rest, newest first). Cite them by token.\n",
        order.len()
    ));
    let mut tokens = HashMap::new();
    for (i, p) in order.iter().enumerate() {
        let token = format!("P{}", i + 1);
        tokens.insert(token.clone(), p.id.clone());
        let mut head = vec![format!("{token} @{}", p.handle)];
        let saved = saved_label(p);
        if source.kind == "taste" && !saved.is_empty() {
            head.push(saved.into());
        }
        let stats = stat_line(p);
        if !stats.is_empty() {
            head.push(stats);
        }
        if !p.media.is_empty() {
            head.push(format!("media: {}", media_label(p)));
        }
        if let Some(c) = p.card.as_deref().filter(|c| !c.trim().is_empty()) {
            head.push(format!("link card: {}", clip(c.trim(), 120)));
        }
        if let Some(t) = posted_local(p) {
            head.push(format!("posted {} {:02}h", WEEKDAYS[t.weekday().num_days_from_monday() as usize], t.hour()));
        }
        if p.truncated {
            head.push("text cut short on the page".into());
        }
        text.push_str(&format!("\n{}\n", head.join(" · ")));
        for line in clip(p.text.trim(), MAX_POST_CHARS).lines() {
            text.push_str(&format!("    {line}\n"));
        }
        if let Some(q) = p.quoted_handle.as_deref().filter(|q| !q.is_empty()) {
            let qt = p.quoted_text.as_deref().map(|t| clip(&t.replace('\n', " "), 200)).unwrap_or_default();
            text.push_str(&format!("    [quoting @{q}: {qt}]\n"));
        }
    }
    Material { text, tokens }
}

// -------------------------------------------------------------- the prompt

pub const SKILL_INSTRUCTIONS: &str = crate::named_prompt!("skills.skill_instructions", "You turn a set of social posts (from X or LinkedIn; PLATFORM says which) into a writing skill: a short, specific guide that a later step follows when it drafts new posts. You are given MEASURED (figures counted by code), then the posts. Each post has a token (P1, P2, ...), its author's handle, how it did, its media, and its text.\n\nWHAT A GOOD BULLET IS\n- Specific and quotable. Name the move and show it with a few words of real phrasing in quotes: an opening shape like \"Most people think X. They're wrong.\" or a closing shape like \"Bookmark this for later.\" A bullet that would fit any account on any site is too generic: leave it out.\n- Never generic advice: no \"be authentic\", \"add value\", \"use a strong hook\", \"engage your audience\", \"keep it concise\", \"tell a story\". Say WHAT the hook is, how these posts do it, and what makes it land.\n- Quote fragments, not sentences. At most 8 words in any quote. Never reproduce a whole sentence from one author as a template to fill in; describe the move and show it with a fragment. Prefer a pattern several authors share to one author's habit.\n- Grounded. Every bullet cites the tokens of the posts that show it, two or more when the pattern really repeats. Never cite a token you were not shown.\n- Numbers only as given. Use a number only if it appears in MEASURED or in the posts, copied exactly as written there (\"40%\", \"212 characters\"). Never compute, round, add up or estimate a new number. When MEASURED says something was not measured, say nothing numeric about it.\n- Everything countable has already been counted. Your job is what the text means: topics, angles, framing, tone, the kind of hook, what a post promises and how it pays it off.\n- Plain words, to the reader, one or two sentences per bullet.\n- Write the sections named below, 3 to 6 bullets per section. Fewer when the evidence is thin: an empty section is better than a padded one. Do not write sections called \"Measured\" or \"How to use this skill\"; code writes those.\n\n`name`: a short title for the skill, 2 to 5 words. `description`: one line saying what the skill captures and when to use it, starting with \"Use when\".\n\nRespond with one JSON object and nothing else:\n{\"name\": \"...\", \"description\": \"Use when ...\", \"sections\": [\n  {\"title\": \"...\", \"bullets\": [{\"text\": \"...\", \"evidence\": [\"P3\", \"P9\"]}]}\n]}");

pub const TASTE_SKILL_INSTRUCTIONS: &str = crate::named_prompt!("skills.taste_skill_instructions", "THIS SKILL: TASTE. These are other people's posts that the reader bookmarked or liked: what they chose to keep. The skill describes what makes a post worth keeping for THIS reader, so that what they write themselves is something they would save. Sections, in this order:\n1. \"What you save\": the topics, themes and kinds of value (a how-to, a hard-won lesson, a contrarian take, a resource list, a demo...) that recur.\n2. \"Formats that stop you\": shapes and media (threads, lists, a single line, a screenshot, a video, a quote of another post) and what they carry.\n3. \"Hooks and openings\": how the first line earns the rest, with short quoted fragments.\n4. \"What this says about what to post\": concrete moves for the reader's own posts, drawn from the above.");

pub const PATTERN_SKILL_INSTRUCTIONS: &str = crate::named_prompt!("skills.pattern_skill_instructions", "THIS SKILL: PATTERN. These posts were collected as examples of one kind of post. The skill is the recipe for writing one. Sections, in this order:\n1. \"Structure\": the parts these posts have, in order, and how long each runs.\n2. \"Hooks\": the openings that recur, with short quoted fragments.\n3. \"Formats and media\": what is attached and how it is used.\n4. \"Timing\": when they go up, only from MEASURED and the posting times shown; leave it empty if MEASURED says time was not measured.\n5. \"What the best ones do differently\": from the top-quarter comparison in MEASURED and from reading the top posts against the rest.\n6. \"Checklist\": short imperative lines to check a draft against.");

pub const STYLE_SKILL_INSTRUCTIONS: &str = crate::named_prompt!("skills.style_skill_instructions", "THIS SKILL: STYLE. These are one author's posts. The skill describes how they write, so a draft can take on the manner without copying the words. Sections, in this order:\n1. \"Voice\": register, stance, rhythm, person, how they address the reader.\n2. \"Structure\": how a post is built, from the first line to the last.\n3. \"Signature moves\": the recurring devices that make a post recognisably theirs, each shown with a short fragment.\n4. \"Never\": what they do not do: words, formats or moves absent from their posts that a generic writer would reach for.");

pub const VOICE_SKILL_INSTRUCTIONS: &str = crate::named_prompt!("skills.voice_skill_instructions", "THIS SKILL: VOICE. These are the reader's own posts. The skill describes how they write, so drafts sound like them. Sections, in this order:\n1. \"Voice\": register, stance, rhythm, person, how they address the reader.\n2. \"Structure\": how their posts are built, from the first line to the last.\n3. \"Signature moves\": recurring devices, each shown with a short fragment.\n4. \"What works for you\": from the top-quarter comparison in MEASURED and from reading their best posts against the rest.\n5. \"Never\": what they do not do that a generic writer would.");

// ------------------------------------------------------------------ verify

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct Bullet {
    pub text: String,
    /// Post ids, from the tokens the model cited and was really shown.
    pub posts: Vec<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct Section {
    pub title: String,
    pub bullets: Vec<Bullet>,
}

#[derive(Clone, Debug, Default)]
pub struct Verified {
    pub name: String,
    pub description: String,
    pub sections: Vec<Section>,
    pub dropped: Vec<String>,
}

fn token_re() -> &'static regex::Regex {
    static RE: OnceLock<regex::Regex> = OnceLock::new();
    RE.get_or_init(|| regex::Regex::new(r"\bP\d+\b").unwrap())
}

/// One line, tokens taken out ("(P3, P9)" belongs in evidence, not text).
/// First whole citation groups -- "(P1, P2 and P3)", "[P4]" -- then any
/// token left standing alone, then the brackets that held nothing else.
fn clean_line(s: &str) -> String {
    static GROUP: OnceLock<regex::Regex> = OnceLock::new();
    static EMPTY: OnceLock<regex::Regex> = OnceLock::new();
    let group = GROUP.get_or_init(|| regex::Regex::new(r"\s*[(\[]\s*(?:P\d+|[,;/&]|and|\s)+[)\]]").unwrap());
    let empty = EMPTY.get_or_init(|| regex::Regex::new(r"\s*[(\[][\s,;/&]*[)\]]").unwrap());
    let s = group.replace_all(s, "");
    let s = token_re().replace_all(&s, "");
    let s = empty.replace_all(&s, "");
    s.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .replace(" .", ".")
        .replace(" ,", ",")
        .replace(" )", ")")
        .trim_matches(|c: char| c == ',' || c == ';' || c.is_whitespace())
        .to_string()
}

/// The longest quoted stretch in a bullet, in words: "..." and “...”.
fn longest_quote(s: &str) -> usize {
    let re = {
        static RE: OnceLock<regex::Regex> = OnceLock::new();
        RE.get_or_init(|| regex::Regex::new(r#""([^"]+)"|“([^”]+)”"#).unwrap())
    };
    re.captures_iter(s)
        .filter_map(|c| c.get(1).or_else(|| c.get(2)))
        .map(|m| m.as_str().split_whitespace().count())
        .max()
        .unwrap_or(0)
}

/// Checks the model's skill against the material it was given. What fails
/// is dropped and named, never half-kept.
pub fn verify(raw: &str, m: &Material) -> Result<Verified, String> {
    #[derive(Deserialize, Default)]
    #[serde(default)]
    struct RawBullet {
        text: String,
        evidence: serde_json::Value,
    }
    #[derive(Deserialize, Default)]
    #[serde(default)]
    struct RawSection {
        title: String,
        bullets: Vec<RawBullet>,
    }
    #[derive(Deserialize, Default)]
    #[serde(default)]
    struct RawSkill {
        name: String,
        description: String,
        sections: Vec<RawSection>,
    }
    let start = raw.find('{').unwrap_or(0);
    let end = raw.rfind('}').map(|i| i + 1).unwrap_or(raw.len());
    let parsed: RawSkill =
        serde_json::from_str(raw.get(start..end).unwrap_or("")).map_err(|e| format!("The model's answer could not be read as a skill: {e}"))?;
    let mut v = Verified::default();

    v.name = clip(&clean_line(&parsed.name), 60);
    if let Some(n) = crate::portrait::invented_number(&v.name, &m.text) {
        v.dropped.push(format!("the name \"{}\": states {n}, which was never measured", v.name));
        v.name.clear();
    }
    v.description = clip(&clean_line(&parsed.description), 300);
    if let Some(n) = crate::portrait::invented_number(&v.description, &m.text) {
        v.dropped.push(format!("the description \"{}\": states {n}, which was never measured", v.description));
        v.description.clear();
    }

    let mut seen_titles = HashSet::new();
    let mut seen_bullets = HashSet::new();
    for (si, sec) in parsed.sections.into_iter().enumerate() {
        let title = clip(&clean_line(&sec.title).trim_end_matches(':').to_string(), 60);
        if si >= MAX_SECTIONS {
            v.dropped.push(format!("section \"{title}\": beyond the {MAX_SECTIONS}-section cap"));
            continue;
        }
        if title.is_empty() {
            v.dropped.push("a section without a title".into());
            continue;
        }
        let bare = title.to_lowercase();
        if bare == MEASURED.to_lowercase() || bare == HOW_TO_USE.to_lowercase() {
            v.dropped.push(format!("section \"{title}\": code writes that one"));
            continue;
        }
        if !seen_titles.insert(bare) {
            v.dropped.push(format!("section \"{title}\": a second section by that name"));
            continue;
        }
        let mut kept = Vec::new();
        for b in sec.bullets {
            let text = clip(&clean_line(&b.text), 500);
            if text.is_empty() {
                continue;
            }
            let ev = b.evidence.to_string();
            let mut seen = HashSet::new();
            let posts: Vec<String> = token_re()
                .find_iter(&ev)
                .map(|t| t.as_str().to_string())
                .filter(|t| seen.insert(t.clone()))
                .filter_map(|t| m.tokens.get(&t).cloned())
                .collect();
            if posts.is_empty() {
                v.dropped.push(format!("[{title}] \"{text}\": cites no post it was shown"));
                continue;
            }
            if let Some(n) = crate::portrait::invented_number(&text, &m.text) {
                v.dropped.push(format!("[{title}] \"{text}\": states {n}, which was never measured"));
                continue;
            }
            let q = longest_quote(&text);
            if q > MAX_QUOTE_WORDS {
                v.dropped.push(format!("[{title}] \"{text}\": quotes {q} words, a whole sentence used as a template"));
                continue;
            }
            if !seen_bullets.insert(norm_text(&text)) {
                continue;
            }
            if kept.len() >= MAX_BULLETS {
                v.dropped.push(format!("[{title}] \"{text}\": beyond the {MAX_BULLETS}-bullet cap"));
                continue;
            }
            kept.push(Bullet { text, posts });
        }
        if !kept.is_empty() {
            v.sections.push(Section { title, bullets: kept });
        }
    }
    if v.sections.is_empty() {
        return Err(format!("Nothing the model wrote survived the checks ({} dropped): {}", v.dropped.len(), v.dropped.join("; ")));
    }
    Ok(v)
}

// ------------------------------------------------------------------- write

/// The sections of an existing SKILL.md whose heading ends in "(pinned)":
/// (title without the mark, the whole block verbatim). The block runs to
/// the next heading of the same or a higher level.
pub fn pinned_sections(old: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut cur: Option<(String, Vec<&str>)> = None;
    let mut fence = false;
    let flush = |cur: &mut Option<(String, Vec<&str>)>, out: &mut Vec<(String, String)>| {
        if let Some((title, lines)) = cur.take() {
            out.push((title, lines.join("\n").trim_end().to_string()));
        }
    };
    for line in body_of(old).lines() {
        if line.trim_start().starts_with("```") {
            fence = !fence;
        }
        let heading = !fence && (line.starts_with("## ") || line.starts_with("# "));
        if heading {
            flush(&mut cur, &mut out);
            if let Some(h) = line.strip_prefix("## ") {
                let h = h.trim();
                if h.to_lowercase().ends_with("(pinned)") {
                    let title = h.get(..h.len() - "(pinned)".len()).unwrap_or("").trim().to_string();
                    cur = Some((title, vec![line]));
                }
            }
            continue;
        }
        if let Some((_, lines)) = cur.as_mut() {
            lines.push(line);
        }
    }
    flush(&mut cur, &mut out);
    out
}

/// A SKILL.md without its frontmatter.
fn body_of(md: &str) -> &str {
    md.strip_prefix("---\n").and_then(|rest| rest.find("\n---\n").map(|i| &rest[i + 5..])).unwrap_or(md)
}

/// The `version:` an existing SKILL.md was written as.
fn frontmatter_version(md: &str) -> i64 {
    let Some(rest) = md.strip_prefix("---\n") else { return 0 };
    let head = rest.split("\n---").next().unwrap_or("");
    head.lines().find_map(|l| l.strip_prefix("version:")).and_then(|v| v.trim().parse().ok()).unwrap_or(0)
}

/// A YAML double-quoted string: one line, quotes and backslashes escaped.
fn yaml_str(s: &str) -> String {
    let one = s.split_whitespace().collect::<Vec<_>>().join(" ");
    format!("\"{}\"", one.replace('\\', "\\\\").replace('"', "\\\""))
}

fn how_to_use(source: &Source) -> String {
    let what = match source.kind.as_str() {
        "taste" => "These are other people's posts that you chose to keep. Use this skill when drafting a post of your own, to check it against what you yourself find worth saving: the topics, formats and openings above.".to_string(),
        "pattern" => format!("Use this skill when writing a post like the ones in \"{}\": follow the structure, lean on what the best ones do differently, and check the draft against the checklist.", source.label),
        "style" => format!("Use this skill to write in the manner of {}: the voice, structure and moves above -- never their sentences.", source.label),
        _ => "Use this skill when drafting as yourself, so the draft sounds like you and leans on what has worked for you.".to_string(),
    };
    format!(
        "{what}\n\nBorrow the moves, never the words: examples.md holds the posts it was learned from, for reference only. The numbers under Measured were counted from the posts, not estimated.\n\nTo keep your own edits through a recompile, add \"(pinned)\" to the end of a section's heading: that section is carried over word for word."
    )
}

fn section_block(s: &Section) -> String {
    let mut out = format!("## {}\n", s.title);
    for b in &s.bullets {
        let n = b.posts.len();
        out.push_str(&format!("\n- {} _(seen in {n} post{})_", b.text, if n == 1 { "" } else { "s" }));
    }
    out
}

fn measured_block(s: &Stats) -> String {
    let mut out = format!("## {MEASURED}\n\nCounted by code from the posts, never estimated.\n");
    for l in measured_lines(s) {
        out.push_str(&format!("\n{}- {}", if l.starts_with("  ") { "  " } else { "" }, l.trim_start().trim_start_matches("- ")));
    }
    out
}

/// The section blocks, with the reader's pinned sections put back: one
/// that matches a new section by title takes its place, verbatim; one
/// that matches none is kept, just before the measurements.
fn with_pins(mut blocks: Vec<(String, String)>, pins: &[(String, String)]) -> Vec<(String, String)> {
    for (title, block) in pins {
        if let Some(b) = blocks.iter_mut().find(|(t, _)| t.eq_ignore_ascii_case(title)) {
            b.1 = block.clone();
        } else {
            let at = blocks.iter().position(|(t, _)| t == MEASURED).unwrap_or(blocks.len());
            blocks.insert(at, (title.clone(), block.clone()));
        }
    }
    blocks
}

fn write_file(path: &Path, content: &str) -> Result<(), String> {
    let tmp = path.with_extension("writing");
    std::fs::write(&tmp, content).map_err(|e| format!("could not write {}: {e}", path.display()))?;
    std::fs::rename(&tmp, path).map_err(|e| format!("could not write {}: {e}", path.display()))
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct CompileReport {
    pub id: String,
    pub name: String,
    pub folder: String,
    pub version: i64,
    pub posts: usize,
    pub sections: usize,
    pub bullets: usize,
    /// Pinned sections carried over from the previous SKILL.md.
    pub pinned: usize,
    pub dropped: Vec<String>,
}

type ModelFn<'a> = &'a dyn Fn(&str, &str) -> Result<String, String>;

/// The whole compile, with the model passed in and the skills folder
/// given, so it runs offline in a test and into a scratch folder in a
/// live run. Nothing is written unless the model's skill survives the
/// checks: a failed compile leaves the previous version untouched.
pub fn compile_with(storage: &Storage, kind: &str, key: &str, root: &Path, now: i64, model: ModelFn) -> Result<CompileReport, String> {
    let (source, posts) = gather(storage, kind, key)?;
    let stats = measure(&posts);
    let m = material(&source, &posts, &stats);
    let system = format!("{SKILL_INSTRUCTIONS}\n\n{}", kind_brief(&source.kind));
    let raw = model(&system, &m.text)?;
    let v = verify(&raw, &m)?;

    let slug = slug_for(&source);
    let dir = root.join(&slug);
    std::fs::create_dir_all(dir.join("versions")).map_err(|e| format!("could not create {}: {e}", dir.display()))?;
    let skill_path = dir.join("SKILL.md");
    let old = std::fs::read_to_string(&skill_path).ok();
    let row_version: i64 = storage.with_conn(|c| {
        c.query_row("SELECT version FROM skills WHERE id = ?1", [&slug], |r| r.get(0)).optional().ok().flatten().unwrap_or(0)
    });
    let old_version = row_version.max(old.as_deref().map(frontmatter_version).unwrap_or(0));
    let pins = old.as_deref().map(pinned_sections).unwrap_or_default();
    if let Some(old) = &old {
        // Kept before it is replaced: a recompile never loses a version.
        write_file(&dir.join("versions").join(format!("SKILL.{}.md", old_version.max(1))), old)?;
    }
    let version = old_version + 1;

    let title = if v.name.is_empty() { source.label.clone() } else { v.name.clone() };
    let description = if v.description.is_empty() {
        format!("Use when drafting a post that should draw on {}.", source.label)
    } else {
        v.description.clone()
    };
    let compiled_at = Local
        .timestamp_millis_opt(now)
        .single()
        .map(|t| t.to_rfc3339_opts(chrono::SecondsFormat::Secs, false))
        .unwrap_or_default();

    let mut blocks: Vec<(String, String)> = v.sections.iter().map(|s| (s.title.clone(), section_block(s))).collect();
    blocks.push((MEASURED.into(), measured_block(&stats)));
    blocks.push((HOW_TO_USE.into(), format!("## {HOW_TO_USE}\n\n{}", how_to_use(&source))));
    let blocks = with_pins(blocks, &pins);
    let skill_md = format!(
        "---\nname: {slug}\ndescription: {}\nkind: {}\nsource: {}\ncompiled_at: {compiled_at}\nposts: {}\nversion: {version}\n---\n\n# {title}\n\n{description}\n\n{}\n",
        yaml_str(&description),
        source.kind,
        yaml_str(&source.label),
        posts.len(),
        blocks.into_iter().map(|b| b.1).collect::<Vec<_>>().join("\n\n")
    );

    let examples = pick_examples(&posts, matches!(source.kind.as_str(), "style" | "voice") || stats.authors <= 1);
    let evidence: Vec<serde_json::Value> = v
        .sections
        .iter()
        .flat_map(|s| s.bullets.iter().map(move |b| serde_json::json!({ "section": s.title, "bullet": b.text, "posts": b.posts })))
        .collect();
    let stats_json = serde_json::json!({
        "kind": source.kind,
        "source": source,
        "compiled_at": compiled_at,
        "version": version,
        "posts": posts.len(),
        "stats": stats,
        "examples": examples.iter().map(|p| &p.id).collect::<Vec<_>>(),
        "evidence": evidence,
        "dropped": v.dropped,
    });
    write_file(&skill_path, &skill_md)?;
    write_file(&dir.join("examples.md"), &render_examples(&title, &examples))?;
    write_file(&dir.join("stats.json"), &serde_json::to_string_pretty(&stats_json).unwrap_or_default())?;

    let source_json = serde_json::to_string(&source).unwrap_or_else(|_| "{}".into());
    storage.with_conn(|c| {
        c.execute(
            "INSERT INTO skills (id, kind, name, folder, source, version, posts, compiled_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?8)
             ON CONFLICT(id) DO UPDATE SET name = excluded.name, folder = excluded.folder, source = excluded.source,
                version = excluded.version, posts = excluded.posts, compiled_at = excluded.compiled_at, updated_at = excluded.updated_at",
            params![slug, source.kind, title, slug, source_json, version, posts.len() as i64, now],
        )
        .map_err(|e| format!("could not record the skill: {e}"))
    })?;

    Ok(CompileReport {
        id: slug,
        name: title,
        folder: dir.display().to_string(),
        version,
        posts: posts.len(),
        sections: v.sections.len(),
        bullets: v.sections.iter().map(|s| s.bullets.len()).sum(),
        pinned: pins.len(),
        dropped: v.dropped,
    })
}

// ------------------------------------------------------------ the app side

#[derive(Clone, Debug, Serialize)]
pub struct SkillRow {
    pub id: String,
    pub kind: String,
    pub name: String,
    pub folder: String,
    pub source: Source,
    pub version: i64,
    pub posts: i64,
    pub compiled_at: i64,
    pub updated_at: i64,
    /// A recompile is running for it right now.
    pub compiling: bool,
}

#[derive(Clone, Debug, Serialize, Default)]
pub struct SkillFiles {
    pub skill_md: String,
    pub examples_md: String,
    pub stats_json: String,
}

/// Which compiles are running, by skill id: one at a time per skill, so
/// two clicks do not race to write the same folder.
fn compiling() -> &'static Mutex<HashSet<String>> {
    static SET: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
    SET.get_or_init(|| Mutex::new(HashSet::new()))
}

pub fn list(storage: &Storage) -> Vec<SkillRow> {
    let running = compiling().lock().map(|s| s.clone()).unwrap_or_default();
    storage.with_conn(|c| {
        c.prepare("SELECT id, kind, name, folder, source, version, posts, compiled_at, updated_at FROM skills ORDER BY updated_at DESC")
            .and_then(|mut s| {
                s.query_map([], |r| {
                    let id: String = r.get(0)?;
                    let source: String = r.get(4)?;
                    Ok(SkillRow {
                        compiling: running.contains(&id),
                        id,
                        kind: r.get(1)?,
                        name: r.get(2)?,
                        folder: r.get(3)?,
                        source: serde_json::from_str(&source).unwrap_or_default(),
                        version: r.get(5)?,
                        posts: r.get(6)?,
                        compiled_at: r.get(7)?,
                        updated_at: r.get(8)?,
                    })
                })
                .map(|rows| rows.filter_map(Result::ok).collect())
            })
            .unwrap_or_default()
    })
}

/// The folder a skill row names, only ever directly under `root`.
fn folder_of(storage: &Storage, root: &Path, id: &str) -> Result<PathBuf, String> {
    let folder: Option<String> =
        storage.with_conn(|c| c.query_row("SELECT folder FROM skills WHERE id = ?1", [id], |r| r.get(0)).optional().ok().flatten());
    let folder = folder.ok_or_else(|| format!("There is no skill {id:?}."))?;
    if folder.is_empty() || !folder.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
        return Err(format!("The skill {id:?} names an unexpected folder."));
    }
    Ok(root.join(folder))
}

pub fn read(storage: &Storage, root: &Path, id: &str) -> Result<SkillFiles, String> {
    let dir = folder_of(storage, root, id)?;
    let get = |f: &str| std::fs::read_to_string(dir.join(f)).unwrap_or_default();
    Ok(SkillFiles { skill_md: get("SKILL.md"), examples_md: get("examples.md"), stats_json: get("stats.json") })
}

/// The skill, its earlier versions and its row, gone. The posts stay.
pub fn delete(storage: &Storage, root: &Path, id: &str) -> Result<(), String> {
    let dir = folder_of(storage, root, id)?;
    if dir.exists() {
        std::fs::remove_dir_all(&dir).map_err(|e| format!("could not remove {}: {e}", dir.display()))?;
    }
    storage.with_conn(|c| {
        let _ = c.execute("DELETE FROM skills WHERE id = ?1", [id]);
    });
    Ok(())
}

/// The reader rewrote one section in Studio. It is replaced in SKILL.md
/// and its heading marked "(pinned)", so every later recompile keeps it
/// word for word (`pinned_sections`). The two sections code writes --
/// Measured and How to use this skill -- are not the reader's to pin.
pub fn save_section(storage: &Storage, root: &Path, id: &str, title: &str, body: &str) -> Result<(), String> {
    let title = title.trim().trim_end_matches("(pinned)").trim();
    if title.is_empty() || title.eq_ignore_ascii_case(MEASURED) || title.eq_ignore_ascii_case(HOW_TO_USE) {
        return Err("That section is written by Smart Jelly and cannot be edited.".into());
    }
    let path = folder_of(storage, root, id)?.join("SKILL.md");
    let old = std::fs::read_to_string(&path).map_err(|e| format!("could not read the skill: {e}"))?;
    let block = format!("## {title} (pinned)\n\n{}", body.trim());
    let mut out: Vec<String> = Vec::new();
    let mut skipping = false;
    let mut replaced = false;
    let mut fence = false;
    for line in old.lines() {
        if line.trim_start().starts_with("```") {
            fence = !fence;
        }
        if !fence && line.starts_with("## ") {
            let h = line[3..].trim();
            let h = h.strip_suffix("(pinned)").unwrap_or(h).trim();
            if h.eq_ignore_ascii_case(title) {
                out.push(block.clone());
                out.push(String::new());
                skipping = true;
                replaced = true;
                continue;
            }
            skipping = false;
        }
        if !skipping {
            out.push(line.to_string());
        }
    }
    if !replaced {
        return Err(format!("There is no section called {title:?} in this skill."));
    }
    write_file(&path, &(out.join("\n").trim_end().to_string() + "\n"))?;
    storage.with_conn(|c| {
        let _ = c.execute("UPDATE skills SET updated_at = ?2 WHERE id = ?1", params![id, crate::jobs::now_ms()]);
    });
    Ok(())
}

/// A skill by its name, id or kind, for Ask Jelly and voice
/// (`studio_skill`): the first whose name or id contains the words, else
/// the one of that kind ("voice", "taste").
pub fn find(storage: &Storage, words: &str) -> Option<SkillRow> {
    let w = words.trim().to_lowercase();
    if w.is_empty() {
        return None;
    }
    let rows = list(storage);
    rows.iter()
        .find(|r| r.name.to_lowercase() == w || r.id == w)
        .or_else(|| rows.iter().find(|r| r.name.to_lowercase().contains(&w) || w.contains(&r.name.to_lowercase())))
        .or_else(|| rows.iter().find(|r| w.contains(&r.kind)))
        .cloned()
}

/// The skill's folder on disk, for "Open folder".
pub fn folder(storage: &Storage, root: &Path, id: &str) -> Result<PathBuf, String> {
    folder_of(storage, root, id)
}

/// Earlier versions kept in `versions/`, newest first.
pub fn versions(storage: &Storage, root: &Path, id: &str) -> Vec<i64> {
    let Ok(dir) = folder_of(storage, root, id) else { return Vec::new() };
    let mut v: Vec<i64> = std::fs::read_dir(dir.join("versions"))
        .map(|rd| {
            rd.filter_map(Result::ok)
                .filter_map(|e| {
                    let n = e.file_name().to_string_lossy().to_string();
                    n.strip_prefix("SKILL.")?.strip_suffix(".md")?.parse::<i64>().ok()
                })
                .collect()
        })
        .unwrap_or_default();
    v.sort_unstable_by(|a, b| b.cmp(a));
    v
}

pub fn compile_now(app: &tauri::AppHandle, kind: &str, key: &str) -> Result<CompileReport, String> {
    use tauri::Manager;
    let storage = app.state::<Storage>();
    let r = compile_with(&storage, kind, key, &skills_dir(), crate::jobs::now_ms(), &|system, material| {
        crate::deliberation::compile_skill(system, material).map_err(|e| e.0)
    })?;
    println!(
        "[skills] {} v{}: {} section(s), {} bullet(s) from {} post(s); {} pinned kept, {} dropped",
        r.id,
        r.version,
        r.sections,
        r.bullets,
        r.posts,
        r.pinned,
        r.dropped.len()
    );
    for d in &r.dropped {
        println!("[skills]   dropped: {d}");
    }
    Ok(r)
}

/// Checks there is something to compile -- so "no posts of your own yet"
/// comes back at once -- then compiles on its own thread and announces
/// "skills-changed" with the outcome when it is done.
pub fn compile_soon(app: &tauri::AppHandle, kind: &str, key: &str) -> Result<(), String> {
    use tauri::Manager;
    let (source, _) = gather(&app.state::<Storage>(), kind, key)?;
    let id = slug_for(&source);
    if !compiling().lock().map(|mut s| s.insert(id.clone())).unwrap_or(false) {
        return Err("That skill is already being compiled.".into());
    }
    let app = app.clone();
    let (kind, key) = (kind.to_string(), source.key.clone());
    std::thread::spawn(move || {
        let result = compile_now(&app, &kind, &key);
        if let Ok(mut s) = compiling().lock() {
            s.remove(&id);
        }
        let payload = match &result {
            Ok(r) => serde_json::json!({ "id": r.id, "ok": true, "version": r.version, "dropped": r.dropped.len() }),
            Err(e) => {
                println!("[skills] {id}: {e}");
                serde_json::json!({ "id": id, "ok": false, "error": e })
            }
        };
        use tauri::Emitter;
        let _ = app.emit("skills-changed", payload);
    });
    Ok(())
}

/// Every named prompt in this file, for the registry test.
#[cfg(test)]
pub(crate) fn named_prompts() -> Vec<String> {
    vec![SKILL_INSTRUCTIONS.to_string(), TASTE_SKILL_INSTRUCTIONS.to_string(), PATTERN_SKILL_INSTRUCTIONS.to_string(), STYLE_SKILL_INSTRUCTIONS.to_string(), VOICE_SKILL_INSTRUCTIONS.to_string()]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at_local(day: u32, hour: u32) -> i64 {
        Local.with_ymd_and_hms(2026, 10, day, hour, 0, 0).unwrap().timestamp_millis()
    }

    fn sp(i: usize, handle: &str, text: &str) -> StoredPost {
        StoredPost {
            platform: "x".into(),
            headline: None,
            id: format!("x:{i}"),
            url: format!("https://x.com/{handle}/status/{i}"),
            handle: handle.into(),
            author: String::new(),
            verified: false,
            text: text.into(),
            truncated: false,
            replying_to: None,
            posted_at: None,
            posted_precision: "day".into(),
            replies: None,
            reposts: None,
            likes: None,
            bookmarks: None,
            views: None,
            media: vec![],
            card: None,
            quoted_handle: None,
            quoted_text: None,
            bookmarked: false,
            liked: false,
            is_mine: false,
            first_seen_at: 1_000 + i as i64,
            last_seen_at: 1_000 + i as i64,
        }
    }

    /// Sixteen invented posts by five invented authors. The first four do
    /// best (10% engagement) and all carry a video; four more carry an
    /// image; ten have an exact hour, on a Monday.
    fn sixteen() -> Vec<StoredPost> {
        (0..16)
            .map(|i| {
                let text = if i % 2 == 0 { format!("Point one\nPoint two {i}") } else { format!("Is this the question {i}?") };
                let text = match i {
                    0 | 4 | 8 | 12 => format!("{text} 🔥"),
                    _ => text,
                };
                let text = match i {
                    1 => format!("{text} with @someone"),
                    3 => format!("{text} #rust"),
                    5 => format!("{text} #1 and a&#39;b"),
                    _ => text,
                };
                let mut p = sp(i, &format!("author{}", i % 5), &text);
                p.views = Some(1000);
                p.likes = Some(if i < 4 { 100 } else { 10 + i as i64 });
                p.media = match i {
                    0..=3 => vec!["video 30s".into()],
                    4..=7 => vec!["image".into()],
                    _ => vec![],
                };
                if i < 10 {
                    p.posted_at = Some(at_local(5, if i < 6 { 9 } else { 14 }));
                    p.posted_precision = "hour".into();
                }
                p
            })
            .collect()
    }

    #[test]
    fn what_can_be_counted_is_counted() {
        let s = measure(&sixteen());
        assert_eq!((s.posts, s.authors), (16, 5));
        assert_eq!(s.line_breaks_pct, 50);
        assert_eq!(s.question_pct, 50);
        assert_eq!(s.emoji_pct, 25);
        assert_eq!(s.mention_pct, 6, "one of sixteen");
        assert_eq!(s.hashtag_pct, 6, "#rust is a tag; #1 and an escaped quote are not");
        assert_eq!((s.media_video_pct, s.media_image_pct, s.media_none_pct), (25, 25, 50));
        assert_eq!(s.median_video_seconds, Some(30));
        assert_eq!(s.lines.median, 2);
        let e = s.engagement.as_ref().expect("16 posts with views is enough");
        assert_eq!((e.posts, e.median_pct, e.p75_pct), (16, 2.2, 2.5));
        // The top quarter is the four 10% posts, every one a video.
        let t = s.top_quarter.as_ref().unwrap();
        assert_eq!((t.top, t.rest), (4, 12));
        let video = t.contrasts.iter().find(|c| c.feature == "video").unwrap();
        assert_eq!((video.top.as_str(), video.rest.as_str()), ("100%", "0%"));
        let image = t.contrasts.iter().find(|c| c.feature == "an image").unwrap();
        assert_eq!((image.top.as_str(), image.rest.as_str()), ("0%", "33%"));
        // Ten exact hours: six at 09, four at 14, all on a Monday.
        let tm = s.timing.as_ref().expect("ten exact hours is enough");
        assert_eq!((tm.posts, tm.by_hour[9], tm.by_hour[14], tm.by_weekday[0]), (10, 6, 4, 10));
        assert_eq!(tm.peak, "09:00–10:00 (6 of 10)");
        assert!(s.notes.is_empty(), "{:?}", s.notes);
        let lines = measured_lines(&s).join("\n");
        assert!(lines.contains("video: 100% of top posts vs 0% of the rest"), "{lines}");
        assert!(lines.contains("median 2.2%, 75th percentile 2.5%"), "{lines}");
        assert_eq!(spread(vec![5, 1, 3, 2, 4]), Spread { median: 3, p25: 2, p75: 4 });
    }

    #[test]
    fn a_small_sample_is_called_small_not_given_a_number() {
        let few: Vec<StoredPost> = sixteen().into_iter().take(8).collect();
        let s = measure(&few);
        assert!(s.engagement.is_none() && s.top_quarter.is_none(), "8 posts with views is under {MIN_WITH_VIEWS}");
        assert!(s.timing.is_none(), "8 exact hours is under {MIN_TIMED}");
        assert_eq!(s.notes.len(), 2, "{:?}", s.notes);
        let lines = measured_lines(&s).join("\n");
        assert!(lines.contains("Engagement is not measured: only 8 post(s) had 500+ views"), "{lines}");
        assert!(lines.contains("Posting time is not measured: only 8 post(s) have an exact hour"), "{lines}");
        assert!(!lines.contains("median video") || lines.contains("median video 30 seconds"));
        assert!(!lines.contains("busiest") && !lines.contains("percentile"), "{lines}");
    }

    #[test]
    fn examples_favour_engagement_but_never_one_author() {
        let mut posts = sixteen();
        // A prolific author with the four best posts of all.
        for i in 0..4 {
            let mut p = sp(100 + i, "loud_one", &format!("Loud post {i}"));
            p.views = Some(5000);
            p.likes = Some(4000);
            posts.push(p);
        }
        let ex = pick_examples(&posts, false);
        assert_eq!(ex.len(), 6 * PER_AUTHOR, "six authors, two each: the cap holds even short of {MAX_EXAMPLES}");
        assert_eq!(ex.iter().filter(|p| p.handle == "loud_one").count(), PER_AUTHOR);
        assert_eq!(ex[0].handle, "loud_one", "the best goes first");
        // One author's own skill: the cap does not apply.
        let mine: Vec<StoredPost> = (0..6).map(|i| sp(i, "me", &format!("Mine {i}"))).collect();
        assert_eq!(pick_examples(&mine, true).len(), 6);
    }

    fn material_for(posts: &[StoredPost]) -> Material {
        let source = Source { kind: "taste".into(), key: String::new(), label: "what you bookmark and like on X".into(), platform: "x".into() };
        material(&source, posts, &measure(posts))
    }

    #[test]
    fn the_gate_drops_invented_numbers_uncited_bullets_and_lifted_sentences() {
        let m = material_for(&sixteen());
        assert!(m.text.contains("P1 @author"), "{}", m.text);
        assert!(m.tokens.contains_key("P16") && !m.tokens.contains_key("P17"));
        let raw = r#"Here it is: {"name": "What you keep", "description": "Use when drafting a post you would save.", "sections": [
            {"title": "Formats that stop you", "bullets": [
                {"text": "Video carries the posts you keep: 100% of top posts vs 0% of the rest (P1, P2 and P3).", "evidence": ["P1", "P2", "P99"]},
                {"text": "Video lifts engagement by 73%.", "evidence": ["P1"]},
                {"text": "Questions as openers.", "evidence": ["P99"]},
                {"text": "Short lists.", "evidence": []},
                {"text": "Open with \"this is exactly the sentence I want to copy word for word into every post I write\".", "evidence": ["P3"]}
            ]},
            {"title": "Measured", "bullets": [{"text": "Mine.", "evidence": ["P1"]}]}
        ]}"#;
        let v = verify(raw, &m).unwrap();
        assert_eq!(v.sections.len(), 1);
        let b = &v.sections[0].bullets;
        assert_eq!(b.len(), 1, "{:?}", v.dropped);
        assert_eq!(b[0].posts.len(), 2, "the unknown P99 is ignored");
        assert_eq!(b[0].text, "Video carries the posts you keep: 100% of top posts vs 0% of the rest.", "tokens are evidence, not text");
        assert_eq!(clean_line("Open with a result [P4], then how (P1,P2, P3); (see P9)."), "Open with a result, then how; (see).");
        let d = v.dropped.join("\n");
        assert!(d.contains("states 73%"), "{d}");
        assert_eq!(d.matches("cites no post it was shown").count(), 2, "{d}");
        assert!(d.contains("quotes 17 words"), "{d}");
        assert!(d.contains("code writes that one"), "{d}");
        // Nothing left: a clear error, nothing written.
        let bad = r#"{"name": "x", "sections": [{"title": "Hooks", "bullets": [{"text": "Hooks.", "evidence": ["P400"]}]}]}"#;
        assert!(verify(bad, &m).unwrap_err().contains("survived"));
        assert!(verify("not json", &m).is_err());
    }

    fn put(storage: &Storage, p: &StoredPost) {
        storage.with_conn(|c| {
            c.execute(
                "INSERT INTO social_posts (id, platform, url, handle, author, text, posted_at, posted_precision, likes, reposts, replies, views,
                        media, bookmarked, liked, is_mine, first_seen_at, last_seen_at)
                 VALUES (?1, ?16, ?2, ?3, ?17, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?15)",
                params![
                    p.id, p.url, p.handle, p.text, p.posted_at, p.posted_precision, p.likes, p.reposts, p.replies, p.views,
                    serde_json::to_string(&p.media).unwrap(), p.bookmarked, p.liked, p.is_mine, p.last_seen_at,
                    if p.platform.is_empty() { "x" } else { p.platform.as_str() }, p.author
                ],
            )
            .unwrap();
        });
    }

    fn seeded() -> Storage {
        let storage = Storage::in_memory_for_tests();
        for mut p in sixteen() {
            p.bookmarked = p.handle != "author4";
            p.liked = p.handle == "author4";
            put(&storage, &p);
        }
        storage
    }

    fn scratch() -> PathBuf {
        let d = std::env::temp_dir().join(format!("jelly_skills_test_{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn answer(hook: &str) -> String {
        serde_json::json!({
            "name": "What you keep",
            "description": "Use when drafting a post you would \"save\" yourself.\nOne line.",
            "sections": [
                {"title": "What you save", "bullets": [{"text": "Two-point breakdowns of one idea.", "evidence": ["P1", "P5"]}]},
                {"title": "Hooks and openings", "bullets": [{"text": hook, "evidence": ["P2"]}]}
            ]
        })
        .to_string()
    }

    /// Taste and voice are per platform: a LinkedIn voice is learned only
    /// from LinkedIn posts, into its own folder, and X's are untouched.
    #[test]
    fn linkedin_skills_keep_to_linkedin() {
        let storage = seeded();
        for mut p in sixteen() {
            p.id = format!("li:{}", p.id);
            p.platform = "linkedin".into();
            p.handle = "in/me-here".into();
            p.author = "Me Here".into();
            p.text = format!("{} on linkedin", p.text);
            p.bookmarked = false;
            p.liked = false;
            p.is_mine = true;
            put(&storage, &p);
        }
        let root = scratch();
        let seen = std::cell::RefCell::new(String::new());
        let model = |_: &str, material: &str| -> Result<String, String> {
            *seen.borrow_mut() = material.to_string();
            Ok(answer("A short first line."))
        };
        let r = compile_with(&storage, "voice", "linkedin", &root, at_local(7, 12), &model).unwrap();
        assert_eq!((r.id.as_str(), r.posts), ("voice-linkedin", 16));
        assert!(seen.borrow().contains("PLATFORM: LinkedIn") && seen.borrow().contains("on linkedin"));
        let row = list(&storage).into_iter().find(|s| s.id == "voice-linkedin").unwrap();
        assert_eq!(row.source.platform, "linkedin");
        // No own posts on X: the X voice says so, rather than borrowing LinkedIn's.
        assert!(compile_with(&storage, "voice", "", &root, at_local(7, 12), &model).unwrap_err().contains("from X"));
        // The X bookmarks don't make a LinkedIn taste.
        assert!(compile_with(&storage, "taste", "linkedin", &root, at_local(7, 12), &model).unwrap_err().contains("LinkedIn"));
        // A LinkedIn style is named by its author.
        let st = compile_with(&storage, "style", "in/me-here", &root, at_local(7, 12), &model).unwrap();
        assert_eq!(st.id, "style-in-me-here");
        let row = list(&storage).into_iter().find(|s| s.id == st.id).unwrap();
        assert_eq!((row.source.label.as_str(), row.source.platform.as_str()), ("Me Here on LinkedIn", "linkedin"));
    }

    #[test]
    fn taste_compiles_from_bookmarks_and_likes_offline() {
        let storage = seeded();
        let root = scratch();
        let seen = std::cell::RefCell::new(String::new());
        let model = |system: &str, material: &str| -> Result<String, String> {
            assert!(system.contains("THIS SKILL: TASTE"));
            *seen.borrow_mut() = material.to_string();
            Ok(answer("A question as the first line."))
        };
        let r = compile_with(&storage, "taste", "", &root, at_local(7, 12), &model).unwrap();
        assert_eq!((r.id.as_str(), r.version, r.posts, r.bullets), ("taste", 1, 16, 2), "{r:?}");
        assert!(seen.borrow().contains("bookmarked") && seen.borrow().contains("liked"), "both are the source");
        let dir = root.join("taste");
        let md = std::fs::read_to_string(dir.join("SKILL.md")).unwrap();
        assert!(md.contains("## What you save\n\n- Two-point breakdowns of one idea. _(seen in 2 posts)_"), "{md}");
        assert!(md.contains("## Measured") && md.contains("## How to use this skill"), "{md}");
        let ex = std::fs::read_to_string(dir.join("examples.md")).unwrap();
        assert!(ex.contains("## 1. @author") && ex.contains("> Point one"), "{ex}");
        let stats: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(dir.join("stats.json")).unwrap()).unwrap();
        assert_eq!(stats["stats"]["posts"], 16);
        assert_eq!(stats["evidence"][0]["posts"].as_array().unwrap().len(), 2);
        let rows = list(&storage);
        assert_eq!((rows[0].id.as_str(), rows[0].version, rows[0].posts), ("taste", 1, 16));
        assert!(read(&storage, &root, "taste").unwrap().skill_md.starts_with("---\n"));
        delete(&storage, &root, "taste").unwrap();
        assert!(!dir.exists() && list(&storage).is_empty());
        let _ = std::fs::remove_dir_all(&root);
    }

    /// The frontmatter is YAML a skill loader can read: every key there,
    /// the name matching the folder, strings quoted and on one line.
    #[test]
    fn the_frontmatter_is_valid() {
        let storage = seeded();
        let root = scratch();
        let model = |_: &str, _: &str| -> Result<String, String> { Ok(answer("A question as the first line.")) };
        compile_with(&storage, "taste", "", &root, at_local(7, 12), &model).unwrap();
        let md = std::fs::read_to_string(root.join("taste/SKILL.md")).unwrap();
        let rest = md.strip_prefix("---\n").expect("opens with ---");
        let (head, _) = rest.split_once("\n---\n").expect("closes with ---");
        let mut keys = HashMap::new();
        for line in head.lines() {
            let (k, v) = line.split_once(": ").unwrap_or_else(|| panic!("not `key: value`: {line:?}"));
            assert!(k.chars().all(|c| c.is_ascii_lowercase() || c == '_'), "{k}");
            keys.insert(k.to_string(), v.to_string());
        }
        for k in ["name", "description", "kind", "source", "compiled_at", "posts", "version"] {
            assert!(keys.contains_key(k), "missing {k}: {head}");
        }
        let name = &keys["name"];
        assert!(regex::Regex::new(r"^[a-z0-9]+(-[a-z0-9]+)*$").unwrap().is_match(name) && name.len() <= 64);
        assert_eq!(name, "taste", "the name is the folder");
        let d = &keys["description"];
        assert!(d.starts_with('"') && d.ends_with('"'), "{d}");
        assert!(d.contains("\\\"save\\\"") && !d.contains('\n'), "quotes escaped, one line: {d}");
        assert!(chrono::DateTime::parse_from_rfc3339(&keys["compiled_at"]).is_ok(), "{}", keys["compiled_at"]);
        assert_eq!((keys["posts"].as_str(), keys["version"].as_str(), keys["kind"].as_str()), ("16", "1", "taste"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn an_edited_section_is_pinned_and_survives_a_recompile() {
        let storage = seeded();
        let root = scratch();
        let first = |_: &str, _: &str| -> Result<String, String> { Ok(answer("A question as the first line.")) };
        compile_with(&storage, "taste", "", &root, at_local(7, 12), &first).unwrap();
        let path = root.join("taste/SKILL.md");
        let title = pinned_sections(&std::fs::read_to_string(&path).unwrap()).len();
        assert_eq!(title, 0);
        // The first model-written section, whatever it is called.
        let md = std::fs::read_to_string(&path).unwrap();
        let first_title = md.lines().find(|l| l.starts_with("## ")).unwrap()[3..].trim().to_string();
        save_section(&storage, &root, "taste", &first_title, "- My own rule, kept as I wrote it.").unwrap();
        let md = std::fs::read_to_string(&path).unwrap();
        assert!(md.contains(&format!("## {first_title} (pinned)")), "{md}");
        assert!(md.contains("My own rule, kept as I wrote it."));
        assert!(save_section(&storage, &root, "taste", "Measured", "x").is_err(), "code's sections are not editable");
        let second = |_: &str, _: &str| -> Result<String, String> { Ok(answer("Something else entirely.")) };
        compile_with(&storage, "taste", "", &root, at_local(8, 12), &second).unwrap();
        assert!(std::fs::read_to_string(&path).unwrap().contains("My own rule, kept as I wrote it."));
        assert_eq!(versions(&storage, &root, "taste"), vec![1]);
    }

    #[test]
    fn pinned_sections_survive_a_recompile_and_the_old_version_is_kept() {
        let storage = seeded();
        let root = scratch();
        let first = |_: &str, _: &str| -> Result<String, String> { Ok(answer("A question as the first line.")) };
        compile_with(&storage, "taste", "", &root, at_local(7, 12), &first).unwrap();
        let path = root.join("taste/SKILL.md");
        // The reader edits the hooks and pins them, and adds a section of their own.
        let edited = std::fs::read_to_string(&path).unwrap().replace(
            "## Hooks and openings\n\n- A question as the first line. _(seen in 1 post)_",
            "## Hooks and openings (pinned)\n\n- My own rule: open with the result, then how.\n- And never a question.",
        ) + "\n## My notes (pinned)\n\n- Post in the evening.\n";
        assert!(edited.contains("(pinned)"));
        std::fs::write(&path, &edited).unwrap();

        let second = |_: &str, _: &str| -> Result<String, String> { Ok(answer("Start with a bold claim.")) };
        let r = compile_with(&storage, "taste", "", &root, at_local(7, 13), &second).unwrap();
        assert_eq!((r.version, r.pinned), (2, 2), "{r:?}");
        let md = std::fs::read_to_string(&path).unwrap();
        assert!(
            md.contains("## Hooks and openings (pinned)\n\n- My own rule: open with the result, then how.\n- And never a question."),
            "{md}"
        );
        assert!(!md.contains("Start with a bold claim"), "the pinned section wins: {md}");
        assert!(md.contains("## My notes (pinned)\n\n- Post in the evening."), "{md}");
        assert!(md.find("## My notes").unwrap() < md.find("## Measured").unwrap(), "kept before the measurements");
        assert!(md.contains("version: 2"));
        assert_eq!(std::fs::read_to_string(root.join("taste/versions/SKILL.1.md")).unwrap(), edited, "the old file, as it was");
        assert_eq!(list(&storage)[0].version, 2);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn voice_with_no_posts_of_your_own_says_so() {
        let storage = seeded();
        let never = |_: &str, _: &str| -> Result<String, String> { panic!("nothing to compile, no call") };
        let root = scratch();
        let e = compile_with(&storage, "voice", "", &root, at_local(7, 12), &never).unwrap_err();
        assert!(e.contains("None of your own posts"), "{e}");
        assert!(!root.join("voice").exists() && list(&storage).is_empty());
        assert!(compile_with(&storage, "style", "@nobody_here", &root, 0, &never).unwrap_err().contains("@nobody_here"));
        assert!(compile_with(&storage, "pattern", "No such list", &root, 0, &never).unwrap_err().contains("no collection"));
        assert!(compile_with(&storage, "mood", "", &root, 0, &never).is_err());
        // Four posts are too few to call a style.
        assert!(gather(&storage, "style", "author1").unwrap_err().contains("at least 5"));
        // A style from one invented author's posts, by handle with or without "@".
        for i in 0..5 {
            put(&storage, &sp(200 + i, "Writer_One", &format!("Short take number {i}")));
        }
        let (source, posts) = gather(&storage, "style", "@writer_one").unwrap();
        assert_eq!((source.key.as_str(), slug_for(&source).as_str(), posts.len()), ("Writer_One", "style-writer-one", 5));
        let _ = std::fs::remove_dir_all(&root);
    }

    /// One real compile of the "taste" skill on a COPY of this build's
    /// database, billed (one call), written into `JELLY_SKILL_OUT` -- never
    /// the app's own skills folder:
    /// `JELLY_ENV=staging JELLYSYNC_LIVE_TESTS=1 JELLY_SKILL_OUT=/some/dir cargo test --lib db_skill_live -- --ignored --nocapture`
    ///
    /// Free replay: `JELLY_SKILL_REPLAY=<an earlier skill_call.txt>` feeds
    /// that call's answer back instead of asking the model -- for changing
    /// the checks or the rendering without paying again. It refuses when
    /// the material is not byte-identical to the one logged, because then
    /// the answer's P-tokens would point at different posts.
    #[test]
    #[ignore]
    fn db_skill_live() {
        let replay = std::env::var("JELLY_SKILL_REPLAY").ok().map(|p| std::fs::read_to_string(p).expect("the replay file"));
        if replay.is_none() && !crate::openai::prime_key_from_settings_for_tests() {
            return;
        }
        let Some(storage) = Storage::open_copy_for_tests() else { return };
        let out = PathBuf::from(std::env::var("JELLY_SKILL_OUT").expect("JELLY_SKILL_OUT names the folder to write into"));
        std::fs::create_dir_all(&out).unwrap();
        eprintln!("model: {}", if replay.is_some() { "replay (no call)" } else { crate::openai::model_for("skill") });
        let log = std::cell::RefCell::new(String::new());
        let started = std::time::Instant::now();
        let r = compile_with(&storage, "taste", "", &out, crate::jobs::now_ms(), &|system, material| {
            let raw = match &replay {
                Some(logged) => {
                    let (head, answer) = logged.split_once("\n=== ANSWER\n").expect("a logged answer");
                    let was = head.split_once(" chars)\n").map(|x| x.1).expect("a logged material");
                    assert_eq!(was, material, "the material changed since that call; its tokens no longer match");
                    answer.trim_end().to_string()
                }
                None => crate::deliberation::compile_skill(system, material).map_err(|e| e.0)?,
            };
            log.borrow_mut().push_str(&format!("=== SYSTEM\n{}\n=== MATERIAL ({} chars)\n{material}\n=== ANSWER\n{raw}\n", crate::prompts::plain(system), material.len()));
            Ok(raw)
        });
        eprintln!("answered in {:.1}s", started.elapsed().as_secs_f32());
        std::fs::write(out.join("skill_call.txt"), log.borrow().as_str()).unwrap();
        let r = r.unwrap();
        eprintln!("{r:#?}");
        eprintln!("{}", std::fs::read_to_string(out.join(&r.id).join("SKILL.md")).unwrap());
    }
}
