//! Posts read off X as the reader scrolls: Studio's raw material.
//!
//! Studio drafts posts in the reader's voice and learns patterns from other
//! people's posts (a "launch" skill from a hundred launch posts). That
//! needs the posts as records -- author, text, when, media, and how they
//! did -- not as the flattened page text the capture loop stores for
//! everything else. No API and no extension: X labels every post for
//! screen readers, and the Studio Phase 0 spike (2026-10-07, 55 posts
//! scrolled in Chrome) showed every field is there through Accessibility:
//!
//! - the post is an `AXGroup/AXDocumentArticle`;
//! - the author's name and @handle are links to their profile, and the
//!   time ("5 hours ago", "Oct 3") is the link to the post itself;
//! - the text is plain static text, split around inline links (@mentions,
//!   #tags, short URLs), with a "Show more" button when it is cut;
//! - the stats are one group labelled with EXACT counts -- "65 replies,
//!   26 reposts, 585 likes, 389 bookmarks, 45264 views" -- including
//!   bookmarks, which the page shows nowhere else;
//! - a photo links to `/photo/N`; a video is "Embedded video" with a
//!   "Play Video. 40 seconds long" button; a quoted post is a group
//!   labelled "Quote <name> ..."; a repost carries "<name> reposted";
//!   an ad says "Ad" and has no link to a post.
//!
//! The parser works on `AxNode`, a plain tree the capture loop builds from
//! the accessibility tree, so it is tested without a screen. Only pages the
//! reader allowed are ever read (the capture loop calls in after its
//! reading check), and text passes the scrubber before it is stored.

use std::collections::HashMap;

use rusqlite::params;
use serde::Serialize;

use crate::storage::Storage;

/// One accessibility node, as the parser needs it.
#[derive(Clone, Debug, Default)]
pub struct AxNode {
    pub role: String,
    pub subrole: String,
    pub label: String,
    pub title: String,
    pub value: String,
    pub url: String,
    pub children: Vec<AxNode>,
}

impl AxNode {
    /// The accessible name: its label, else its title.
    fn name(&self) -> &str {
        if self.label.is_empty() { &self.title } else { &self.label }
    }
    pub fn is_article(&self) -> bool {
        self.role == "AXArticle" || self.subrole.contains("Article")
    }
}

#[derive(Clone, Debug, Default, Serialize, PartialEq)]
pub struct XPost {
    pub post_id: String,
    pub url: String,
    pub handle: String,
    pub author: String,
    pub verified: bool,
    pub text: String,
    /// Cut short on the page ("Show more").
    pub truncated: bool,
    /// "@someone", when it is a reply.
    pub replying_to: Option<String>,
    /// As shown: "5 hours ago", "Oct 3".
    pub when_label: String,
    pub replies: Option<i64>,
    pub reposts: Option<i64>,
    pub likes: Option<i64>,
    pub bookmarks: Option<i64>,
    pub views: Option<i64>,
    /// "image", "image: <alt text>", "video 40s".
    pub media: Vec<String>,
    /// A link preview's text, when the post carries one.
    pub card: Option<String>,
    pub quoted_handle: Option<String>,
    pub quoted_text: Option<String>,
    pub reposted_by: Option<String>,
    /// "x" (or empty, for X) | "linkedin".
    pub platform: String,
    /// A LinkedIn author's headline: "Co-founder at ...".
    pub headline: Option<String>,
}

const RESERVED: [&str; 12] = ["home", "i", "hashtag", "search", "compose", "explore", "notifications", "messages", "settings", "intent", "share", "login"];

fn x_path(url: &str) -> Option<&str> {
    let (scheme, rest) = url.split_once("://")?;
    if !matches!(scheme, "https" | "http") {
        return None;
    }
    let rest = rest.strip_prefix("www.").unwrap_or(rest);
    let rest = rest.strip_prefix("x.com").or_else(|| rest.strip_prefix("twitter.com"))?;
    Some(rest.split(['?', '#']).next().unwrap_or("").trim_end_matches('/'))
}

pub fn is_x_url(url: &str) -> bool {
    x_path(url).is_some()
}

/// "https://x.com/someone" -> "someone".
pub fn profile_handle(url: &str) -> Option<String> {
    let path = x_path(url)?.trim_start_matches('/');
    (!path.is_empty() && !path.contains('/') && !RESERVED.contains(&path.to_lowercase().as_str())).then(|| path.to_string())
}

/// "https://x.com/someone/status/123" -> ("someone", "123"). Not a
/// post's photo, video or analytics page.
fn status_of(url: &str) -> Option<(String, String)> {
    let parts: Vec<&str> = x_path(url)?.trim_start_matches('/').split('/').collect();
    match parts.as_slice() {
        [h, "status", id] if id.chars().all(|c| c.is_ascii_digit()) && !id.is_empty() => Some((h.to_string(), id.to_string())),
        _ => None,
    }
}

/// Where on X the reader is: "feed", "bookmarks", "search: launching",
/// "profile: @someone", "post".
pub fn surface_of(url: &str) -> String {
    let Some(path) = x_path(url) else { return "other".into() };
    let p = path.trim_start_matches('/');
    let query = url.split_once('?').map(|(_, q)| q).unwrap_or("");
    if p == "home" || p.is_empty() {
        return "feed".into();
    }
    // X moved these (seen 2026-10-07): bookmarks are /i/history and likes
    // /i/history/likes. The old addresses still count.
    if p == "i/history/likes" || p.starts_with("i/history/likes/") {
        return "likes".into();
    }
    if p == "i/history" || p.starts_with("i/history/bookmarks") || p == "i/bookmarks" || p.starts_with("i/bookmarks/") {
        return "bookmarks".into();
    }
    if p == "search" {
        let q = query.split('&').find_map(|kv| kv.strip_prefix("q=")).unwrap_or("");
        return format!("search: {}", decode(q));
    }
    if p.starts_with("i/lists/") {
        return "list".into();
    }
    // Other pages under /i/ by their own name: "history", "grok".
    if let Some(rest) = p.strip_prefix("i/") {
        return rest.split('/').next().unwrap_or("i").to_string();
    }
    if status_of(url).is_some() {
        return "post".into();
    }
    let first = p.split('/').next().unwrap_or("");
    // Someone's likes tab on their profile: the reader's own, when it is
    // theirs (`store` checks the handle).
    if p.split('/').nth(1) == Some("likes") && !RESERVED.contains(&first.to_lowercase().as_str()) {
        return format!("likes: @{first}");
    }
    if !first.is_empty() && !RESERVED.contains(&first.to_lowercase().as_str()) {
        return format!("profile: @{first}");
    }
    first.to_string()
}

fn decode(q: &str) -> String {
    let bytes = q.replace('+', " ").into_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(b) = u8::from_str_radix(std::str::from_utf8(&bytes[i + 1..i + 3]).unwrap_or(""), 16) {
                out.push(b);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// "45264", "45K", "1.2M", "3,182" -> a count.
fn count(s: &str) -> Option<i64> {
    let s = s.trim().replace(',', "");
    let (num, mul) = match s.chars().last()? {
        'K' | 'k' => (&s[..s.len() - 1], 1_000.0),
        'M' | 'm' => (&s[..s.len() - 1], 1_000_000.0),
        'B' | 'b' => (&s[..s.len() - 1], 1_000_000_000.0),
        _ => (s.as_str(), 1.0),
    };
    num.parse::<f64>().ok().map(|n| (n * mul).round() as i64)
}

/// The stats group: "65 replies, 26 reposts, 585 likes, 389 bookmarks,
/// 45264 views". Some counts are missing when they are zero.
fn read_stats(label: &str, p: &mut XPost) -> bool {
    let mut any = false;
    for part in label.split(',') {
        let mut words = part.split_whitespace();
        let (Some(n), Some(what)) = (words.next(), words.next()) else { continue };
        let Some(n) = count(n) else { continue };
        let slot = match what.to_lowercase().trim_end_matches('s') {
            "reply" | "replie" => &mut p.replies,
            "repost" => &mut p.reposts,
            "like" => &mut p.likes,
            "bookmark" => &mut p.bookmarks,
            "view" => &mut p.views,
            _ => continue,
        };
        *slot = Some(n);
        any = true;
    }
    any
}

/// "Play Video. 1 minute 44 seconds long" -> 104.
fn video_seconds(label: &str) -> Option<i64> {
    let l = label.to_lowercase();
    if !l.contains("long") {
        return None;
    }
    let mut total = 0;
    let words: Vec<&str> = l.split(|c: char| c.is_whitespace() || c == '.').filter(|w| !w.is_empty()).collect();
    for w in words.windows(2) {
        if let Ok(n) = w[0].parse::<i64>() {
            total += match w[1].trim_end_matches('s') {
                "hour" => n * 3600,
                "minute" => n * 60,
                "second" => n,
                _ => 0,
            };
        }
    }
    (total > 0).then_some(total)
}

/// "5 hours ago" / "12 minutes ago" / "Oct 3" / "Oct 3, 2025" -> when it
/// was posted, and how precisely that is known: "minute", "hour" or "day".
pub fn posted_at(label: &str, seen_at: i64) -> (Option<i64>, &'static str) {
    use chrono::{Datelike, Local, NaiveDate, TimeZone};
    let l = label.trim().to_lowercase();
    let words: Vec<&str> = l.split_whitespace().collect();
    if words.len() == 3 && words[2] == "ago" {
        if let Ok(n) = words[0].parse::<i64>() {
            let unit = words[1].trim_end_matches('s');
            let (ms, precision) = match unit {
                "second" => (n * 1000, "minute"),
                "minute" => (n * 60_000, "minute"),
                "hour" => (n * 3_600_000, "hour"),
                "day" => (n * 86_400_000, "day"),
                _ => return (None, "day"),
            };
            return (Some(seen_at - ms), precision);
        }
    }
    let now = Local.timestamp_millis_opt(seen_at).single();
    let cleaned = label.trim().replace(',', "");
    let parts: Vec<&str> = cleaned.split_whitespace().collect();
    let month = |m: &str| ["jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec"].iter().position(|x| m.to_lowercase().starts_with(x)).map(|i| i as u32 + 1);
    let date = match parts.as_slice() {
        [m, d] => month(m).zip(d.parse::<u32>().ok()).and_then(|(m, d)| {
            let year = now.map(|n| n.year()).unwrap_or(2026);
            let candidate = NaiveDate::from_ymd_opt(year, m, d)?;
            // "Dec 30" seen in January is last year.
            Some(if now.is_some_and(|n| candidate > n.date_naive()) { NaiveDate::from_ymd_opt(year - 1, m, d)? } else { candidate })
        }),
        [m, d, y] => month(m).zip(d.parse::<u32>().ok()).zip(y.parse::<i32>().ok()).and_then(|((m, d), y)| NaiveDate::from_ymd_opt(y, m, d)),
        _ => None,
    };
    match date.and_then(|d| Local.from_local_datetime(&d.and_hms_opt(12, 0, 0)?).single()) {
        Some(t) => (Some(t.timestamp_millis()), "day"),
        None => (None, "day"),
    }
}

fn is_time_label(s: &str) -> bool {
    let l = s.trim().to_lowercase();
    l.ends_with(" ago") || {
        let first = l.split_whitespace().next().unwrap_or("");
        ["jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec"].iter().any(|m| first.starts_with(m))
            && l.split_whitespace().nth(1).is_some_and(|d| d.trim_end_matches(',').parse::<u32>().is_ok())
    }
}

/// A link inside the text: an @mention, a #tag, a $cashtag, or a bare
/// short URL.
fn is_inline_link(label: &str) -> bool {
    let l = label.trim();
    !l.is_empty()
        && (l.starts_with('@') || l.starts_with('#') || l.starts_with('$')
            || (!l.contains(' ') && l.contains('.') && l.len() < 80))
}

#[derive(PartialEq)]
enum Phase {
    Header,
    Body,
    Done,
}

struct Walk {
    post: XPost,
    phase: Phase,
    pieces: Vec<String>,
    last_static: bool,
    is_ad: bool,
}

impl Walk {
    fn visit(&mut self, n: &AxNode) {
        let name = n.name();
        if n.value.trim() == "Ad" || name.trim() == "Ad" {
            self.is_ad = true;
        }
        // The stats line ends the post.
        if n.subrole == "AXApplicationGroup" || (n.role == "AXGroup" && (name.contains(" views") || name.contains(" likes") || name.contains(" replies")) && !name.starts_with("Quote ")) {
            if read_stats(name, &mut self.post) {
                self.phase = Phase::Done;
                return;
            }
        }
        // A quoted post: its own author and text, never the main text.
        if (n.role == "AXGroup" && name.starts_with("Quote ")) || n.is_article() {
            self.quote(n);
            return;
        }
        if n.role == "AXGroup" && name == "Embedded video" {
            let secs = find(n, &|c| video_seconds(c.name()).is_some()).and_then(|c| video_seconds(c.name()));
            self.post.media.push(secs.map(|s| format!("video {s}s")).unwrap_or_else(|| "video".into()));
            return;
        }
        match n.role.as_str() {
            "AXLink" => {
                if name.ends_with(" reposted") {
                    self.post.reposted_by = Some(name.trim_end_matches(" reposted").trim().to_string());
                    return;
                }
                if let Some((h, id)) = status_of(&n.url) {
                    if self.post.post_id.is_empty() && is_time_label(name) {
                        self.post.post_id = id;
                        self.post.url = format!("https://x.com/{h}/status/{}", self.post.post_id);
                        self.post.when_label = name.trim().to_string();
                        if self.post.handle.is_empty() {
                            self.post.handle = h;
                        }
                        self.phase = Phase::Body;
                    }
                    return;
                }
                if n.url.contains("/photo/") {
                    self.post.media.push("image".into());
                    return;
                }
                if n.url.contains("/video/") {
                    self.post.media.push("video".into());
                    return;
                }
                if n.url.contains("/analytics") {
                    return;
                }
                if let Some(h) = profile_handle(&n.url) {
                    if self.phase == Phase::Header {
                        if name.starts_with('@') {
                            self.post.handle = h;
                        } else if self.post.author.is_empty() && !name.is_empty() && !name.contains("profile picture") {
                            self.post.verified = name.contains("Verified account");
                            self.post.author = name.replace("Verified account", "").trim().to_string();
                        }
                        return;
                    }
                }
                if self.phase == Phase::Body {
                    if is_inline_link(name) {
                        self.push(name.trim(), false);
                    } else if !name.is_empty() && self.post.card.is_none() {
                        self.post.card = Some(name.chars().take(300).collect());
                    }
                    return;
                }
            }
            "AXButton" | "AXPopUpButton" | "AXMenuButton" => {
                if name == "Show more" {
                    self.post.truncated = true;
                } else if let Some(s) = video_seconds(name) {
                    if let Some(last) = self.post.media.iter_mut().rev().find(|m| m.as_str() == "video") {
                        *last = format!("video {s}s");
                    } else {
                        self.post.media.push(format!("video {s}s"));
                    }
                }
                return;
            }
            "AXImage" => {
                let alt = name.trim();
                // X draws emoji as images; their alt is the emoji itself.
                if self.phase == Phase::Body && !alt.is_empty() && alt.chars().count() <= 4 && !alt.chars().any(|c| c.is_alphanumeric()) {
                    self.push(alt, false);
                    return;
                }
                if self.phase == Phase::Body && !alt.is_empty() && alt != "Verified account" && !alt.contains("profile picture") {
                    if alt == "Embedded video" {
                        self.post.media.push("video".into());
                    } else if alt == "Image" {
                        if !self.post.media.iter().any(|m| m == "image") {
                            self.post.media.push("image".into());
                        }
                    } else {
                        self.post.media.push(format!("image: {}", alt.chars().take(160).collect::<String>()));
                    }
                }
                return;
            }
            "AXStaticText" => {
                if self.phase == Phase::Body && !n.value.is_empty() {
                    self.push(&n.value.clone(), true);
                }
                return;
            }
            _ => {}
        }
        for c in &n.children {
            if self.phase == Phase::Done {
                return;
            }
            self.visit(c);
        }
    }

    /// Adds a piece of text. Two runs of plain text with nothing between
    /// them are two blocks -- a title and its body, two paragraphs -- and
    /// get a line break; text split around a link or an emoji does not.
    fn push(&mut self, piece: &str, is_static: bool) {
        if is_static && self.last_static {
            if let Some(prev) = self.pieces.last() {
                if !prev.ends_with(char::is_whitespace) && !piece.starts_with(char::is_whitespace) {
                    self.pieces.push("\n".into());
                }
            }
        }
        self.pieces.push(piece.to_string());
        self.last_static = is_static;
    }

    fn quote(&mut self, n: &AxNode) {
        let mut texts: Vec<String> = Vec::new();
        collect(n, &mut |c| {
            if c.role == "AXStaticText" && !c.value.trim().is_empty() {
                texts.push(c.value.clone());
            }
        });
        // Name, @handle and date come first, then the text.
        let at = texts.iter().position(|t| t.trim().starts_with('@'));
        if let Some(i) = at {
            self.post.quoted_handle = Some(texts[i].trim().trim_start_matches('@').to_string());
            let rest: Vec<&String> = texts.iter().skip(i + 1).filter(|t| !is_time_label(t) && t.trim() != "Quote" && t.trim() != "·").collect();
            let body: String = rest.iter().map(|s| s.as_str()).collect::<Vec<_>>().join("");
            if !body.trim().is_empty() {
                self.post.quoted_text = Some(body.trim().to_string());
            }
        }
    }
}

fn find<'a>(n: &'a AxNode, pred: &dyn Fn(&AxNode) -> bool) -> Option<&'a AxNode> {
    if pred(n) {
        return Some(n);
    }
    n.children.iter().find_map(|c| find(c, pred))
}

fn collect(n: &AxNode, f: &mut dyn FnMut(&AxNode)) {
    f(n);
    for c in &n.children {
        collect(c, f);
    }
}

/// One post from its article node. None for an ad, or anything without a
/// link to a post of its own.
pub fn parse_article(article: &AxNode) -> Option<XPost> {
    let mut w = Walk { post: XPost::default(), phase: Phase::Header, pieces: Vec::new(), last_static: false, is_ad: false };
    for c in &article.children {
        if w.phase == Phase::Done {
            break;
        }
        w.visit(c);
    }
    if w.is_ad || w.post.post_id.is_empty() || w.post.handle.is_empty() {
        return None;
    }
    let mut text = w.pieces.concat();
    // "Replying to @someone" heads a reply.
    if let Some(rest) = text.strip_prefix("Replying to ") {
        let to: String = rest.split_whitespace().next().unwrap_or("").to_string();
        if to.starts_with('@') {
            w.post.replying_to = Some(to.clone());
            text = rest[to.len()..].to_string();
        }
    }
    while text.contains("\n\n\n") {
        text = text.replace("\n\n\n", "\n\n");
    }
    w.post.text = text.trim().to_string();
    Some(w.post)
}

// ----------------------------------------------------------------- storage

#[derive(Clone, Debug, Serialize)]
pub struct Collection {
    pub id: String,
    pub name: String,
    pub created_at: i64,
    pub posts: i64,
    pub active: bool,
}

#[derive(Clone, Debug, Serialize)]
pub struct StoredPost {
    pub id: String,
    pub platform: String,
    pub headline: Option<String>,
    pub url: String,
    pub handle: String,
    pub author: String,
    pub verified: bool,
    pub text: String,
    pub truncated: bool,
    pub replying_to: Option<String>,
    pub posted_at: Option<i64>,
    pub posted_precision: String,
    pub replies: Option<i64>,
    pub reposts: Option<i64>,
    pub likes: Option<i64>,
    pub bookmarks: Option<i64>,
    pub views: Option<i64>,
    pub media: Vec<String>,
    pub card: Option<String>,
    pub quoted_handle: Option<String>,
    pub quoted_text: Option<String>,
    pub bookmarked: bool,
    pub liked: bool,
    pub is_mine: bool,
    pub first_seen_at: i64,
    pub last_seen_at: i64,
}

const KEY_COLLECTING: &str = "social_collecting";
/// How often a look at one of the reader's own posts is kept.
const SNAPSHOT_EVERY_MS: i64 = 10 * 60_000;
const KEY_MY_HANDLE: &str = "x_handle";
/// The reader's LinkedIn profile ("in/<slug>"), read off the identity card
/// at the top of their feed.
const KEY_MY_LINKEDIN: &str = "linkedin_handle";

/// Stores what was read on one look at the page. `my_handle` is the
/// reader's own, read off the page's "Profile" link, when it was there.
pub fn store(storage: &Storage, posts: &[XPost], page_url: &str, my_handle: Option<&str>, now: i64) -> usize {
    let on_linkedin = crate::linkedin::is_linkedin_url(page_url);
    let (platform, prefix, handle_key) = if on_linkedin { ("linkedin", "li", KEY_MY_LINKEDIN) } else { ("x", "x", KEY_MY_HANDLE) };
    if let Some(h) = my_handle.filter(|h| !h.is_empty()) {
        if storage.get_string_setting(handle_key, "") != h {
            storage.set_string_setting(handle_key, h);
        }
    }
    let mine = storage.get_string_setting(handle_key, "").to_lowercase();
    let surface = if on_linkedin { crate::linkedin::surface_of(page_url) } else { surface_of(page_url) };
    // Your own likes page: X's "/<you>/likes", LinkedIn's reactions.
    let my_likes = if on_linkedin { format!("likes: {mine}") } else { format!("likes: @{mine}") };
    let collecting = active_collection(storage);
    let day = crate::episodes::clock_date(now);
    storage.with_conn(|c| {
        let mut n = 0;
        for p in posts {
            let id = format!("{prefix}:{}", p.post_id);
            let (posted, precision) = if on_linkedin { crate::linkedin::posted_at(&p.when_label, now) } else { posted_at(&p.when_label, now) };
            let text = crate::scrub::scrub(&p.text).text;
            let quoted = p.quoted_text.as_deref().map(|q| crate::scrub::scrub(q).text);
            let media = serde_json::to_string(&p.media).unwrap_or_else(|_| "[]".into());
            let is_mine = !mine.is_empty() && p.handle.to_lowercase() == mine;
            let bookmarked = surface == "bookmarks";
            // Liked by the reader: their likes page, or their own profile's
            // likes tab -- never someone else's.
            let liked = surface == "likes" || (!mine.is_empty() && surface == my_likes);
            let wrote = c.execute(
                "INSERT INTO social_posts (id, platform, url, handle, author, verified, text, truncated, replying_to, posted_at, posted_precision,
                        replies, reposts, likes, bookmarks, views, media, card, quoted_handle, quoted_text, reposted_by,
                        bookmarked, is_mine, first_seen_at, last_seen_at, last_surface, liked, headline)
                 VALUES (?1, ?26, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21, ?22, ?23, ?23, ?24, ?25, ?27)
                 ON CONFLICT(id) DO UPDATE SET
                    author = excluded.author, verified = excluded.verified,
                    -- A full text replaces a cut one, never the other way.
                    text = CASE WHEN social_posts.truncated = 1 AND excluded.truncated = 0 THEN excluded.text
                                WHEN length(excluded.text) > length(social_posts.text) THEN excluded.text ELSE social_posts.text END,
                    truncated = MIN(social_posts.truncated, excluded.truncated),
                    replies = COALESCE(excluded.replies, social_posts.replies),
                    reposts = COALESCE(excluded.reposts, social_posts.reposts),
                    likes = COALESCE(excluded.likes, social_posts.likes),
                    bookmarks = COALESCE(excluded.bookmarks, social_posts.bookmarks),
                    views = COALESCE(excluded.views, social_posts.views),
                    -- The most precise time wins: an hour beats a day.
                    posted_at = CASE WHEN social_posts.posted_precision = 'day' AND excluded.posted_precision <> 'day' THEN excluded.posted_at
                                     ELSE COALESCE(social_posts.posted_at, excluded.posted_at) END,
                    posted_precision = CASE WHEN social_posts.posted_precision = 'day' THEN excluded.posted_precision ELSE social_posts.posted_precision END,
                    bookmarked = MAX(social_posts.bookmarked, excluded.bookmarked),
                    liked = MAX(social_posts.liked, excluded.liked),
                    headline = COALESCE(excluded.headline, social_posts.headline),
                    is_mine = MAX(social_posts.is_mine, excluded.is_mine),
                    last_seen_at = excluded.last_seen_at,
                    last_surface = excluded.last_surface",
                params![
                    id, p.url, p.handle, p.author, p.verified, text, p.truncated, p.replying_to, posted, precision,
                    p.replies, p.reposts, p.likes, p.bookmarks, p.views, media, p.card, p.quoted_handle, quoted, p.reposted_by,
                    bookmarked, is_mine, now, surface, liked, platform, p.headline
                ],
            );
            if wrote.is_ok() {
                n += 1;
                // One sighting per post, place and day: what the reader's
                // feed shows them, and how often.
                let _ = c.execute(
                    "INSERT OR IGNORE INTO social_sightings (post_id, surface, day, seen_at) VALUES (?1, ?2, ?3, ?4)",
                    params![id, surface, day, now],
                );
                // A draft they marked as posted becomes this post, when the
                // words match (`drafts::link_post`).
                if is_mine && p.replying_to.is_none() {
                    crate::drafts::link_post(c, &id, &text, posted.unwrap_or(now));
                }
                // The reader's own posts: one look every ten minutes is kept,
                // so their numbers can be read at any age later.
                if is_mine && (p.views.is_some() || p.likes.is_some()) {
                    let recent: bool = c
                        .query_row(
                            "SELECT EXISTS(SELECT 1 FROM social_post_snapshots WHERE post_id = ?1 AND seen_at > ?2)",
                            params![id, now - SNAPSHOT_EVERY_MS],
                            |r| r.get(0),
                        )
                        .unwrap_or(false);
                    if !recent {
                        let age = posted.filter(|_| precision != "day").map(|t| (now - t) / 60_000);
                        let _ = c.execute(
                            "INSERT INTO social_post_snapshots (post_id, seen_at, age_min, replies, reposts, likes, bookmarks, views)
                             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                            params![id, now, age, p.replies, p.reposts, p.likes, p.bookmarks, p.views],
                        );
                    }
                }
                if let Some(col) = &collecting {
                    let _ = c.execute(
                        "INSERT OR IGNORE INTO collection_posts (collection_id, post_id, added_at) VALUES (?1, ?2, ?3)",
                        params![col, id, now],
                    );
                }
            }
        }
        n
    })
}

pub fn active_collection(storage: &Storage) -> Option<String> {
    let id = storage.get_string_setting(KEY_COLLECTING, "");
    (!id.is_empty()).then_some(id)
}

/// Starts filing every post seen into a named collection. A name already
/// used continues that collection.
pub fn start_collection(storage: &Storage, name: &str) -> Result<Collection, String> {
    let name = name.trim();
    if name.is_empty() {
        return Err("A collection needs a name.".into());
    }
    let now = crate::jobs::now_ms();
    let id = storage.with_conn(|c| {
        let existing: Option<String> = c
            .query_row("SELECT id FROM collections WHERE name = ?1 COLLATE NOCASE", [name], |r| r.get(0))
            .ok();
        existing.unwrap_or_else(|| {
            let id = format!("col_{}", &uuid::Uuid::new_v4().simple().to_string()[..10]);
            let _ = c.execute("INSERT INTO collections (id, name, created_at) VALUES (?1, ?2, ?3)", params![id, name, now]);
            id
        })
    });
    storage.set_string_setting(KEY_COLLECTING, &id);
    collections(storage).into_iter().find(|c| c.id == id).ok_or_else(|| "The collection could not be saved.".into())
}

pub fn stop_collection(storage: &Storage) {
    storage.set_string_setting(KEY_COLLECTING, "");
}

pub fn collections(storage: &Storage) -> Vec<Collection> {
    let active = active_collection(storage);
    storage.with_conn(|c| {
        c.prepare(
            "SELECT c.id, c.name, c.created_at, (SELECT COUNT(*) FROM collection_posts p WHERE p.collection_id = c.id)
             FROM collections c ORDER BY c.created_at DESC",
        )
        .and_then(|mut s| {
            s.query_map([], |r| {
                let id: String = r.get(0)?;
                Ok(Collection { active: active.as_deref() == Some(id.as_str()), id, name: r.get(1)?, created_at: r.get(2)?, posts: r.get(3)? })
            })
            .map(|rows| rows.filter_map(Result::ok).collect())
        })
        .unwrap_or_default()
    })
}

/// Removes a collection and its list of posts. The posts stay: they are
/// in the reader's feed record whether or not they were collected.
pub fn delete_collection(storage: &Storage, id: &str) {
    if active_collection(storage).as_deref() == Some(id) {
        stop_collection(storage);
    }
    storage.with_conn(|c| {
        let _ = c.execute("DELETE FROM collection_posts WHERE collection_id = ?1", [id]);
        let _ = c.execute("DELETE FROM collections WHERE id = ?1", [id]);
    });
}

const POST_COLUMNS: &str = "p.id, p.url, p.handle, p.author, p.verified, p.text, p.truncated, p.replying_to, p.posted_at, p.posted_precision,
     p.replies, p.reposts, p.likes, p.bookmarks, p.views, p.media, p.card, p.quoted_handle, p.quoted_text, p.bookmarked, p.is_mine,
     p.first_seen_at, p.last_seen_at, p.liked, p.platform, p.headline";

fn row_to_post(r: &rusqlite::Row) -> rusqlite::Result<StoredPost> {
    let media: String = r.get(15)?;
    Ok(StoredPost {
        id: r.get(0)?,
        url: r.get(1)?,
        handle: r.get(2)?,
        author: r.get(3)?,
        verified: r.get(4)?,
        text: r.get(5)?,
        truncated: r.get(6)?,
        replying_to: r.get(7)?,
        posted_at: r.get(8)?,
        posted_precision: r.get(9)?,
        replies: r.get(10)?,
        reposts: r.get(11)?,
        likes: r.get(12)?,
        bookmarks: r.get(13)?,
        views: r.get(14)?,
        media: serde_json::from_str(&media).unwrap_or_default(),
        card: r.get(16)?,
        quoted_handle: r.get(17)?,
        quoted_text: r.get(18)?,
        bookmarked: r.get(19)?,
        is_mine: r.get(20)?,
        first_seen_at: r.get(21)?,
        last_seen_at: r.get(22)?,
        liked: r.get(23)?,
        platform: r.get(24)?,
        headline: r.get(25)?,
    })
}

pub fn collection_posts(storage: &Storage, id: &str, limit: usize) -> Vec<StoredPost> {
    storage.with_conn(|c| {
        c.prepare(&format!(
            "SELECT {POST_COLUMNS} FROM social_posts p JOIN collection_posts cp ON cp.post_id = p.id
             WHERE cp.collection_id = ?1 ORDER BY cp.added_at DESC LIMIT ?2"
        ))
        .and_then(|mut s| s.query_map(params![id, limit as i64], row_to_post).map(|rows| rows.filter_map(Result::ok).collect()))
        .unwrap_or_default()
    })
}

/// One author's posts, however they were seen: Studio's "style" skill
/// learns how a single person writes. `handle` with or without its "@".
/// What the reader typed to name an author, as the handle Studio keeps:
/// an X handle as given; a LinkedIn profile link as "in/slug"; a person's
/// name as the LinkedIn profile Jelly has read most posts from under that
/// name. Nobody knows their own LinkedIn slug, let alone someone else's.
pub fn resolve_author(storage: &Storage, typed: &str) -> String {
    let t = typed.trim().trim_start_matches('@').trim();
    // A pasted profile link, with or without its scheme: the path after
    // the host is all that matters ("in/slug" or "company/slug").
    if let Some(i) = t.find("linkedin.com/") {
        let mut parts = t[i + "linkedin.com/".len()..].split(['/', '?', '#']);
        if let (Some(kind @ ("in" | "company")), Some(slug)) = (parts.next(), parts.next()) {
            if !slug.is_empty() {
                return format!("{kind}/{slug}");
            }
        }
    }
    if t.contains('/') || !t.contains(' ') && !posts_by_handle(storage, t, 1).is_empty() {
        return t.to_string();
    }
    let by_name: Option<String> = storage.with_conn(|c| {
        c.query_row(
            "SELECT handle FROM social_posts WHERE platform = 'linkedin' AND author = ?1 COLLATE NOCASE
             GROUP BY handle ORDER BY COUNT(*) DESC LIMIT 1",
            [t],
            |r| r.get(0),
        )
        .ok()
    });
    by_name.unwrap_or_else(|| t.to_string())
}

pub fn posts_by_handle(storage: &Storage, handle: &str, limit: usize) -> Vec<StoredPost> {
    let handle = handle.trim().trim_start_matches('@');
    storage.with_conn(|c| {
        c.prepare(&format!(
            "SELECT {POST_COLUMNS} FROM social_posts p WHERE p.handle = ?1 COLLATE NOCASE ORDER BY p.last_seen_at DESC LIMIT ?2"
        ))
        .and_then(|mut s| s.query_map(params![handle, limit as i64], row_to_post).map(|rows| rows.filter_map(Result::ok).collect()))
        .unwrap_or_default()
    })
}

/// Posts the reader has read on X that match some words, for Ask Jelly
/// and voice (`search_x_posts`). `place` narrows it: "bookmarks",
/// "likes", "mine", a collection's name, or anything else for all of them.
/// Ranked by how many of the words a post holds, then by whether they kept
/// it, then by how recently it was seen. No words means the most recent.
pub fn search(storage: &Storage, query: &str, place: &str, limit: usize) -> Vec<StoredPost> {
    search_on(storage, query, place, None, limit)
}

/// `search`, on one platform ("x" | "linkedin") or all.
pub fn search_on(storage: &Storage, query: &str, place: &str, platform: Option<&str>, limit: usize) -> Vec<StoredPost> {
    let place = place.trim().to_lowercase();
    let collection = (!matches!(place.as_str(), "" | "all" | "everything" | "bookmarks" | "likes" | "liked" | "mine" | "my posts"))
        .then(|| collections(storage).into_iter().find(|c| c.name.to_lowercase() == place || c.name.to_lowercase().contains(&place)))
        .flatten();
    let filter = match place.as_str() {
        "bookmarks" => "p.bookmarked = 1".to_string(),
        "likes" | "liked" => "p.liked = 1".to_string(),
        "mine" | "my posts" => "p.is_mine = 1".to_string(),
        _ => match &collection {
            Some(c) => format!("p.id IN (SELECT post_id FROM collection_posts WHERE collection_id = '{}')", c.id.replace('\'', "''")),
            None => "1 = 1".to_string(),
        },
    };
    let pool: Vec<StoredPost> = storage.with_conn(|c| {
        let platform_filter = match platform {
            Some("linkedin") => " AND p.platform = 'linkedin'",
            Some("x") => " AND p.platform = 'x'",
            _ => "",
        };
        c.prepare(&format!("SELECT {POST_COLUMNS} FROM social_posts p WHERE {filter}{platform_filter} ORDER BY p.last_seen_at DESC LIMIT 3000"))
            .and_then(|mut s| s.query_map([], row_to_post).map(|rows| rows.filter_map(Result::ok).collect()))
            .unwrap_or_default()
    });
    let terms = if query.trim().is_empty() { Vec::new() } else { crate::retrieval::extract_keywords(query) };
    let mut scored: Vec<(usize, StoredPost)> = pool
        .into_iter()
        .filter_map(|p| {
            if terms.is_empty() {
                return Some((0, p));
            }
            let hay = format!("{} {} {} {}", p.text, p.author, p.handle, p.quoted_text.as_deref().unwrap_or("")).to_lowercase();
            let hits = terms.iter().filter(|t| hay.contains(t.as_str())).count();
            (hits > 0).then_some((hits, p))
        })
        .collect();
    scored.sort_by(|a, b| {
        b.0.cmp(&a.0)
            .then((b.1.bookmarked || b.1.liked).cmp(&(a.1.bookmarked || a.1.liked)))
            .then(b.1.last_seen_at.cmp(&a.1.last_seen_at))
    });
    scored.into_iter().take(limit).map(|(_, p)| p).collect()
}

/// Posts by id, for showing the posts behind a skill's points.
pub fn posts_by_ids(storage: &Storage, ids: &[String]) -> Vec<StoredPost> {
    if ids.is_empty() {
        return Vec::new();
    }
    let marks = vec!["?"; ids.len()].join(", ");
    storage.with_conn(|c| {
        c.prepare(&format!("SELECT {POST_COLUMNS} FROM social_posts p WHERE p.id IN ({marks})"))
            .and_then(|mut s| s.query_map(rusqlite::params_from_iter(ids.iter()), row_to_post).map(|rows| rows.filter_map(Result::ok).collect()))
            .unwrap_or_default()
    })
}

/// Posts by where they were seen: "bookmarks", "mine", "feed", or any
/// surface label.
pub fn posts_where(storage: &Storage, which: &str, limit: usize) -> Vec<StoredPost> {
    posts_where_on(storage, which, None, limit)
}

/// `posts_where`, on one platform ("x" or "linkedin") when given.
pub fn posts_where_on(storage: &Storage, which: &str, platform: Option<&str>, limit: usize) -> Vec<StoredPost> {
    let on = match platform {
        Some(p) => format!(" AND p.platform = '{}'", p.replace('\'', "''")),
        None => String::new(),
    };
    let filter = match which {
        "bookmarks" => "p.bookmarked = 1".to_string(),
        "likes" => "p.liked = 1".to_string(),
        "mine" => "p.is_mine = 1".to_string(),
        other => format!("p.id IN (SELECT post_id FROM social_sightings WHERE surface = '{}')", other.replace('\'', "''")),
    };
    storage.with_conn(|c| {
        c.prepare(&format!("SELECT {POST_COLUMNS} FROM social_posts p WHERE ({filter}){on} ORDER BY p.last_seen_at DESC LIMIT ?1"))
            .and_then(|mut s| s.query_map([limit as i64], row_to_post).map(|rows| rows.filter_map(Result::ok).collect()))
            .unwrap_or_default()
    })
}

#[derive(Clone, Debug, Serialize, Default)]
pub struct Summary {
    pub posts: i64,
    pub bookmarked: i64,
    pub liked: i64,
    pub mine: i64,
    pub authors: i64,
    /// Sightings by surface: feed, bookmarks, search: …, profile: @…
    pub by_surface: Vec<(String, i64)>,
    pub my_handle: Option<String>,
    pub collecting: Option<String>,
    /// When a post was last read from X.
    pub last_read_at: Option<i64>,
    /// Posts read, by platform: [("x", 141), ("linkedin", 30)].
    pub by_platform: Vec<(String, i64)>,
    /// The reader's LinkedIn profile, once read off their feed.
    pub linkedin_handle: Option<String>,
}

pub fn summary(storage: &Storage) -> Summary {
    summary_on(storage, None)
}

/// `summary`, counting one platform's posts ("x" or "linkedin") when given.
/// `by_platform` always counts both, for the switch between them.
pub fn summary_on(storage: &Storage, platform: Option<&str>) -> Summary {
    let on = match platform.map(crate::drafts::platform_of) {
        Some(p) => format!("platform = '{p}'"),
        None => "1 = 1".to_string(),
    };
    let handle = storage.get_string_setting(KEY_MY_HANDLE, "");
    let storage_linkedin = storage.get_string_setting(KEY_MY_LINKEDIN, "");
    let collecting = active_collection(storage)
        .and_then(|id| collections(storage).into_iter().find(|c| c.id == id).map(|c| c.name));
    storage.with_conn(|c| {
        let one = |q: &str| c.query_row(q, [], |r| r.get::<_, i64>(0)).unwrap_or(0);
        let by_surface: Vec<(String, i64)> = c
            .prepare("SELECT surface, COUNT(*) FROM social_sightings GROUP BY surface ORDER BY COUNT(*) DESC LIMIT 12")
            .and_then(|mut s| s.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).map(|rows| rows.filter_map(Result::ok).collect()))
            .unwrap_or_default();
        Summary {
            posts: one(&format!("SELECT COUNT(*) FROM social_posts WHERE {on}")),
            bookmarked: one(&format!("SELECT COUNT(*) FROM social_posts WHERE bookmarked = 1 AND {on}")),
            liked: one(&format!("SELECT COUNT(*) FROM social_posts WHERE liked = 1 AND {on}")),
            mine: one(&format!("SELECT COUNT(*) FROM social_posts WHERE is_mine = 1 AND {on}")),
            authors: one(&format!("SELECT COUNT(DISTINCT handle) FROM social_posts WHERE {on}")),
            by_surface,
            my_handle: (!handle.is_empty()).then_some(handle),
            collecting,
            last_read_at: c.query_row(&format!("SELECT MAX(last_seen_at) FROM social_posts WHERE {on}"), [], |r| r.get(0)).unwrap_or(None),
            by_platform: c
                .prepare("SELECT platform, COUNT(*) FROM social_posts GROUP BY platform ORDER BY COUNT(*) DESC")
                .and_then(|mut s| s.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).map(|rows| rows.filter_map(Result::ok).collect()))
                .unwrap_or_default(),
            linkedin_handle: Some(storage_linkedin.clone()).filter(|h| !h.is_empty()),
        }
    })
}

/// Everything read from X, gone: posts, sightings and collections.
pub fn forget_all(storage: &Storage) -> usize {
    stop_collection(storage);
    storage.with_conn(|c| {
        let n = c.execute("DELETE FROM social_posts", []).unwrap_or(0);
        let _ = c.execute("DELETE FROM social_sightings", []);
        let _ = c.execute("DELETE FROM social_post_snapshots", []);
        let _ = c.execute("DELETE FROM collection_posts", []);
        let _ = c.execute("DELETE FROM collections", []);
        n
    })
}

/// Once (2026-10-07): LinkedIn posts read before the parser skipped the
/// author's second link were stored with "<name> Premium Profile 2nd" as
/// the start of their text -- and so with a fingerprint id built from it.
/// They are removed, with their sightings and places in collections, to be
/// read again whole on the next scroll; a skill learned from them would
/// have learned the header.
pub fn sweep_linkedin_header_leak(storage: &Storage) -> usize {
    const DONE: &str = "linkedin_header_sweep_v1";
    if storage.get_bool_setting(DONE, false) {
        return 0;
    }
    let n = storage.with_conn(|c| {
        let ids: Vec<String> = c
            .prepare("SELECT id FROM social_posts WHERE platform = 'linkedin' AND author <> '' AND substr(text, 1, length(author)) = author")
            .and_then(|mut st| st.query_map([], |r| r.get(0)).map(|rows| rows.filter_map(Result::ok).collect()))
            .unwrap_or_default();
        for id in &ids {
            let _ = c.execute("DELETE FROM social_sightings WHERE post_id = ?1", [id]);
            let _ = c.execute("DELETE FROM social_post_snapshots WHERE post_id = ?1", [id]);
            let _ = c.execute("DELETE FROM collection_posts WHERE post_id = ?1", [id]);
            let _ = c.execute("DELETE FROM social_posts WHERE id = ?1", [id]);
        }
        ids.len()
    });
    storage.set_bool_setting(DONE, true);
    n
}

/// Dedup for the capture loop: a post is written again only when
/// something about it changed, or a minute has passed (to refresh its
/// stats). Keeps one look per second from becoming one write per second.
#[derive(Default)]
pub struct Seen {
    last: HashMap<String, (u64, i64)>,
}

impl Seen {
    pub fn fresh(&mut self, posts: Vec<XPost>, now: i64) -> Vec<XPost> {
        use std::hash::{Hash, Hasher};
        if self.last.len() > 5000 {
            self.last.clear();
        }
        posts
            .into_iter()
            .filter(|p| {
                let mut h = std::collections::hash_map::DefaultHasher::new();
                (&p.text, p.truncated, p.replies, p.reposts, p.likes, p.bookmarks, p.views).hash(&mut h);
                let sig = h.finish();
                match self.last.get(&p.post_id) {
                    Some((s, at)) if *s == sig && now - at < 60_000 => false,
                    _ => {
                        self.last.insert(p.post_id.clone(), (sig, now));
                        true
                    }
                }
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(role: &str, subrole: &str, label: &str, value: &str, url: &str, children: Vec<AxNode>) -> AxNode {
        AxNode { role: role.into(), subrole: subrole.into(), label: label.into(), title: label.into(), value: value.into(), url: url.into(), children }
    }
    fn text(v: &str) -> AxNode {
        node("AXStaticText", "", "", v, "", vec![])
    }
    fn link(label: &str, url: &str, kids: Vec<AxNode>) -> AxNode {
        node("AXLink", "", label, "", url, kids)
    }
    fn group(label: &str, kids: Vec<AxNode>) -> AxNode {
        node("AXGroup", "", label, "", "", kids)
    }
    fn stats(label: &str) -> AxNode {
        node(
            "AXGroup",
            "AXApplicationGroup",
            label,
            "",
            "",
            vec![node("AXButton", "", "3 Replies. Reply", "", "", vec![text("3")]), node("AXButton", "", "Bookmark", "", "", vec![])],
        )
    }
    /// The shape X exposes for one post (Studio spike, 2026-10-07), with
    /// invented people and words.
    fn article(body: Vec<AxNode>) -> AxNode {
        let mut kids = vec![group(
            "",
            vec![
                link("Mira Okafor Verified account", "https://x.com/miraok", vec![text("Mira Okafor"), node("AXImage", "", "Verified account", "", "", vec![])]),
                link("@miraok", "https://x.com/miraok", vec![text("@miraok")]),
                link("5 hours ago", "https://x.com/miraok/status/1900000000000000001", vec![text("5h")]),
                node("AXButton", "", "Grok actions", "", "", vec![]),
            ],
        )];
        kids.extend(body);
        node("AXGroup", "AXDocumentArticle", "", "", "", kids)
    }

    #[test]
    fn a_plain_post_reads_whole() {
        let a = article(vec![
            group("", vec![text("shipped the thing.\n\nit remembers what you promised.")]),
            stats("12 replies, 4 reposts, 210 likes, 31 bookmarks, 45264 views"),
        ]);
        let p = parse_article(&a).unwrap();
        assert_eq!(p.handle, "miraok");
        assert_eq!(p.author, "Mira Okafor");
        assert!(p.verified);
        assert_eq!(p.post_id, "1900000000000000001");
        assert_eq!(p.when_label, "5 hours ago");
        assert_eq!(p.text, "shipped the thing.\n\nit remembers what you promised.");
        assert_eq!((p.replies, p.reposts, p.likes, p.bookmarks, p.views), (Some(12), Some(4), Some(210), Some(31), Some(45264)));
        assert!(!p.truncated);
    }

    #[test]
    fn text_split_around_links_is_put_back_together() {
        let a = article(vec![
            group("", vec![
                text("big thanks to "),
                link("@teo", "https://x.com/teo", vec![text("@teo")]),
                text(" for the push. try it: "),
                link("jelly.ai", "https://t.co/abc", vec![text("jelly.ai")]),
                text(" "),
                link("#buildinpublic", "https://x.com/hashtag/buildinpublic", vec![text("#buildinpublic")]),
            ]),
            node("AXButton", "", "", "", "", vec![]),
            node("AXButton", "", "Show more", "", "", vec![]),
            stats("1 like, 20 views"),
        ]);
        let p = parse_article(&a).unwrap();
        assert_eq!(p.text, "big thanks to @teo for the push. try it: jelly.ai #buildinpublic");
        assert!(p.truncated);
        assert_eq!((p.likes, p.views, p.replies), (Some(1), Some(20), None), "a zero count is simply absent");
    }

    #[test]
    fn media_quotes_and_reposts_are_their_own_fields() {
        let mut a = article(vec![
            group("", vec![text("day 1 of the launch")]),
            link("", "https://x.com/miraok/status/1900000000000000001/photo/1", vec![node("AXImage", "", "Image", "", "", vec![])]),
            group("Embedded video", vec![node("AXImage", "", "Embedded video", "", "", vec![]), node("AXButton", "", "Play Video. 1 minute 4 seconds long", "", "", vec![])]),
            group("Quote Sam Ray @samray Oct 5 the original idea", vec![
                text("Quote"),
                link("Sam Ray @samray Oct 5 the original idea", "", vec![text("Sam Ray"), text("@samray"), group("Oct 5", vec![text("Oct 5")]), text("the original idea")]),
            ]),
            stats("2 replies, 9 likes, 800 views"),
        ]);
        a.children.insert(0, link("Lee Park reposted", "https://x.com/leepark", vec![text("Lee Park"), text(" reposted")]));
        let p = parse_article(&a).unwrap();
        assert_eq!(p.text, "day 1 of the launch", "media and the quote are not text");
        assert_eq!(p.media, vec!["image".to_string(), "video 64s".to_string()]);
        assert_eq!(p.quoted_handle.as_deref(), Some("samray"));
        assert_eq!(p.quoted_text.as_deref(), Some("the original idea"));
        assert_eq!(p.reposted_by.as_deref(), Some("Lee Park"));
        assert_eq!(p.handle, "miraok", "the post's author, not the reposter");
    }

    /// Live 2026-10-07: an X article's title and preview came out as
    /// "Own Your IntelligenceWe seem…", an author as "Square profile
    /// picture", and emoji would have been counted as photos.
    #[test]
    fn blocks_emoji_and_avatars_read_as_people_see_them() {
        let mut a = article(vec![
            group("", vec![text("Own Your Intelligence"), text("We seem prepared to believe"), node("AXImage", "", "🔥", "", "", vec![]), text(" anything")]),
            stats("3 likes, 90 views"),
        ]);
        // The avatar link comes before the name link.
        a.children[0].children.insert(0, link("Square profile picture", "https://x.com/miraok", vec![]));
        let p = parse_article(&a).unwrap();
        assert_eq!(p.text, "Own Your Intelligence\nWe seem prepared to believe🔥 anything");
        assert!(p.media.is_empty(), "an emoji is not a photo: {:?}", p.media);
        assert_eq!(p.author, "Mira Okafor");
        assert_eq!(surface_of("https://x.com/i/grok"), "grok");
    }

    #[test]
    fn ads_and_replies_are_recognised() {
        let ad = node(
            "AXGroup",
            "AXDocumentArticle",
            "",
            "",
            "",
            vec![link("Brand Verified account", "https://x.com/brand", vec![]), text("Buy it now"), text("Ad"), stats("5 replies, 100 likes")],
        );
        assert!(parse_article(&ad).is_none(), "an ad is not a post");
        let reply = article(vec![
            group("", vec![text("Replying to "), link("@teo", "https://x.com/teo", vec![]), text("\nagreed, ship it")]),
            stats("1 like"),
        ]);
        let p = parse_article(&reply).unwrap();
        assert_eq!(p.replying_to.as_deref(), Some("@teo"));
        assert_eq!(p.text, "agreed, ship it");
    }

    #[test]
    fn where_and_when_are_read_from_the_page() {
        assert_eq!(surface_of("https://x.com/home"), "feed");
        assert_eq!(surface_of("https://x.com/i/bookmarks"), "bookmarks");
        assert_eq!(surface_of("https://x.com/i/history"), "bookmarks", "where X keeps bookmarks now");
        assert_eq!(surface_of("https://x.com/i/history/likes"), "likes");
        assert_eq!(surface_of("https://x.com/miraok/likes"), "likes: @miraok");
        assert_eq!(surface_of("https://x.com/search?q=just%20launched&src=typed_query&f=live"), "search: just launched");
        assert_eq!(surface_of("https://x.com/miraok"), "profile: @miraok");
        assert_eq!(surface_of("https://x.com/miraok/status/123"), "post");
        assert!(!is_x_url("https://example.com/x.com"));
        let seen = 1_800_000_000_000;
        assert_eq!(posted_at("5 hours ago", seen), (Some(seen - 5 * 3_600_000), "hour"));
        assert_eq!(posted_at("12 minutes ago", seen).1, "minute");
        let (at, p) = posted_at("Oct 3", seen);
        assert_eq!(p, "day");
        assert!(at.is_some_and(|t| t < seen));
        assert_eq!(count("3.1K"), Some(3100));
        assert_eq!(count("1,204"), Some(1204));
        assert_eq!(video_seconds("Play Video. 2 minutes 17 seconds long"), Some(137));
    }

    #[test]
    fn stored_posts_update_in_place_and_file_into_the_collection() {
        let storage = Storage::in_memory_for_tests();
        let now = 1_800_000_000_000;
        let a = article(vec![group("", vec![text("short version")]), node("AXButton", "", "Show more", "", "", vec![]), stats("1 like, 10 views")]);
        let mut p = parse_article(&a).unwrap();
        let col = start_collection(&storage, "Launch posts").unwrap();
        assert!(col.active);
        assert_eq!(store(&storage, &[p.clone()], "https://x.com/search?q=launching", Some("me_handle"), now), 1);
        // Seen again later, opened in full and with more likes.
        p.text = "short version, and the rest of it".into();
        p.truncated = false;
        p.likes = Some(9);
        stop_collection(&storage);
        store(&storage, &[p.clone()], "https://x.com/i/bookmarks", None, now + 60_000);
        let s = summary(&storage);
        assert_eq!((s.posts, s.bookmarked, s.mine), (1, 1, 0));
        assert_eq!(s.my_handle.as_deref(), Some("me_handle"));
        let got = &collection_posts(&storage, &col.id, 10)[0];
        assert_eq!(got.text, "short version, and the rest of it");
        assert!(!got.truncated && got.bookmarked);
        assert_eq!(got.likes, Some(9));
        assert_eq!(got.posted_precision, "hour");
        assert_eq!(collections(&storage)[0].posts, 1);
        assert!(!collections(&storage)[0].active);
        // Your own post is known by your handle.
        let mut mine = p.clone();
        mine.post_id = "1900000000000000002".into();
        mine.handle = "me_handle".into();
        store(&storage, &[mine], "https://x.com/me_handle", None, now);
        assert_eq!(posts_where(&storage, "mine", 10).len(), 1);
        // A history of the reader's own post: a look now, none 5 minutes
        // later, another 15 minutes later -- with its age when known.
        let snaps = |s: &Storage| s.with_conn(|c| c.query_row("SELECT COUNT(*) FROM social_post_snapshots", [], |r| r.get::<_, i64>(0)).unwrap());
        assert_eq!(snaps(&storage), 1);
        let mut mine_later = p.clone();
        mine_later.post_id = "1900000000000000002".into();
        mine_later.handle = "me_handle".into();
        store(&storage, &[mine_later.clone()], "https://x.com/me_handle", None, now + 5 * 60_000);
        assert_eq!(snaps(&storage), 1, "not twice in ten minutes");
        store(&storage, &[mine_later], "https://x.com/me_handle", None, now + 15 * 60_000);
        assert_eq!(snaps(&storage), 2);
        let age: Option<i64> = storage.with_conn(|c| c.query_row("SELECT age_min FROM social_post_snapshots ORDER BY seen_at LIMIT 1", [], |r| r.get(0)).unwrap());
        assert_eq!(age, Some(300), "posted 5 hours before it was seen");
        // Liked: on the likes page, or the reader's own likes tab -- not someone else's.
        let mut a2 = p.clone();
        a2.post_id = "1900000000000000003".into();
        let mut a3 = p.clone();
        a3.post_id = "1900000000000000004".into();
        store(&storage, &[a2], "https://x.com/i/history/likes", None, now);
        store(&storage, &[a3.clone()], "https://x.com/miraok/likes", None, now);
        assert_eq!(summary(&storage).liked, 1);
        a3.post_id = "1900000000000000005".into();
        store(&storage, &[a3], "https://x.com/me_handle/likes", None, now);
        assert_eq!(summary(&storage).liked, 2);
        assert_eq!(forget_all(&storage), 5);
        assert_eq!(summary(&storage).posts, 0);
    }

    /// What the running app has read from X, from a copy of its database:
    /// `JELLY_ENV=staging cargo test --lib db_social_check -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn db_social_check() {
        let Some(storage) = Storage::open_copy_for_tests() else { return };
        let s = summary(&storage);
        eprintln!("{s:#?}");
        let posts = storage.with_conn(|c| {
            c.prepare(&format!("SELECT {POST_COLUMNS} FROM social_posts p ORDER BY p.last_seen_at DESC LIMIT 400"))
                .and_then(|mut st| st.query_map([], row_to_post).map(|rows| rows.filter_map(Result::ok).collect::<Vec<_>>()))
                .unwrap_or_default()
        });
        let n = posts.len().max(1) as f64;
        let share = |f: &dyn Fn(&StoredPost) -> bool| format!("{:.0}%", posts.iter().filter(|p| f(p)).count() as f64 * 100.0 / n);
        eprintln!(
            "{} posts: text {} · author {} · time {} (hour-precise {}) · views {} · likes {} · bookmarks {} · media {} · quotes {} · truncated {}",
            posts.len(),
            share(&|p| !p.text.is_empty()),
            share(&|p| !p.author.is_empty()),
            share(&|p| p.posted_at.is_some()),
            share(&|p| p.posted_precision != "day"),
            share(&|p| p.views.is_some()),
            share(&|p| p.likes.is_some()),
            share(&|p| p.bookmarks.is_some()),
            share(&|p| !p.media.is_empty()),
            share(&|p| p.quoted_handle.is_some()),
            share(&|p| p.truncated),
        );
        // Which addresses the reader's X pages had (only the path shape).
        let urls: Vec<String> = storage.with_conn(|c| {
            c.prepare("SELECT DISTINCT page_url FROM events WHERE page_url LIKE '%x.com/i/%' AND ts_utc > ?1 LIMIT 20")
                .and_then(|mut st| st.query_map([crate::jobs::now_ms() - 3 * 3_600_000], |r| r.get::<_, String>(0)).map(|rows| rows.filter_map(Result::ok).collect()))
                .unwrap_or_default()
        });
        eprintln!("x.com/i/ pages: {urls:?}");
        for p in posts.iter().take(6) {
            eprintln!(
                "- @{} ({}) {} · {:?} likes, {:?} views, {:?} bookmarks · media {:?}\n  {}",
                p.handle,
                p.author,
                p.posted_precision,
                p.likes,
                p.views,
                p.bookmarks,
                p.media,
                p.text.chars().take(140).collect::<String>().replace('\n', " / ")
            );
        }
    }

    #[test]
    fn linkedin_posts_stored_with_their_header_are_swept_once() {
        let storage = Storage::in_memory_for_tests();
        storage.with_conn(|c| {
            for (id, author, text) in [("li:bad", "Asha Rao", "Asha Rao Premium Profile 3rd+We built a timer."), ("li:ok", "Ravi Menon", "We shipped offline mode."), ("x:1", "Asha Rao", "Asha Rao on X")] {
                c.execute(
                    "INSERT INTO social_posts (id, platform, url, handle, author, text, first_seen_at, last_seen_at) VALUES (?1, ?2, '', 'h', ?3, ?4, 1, 1)",
                    params![id, if id.starts_with("li") { "linkedin" } else { "x" }, author, text],
                )
                .unwrap();
            }
            c.execute("INSERT INTO social_sightings (post_id, surface, day, seen_at) VALUES ('li:bad', 'feed', 'd', 1)", []).unwrap();
        });
        assert_eq!(sweep_linkedin_header_leak(&storage), 1, "only the LinkedIn post that starts with its header");
        assert_eq!(summary(&storage).posts, 2, "X and the clean LinkedIn post stay");
        assert_eq!(sweep_linkedin_header_leak(&storage), 0, "once");
    }

    #[test]
    fn an_author_is_found_by_link_name_or_handle() {
        let storage = Storage::in_memory_for_tests();
        assert_eq!(resolve_author(&storage, "linkedin.com/in/ines-duarte/"), "in/ines-duarte");
        assert_eq!(resolve_author(&storage, "www.linkedin.com/company/tidepool?trk=x"), "company/tidepool");
        assert_eq!(resolve_author(&storage, "@maraokafor_writes"), "maraokafor_writes");
        storage.with_conn(|c| {
            c.execute(
                "INSERT INTO social_posts (id, platform, url, handle, author, text, first_seen_at, last_seen_at)
                 VALUES ('li:1', 'linkedin', '', 'in/ines-duarte', 'Ines Duarte', 'a post', 1, 1)",
                [],
            )
            .unwrap();
        });
        assert_eq!(resolve_author(&storage, "ines duarte"), "in/ines-duarte", "a name finds the profile Jelly read");
        assert_eq!(resolve_author(&storage, "Nobody Here"), "Nobody Here");
    }

    /// What the running app has read from LinkedIn:
    /// `JELLY_ENV=staging cargo test --lib db_linkedin_check -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn db_linkedin_check() {
        let Some(storage) = Storage::open_copy_for_tests() else { return };
        let s = summary(&storage);
        eprintln!("by platform {:?} · linkedin profile {:?}", s.by_platform, s.linkedin_handle);
        // Nothing read? Capture skips LinkedIn unless it is on the reading
        // list (when one was chosen) and Studio is on for this person.
        eprintln!(
            "reading list chosen {} · linkedin.com on it {} · studio on {}",
            crate::reading::chosen(&storage),
            crate::reading::may_read(&storage, "Google Chrome", Some("https://www.linkedin.com/feed/")),
            crate::features::enabled(&storage, "screen_studio")
        );
        let pages: Vec<(String, i64)> = storage.with_conn(|c| {
            c.prepare("SELECT page_url, MAX(ts_utc) FROM events WHERE page_url LIKE '%linkedin.com%' GROUP BY page_url ORDER BY 2 DESC LIMIT 8")
                .and_then(|mut st| st.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).map(|rows| rows.filter_map(Result::ok).collect()))
                .unwrap_or_default()
        });
        eprintln!("linkedin pages seen in events: {pages:?}");
        let (posts, places): (Vec<StoredPost>, Vec<(String, i64)>) = storage.with_conn(|c| {
            let posts = c
                .prepare(&format!("SELECT {POST_COLUMNS} FROM social_posts p WHERE p.platform = 'linkedin' ORDER BY p.last_seen_at DESC LIMIT 400"))
                .and_then(|mut st| st.query_map([], row_to_post).map(|rows| rows.filter_map(Result::ok).collect()))
                .unwrap_or_default();
            let places = c
                .prepare("SELECT last_surface, COUNT(*) FROM social_posts WHERE platform = 'linkedin' GROUP BY last_surface ORDER BY 2 DESC")
                .and_then(|mut st| st.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).map(|rows| rows.filter_map(Result::ok).collect()))
                .unwrap_or_default();
            (posts, places)
        });
        let n = posts.len().max(1) as f64;
        let share = |f: &dyn Fn(&StoredPost) -> bool| format!("{:.0}%", posts.iter().filter(|p| f(p)).count() as f64 * 100.0 / n);
        eprintln!(
            "{} posts: text {} · author {} · headline {} · time {} · reactions {} · comments {} · reposts {} · media {} · truncated {} · saved {} · liked {} · mine {}",
            posts.len(),
            share(&|p| !p.text.is_empty()),
            share(&|p| !p.author.is_empty()),
            share(&|p| p.headline.is_some()),
            share(&|p| p.posted_at.is_some()),
            share(&|p| p.likes.is_some()),
            share(&|p| p.replies.is_some()),
            share(&|p| p.reposts.is_some()),
            share(&|p| !p.media.is_empty()),
            share(&|p| p.truncated),
            share(&|p| p.bookmarked),
            share(&|p| p.liked),
            share(&|p| p.is_mine),
        );
        eprintln!("where: {places:?}");
        // Header text that leaked into the body: the author's name (and
        // "2nd" / "Verified Profile") at the start of the text.
        let leaked: Vec<&StoredPost> = posts.iter().filter(|p| !p.author.is_empty() && p.text.starts_with(p.author.as_str())).collect();
        eprintln!("text starting with the author's name: {} of {}", leaked.len(), posts.len());
        for p in leaked.iter().take(5) {
            eprintln!("  LEAK {} | headline {:?} | {:?}", p.author, p.headline, p.text.chars().take(90).collect::<String>());
        }
        for p in posts.iter().take(6) {
            eprintln!(
                "- {} ({}) · {:?} · {} · {:?} reactions, {:?} comments · media {:?}\n  {}",
                p.handle,
                p.author,
                p.headline,
                p.posted_precision,
                p.likes,
                p.replies,
                p.media,
                p.text.chars().take(140).collect::<String>().replace('\n', " / ")
            );
        }
    }

    #[test]
    fn posts_are_found_by_words_and_by_where_they_were_kept() {
        let storage = Storage::in_memory_for_tests();
        let now = 1_800_000_000_000;
        let a = article(vec![group("", vec![text("our memory agent remembers every call")]), stats("1 like")]);
        let mut p = parse_article(&a).unwrap();
        store(&storage, &[p.clone()], "https://x.com/i/history", None, now);
        p.post_id = "1900000000000000009".into();
        p.text = "a launch video about a coffee grinder".into();
        start_collection(&storage, "Launches").unwrap();
        store(&storage, &[p], "https://x.com/search?q=launch", None, now);
        stop_collection(&storage);
        assert_eq!(search(&storage, "memory agent", "", 5).len(), 1);
        assert_eq!(search(&storage, "memory", "bookmarks", 5).len(), 1);
        assert_eq!(search(&storage, "coffee", "bookmarks", 5).len(), 0, "not among the bookmarks");
        assert_eq!(search(&storage, "", "launches", 5).len(), 1, "a collection by name");
        assert_eq!(search(&storage, "", "", 5).len(), 2, "no words: the most recent");
    }

    #[test]
    fn the_same_look_is_not_written_twice_a_second() {
        let a = article(vec![group("", vec![text("hello")]), stats("1 like")]);
        let p = parse_article(&a).unwrap();
        let mut seen = Seen::default();
        assert_eq!(seen.fresh(vec![p.clone()], 0).len(), 1);
        assert_eq!(seen.fresh(vec![p.clone()], 900).len(), 0);
        let mut more = p.clone();
        more.likes = Some(2);
        assert_eq!(seen.fresh(vec![more], 1800).len(), 1, "changed stats are written");
        assert_eq!(seen.fresh(vec![p], 70_000).len(), 1, "and a minute later anyway");
    }
}
