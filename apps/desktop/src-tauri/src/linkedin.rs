//! Posts read off LinkedIn as the reader scrolls -- Studio's second
//! platform, after X (`social.rs`).
//!
//! The Studio LinkedIn spike (2026-10-07, two probes in Chrome) found two
//! layouts, and the parser reads both by the words LinkedIn writes for
//! screen readers, never by its class names, which in the new feed are
//! scrambled ("ebtl3e") and change between releases:
//!
//! - **The new feed.** A post is a group whose first child is a hidden
//!   heading, "Feed post". The author is named by "Hide post by <name>" and
//!   "Open control menu for post by <name>"; their links say "View
//!   <name>'s profile" or "<name> Premium Profile 3rd+"; the headline
//!   ("Co-founder at ...") follows the name; the time reads "12h •" or
//!   "Oct 3 •"; the text is plain static text with mentions as links
//!   ("View company: Y Combinator"); counts are links: "149 reactions",
//!   "2 reposts", "41 comments". Ads say "Promoted".
//! - **Company pages** (the older layout): the post is an `AXDocumentArticle`
//!   with the same counts as buttons and links ("37 reactions", "2 comments
//!   on X's post", "1 repost of X's post") and "…more" when cut.
//!
//! LinkedIn shows no permanent link per post in the feed, so a post is
//! known by a fingerprint of its author and the opening of its text. And it
//! shows no view counts on other people's posts, so how a post did is its
//! reactions, comments and reposts, not a rate per view.

use crate::social::{AxNode, XPost};

fn path(url: &str) -> Option<&str> {
    let (scheme, rest) = url.split_once("://")?;
    if !matches!(scheme, "https" | "http") {
        return None;
    }
    let rest = rest.strip_prefix("www.").unwrap_or(rest);
    let rest = rest.strip_prefix("linkedin.com")?;
    Some(rest.split(['?', '#']).next().unwrap_or("").trim_end_matches('/'))
}

pub fn is_linkedin_url(url: &str) -> bool {
    path(url).is_some()
}

/// "https://www.linkedin.com/in/some-one/..." -> "in/some-one"; a company
/// page -> "company/acme". The handle Studio keeps for a LinkedIn author.
pub fn profile_of(url: &str) -> Option<String> {
    let p = path(url)?.trim_start_matches('/');
    let mut parts = p.split('/');
    match (parts.next(), parts.next()) {
        (Some(kind @ ("in" | "company")), Some(slug)) if !slug.is_empty() => Some(format!("{kind}/{slug}")),
        _ => None,
    }
}

/// Where on LinkedIn the reader is: "feed", "bookmarks" (saved posts),
/// "search: …", "profile: in/…", "company: …", "post".
pub fn surface_of(url: &str) -> String {
    let Some(p) = path(url) else { return "other".into() };
    let p = p.trim_start_matches('/');
    if p.is_empty() || p == "feed" || p.starts_with("feed/") && !p.starts_with("feed/update") {
        return "feed".into();
    }
    if p.starts_with("my-items/saved-posts") || p.starts_with("my-items") {
        return "bookmarks".into();
    }
    if p.starts_with("feed/update") || p.starts_with("posts/") {
        return "post".into();
    }
    if p.starts_with("search/results") {
        let q = url.split_once('?').map(|(_, q)| q).unwrap_or("").split('&').find_map(|kv| kv.strip_prefix("keywords=")).unwrap_or("");
        return format!("search: {}", q.replace("%20", " ").replace('+', " "));
    }
    if let Some(prof) = profile_of(url) {
        // Someone's reactions: the reader's own are their likes (`store`).
        if p.contains("/recent-activity/reactions") {
            return format!("likes: {prof}");
        }
        return if prof.starts_with("company/") { format!("company: {}", &prof[8..]) } else { format!("profile: {prof}") };
    }
    p.split('/').next().unwrap_or("other").to_string()
}

/// The reader's own profile, from the identity card at the top of the
/// feed: a link to /in/<slug> labelled "Name, headline, place, ...".
/// Returns (handle, name).
pub fn me_from_link(label: &str, url: &str) -> Option<(String, String)> {
    let handle = profile_of(url).filter(|h| h.starts_with("in/"))?;
    if label.matches(", ").count() < 2 {
        return None;
    }
    let name = label.split(", ").next()?.trim().to_string();
    (!name.is_empty()).then_some((handle, name))
}

/// A stable fingerprint: FNV-1a over the author and the opening of the
/// text. Stable across releases, unlike Rust's own hasher.
fn fingerprint(author: &str, text: &str) -> String {
    let norm: String = text.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase().chars().take(160).collect();
    let mut h: u64 = 0xcbf29ce484222325;
    for b in author.to_lowercase().bytes().chain([0u8]).chain(norm.bytes()) {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    format!("{h:016x}")
}

fn count(s: &str) -> Option<i64> {
    let s = s.trim().replace(',', "");
    let (num, mul) = match s.chars().last()? {
        'K' | 'k' => (&s[..s.len() - 1], 1_000.0),
        'M' | 'm' => (&s[..s.len() - 1], 1_000_000.0),
        _ => (s.as_str(), 1.0),
    };
    num.parse::<f64>().ok().map(|n| (n * mul).round() as i64)
}

/// "149 reactions", "2 comments on Acme's post", "1 repost of X's post".
fn read_count(label: &str, p: &mut XPost) -> bool {
    let l = label.trim();
    let mut words = l.split_whitespace();
    let (Some(n), Some(what)) = (words.next(), words.next()) else { return false };
    let Some(n) = count(n) else { return false };
    let slot = match what.to_lowercase().trim_end_matches('s') {
        "reaction" => &mut p.likes,
        "comment" => &mut p.replies,
        "repost" => &mut p.reposts,
        _ => return false,
    };
    *slot = Some(n);
    true
}

/// "12h •", "1d", "3w", "2mo", "1yr", "Oct 3 •", "Sep 15, 2024 •".
fn time_label(s: &str) -> Option<String> {
    let t = s.trim().trim_end_matches('•').trim();
    let rel = t.len() <= 5 && {
        let digits: String = t.chars().take_while(|c| c.is_ascii_digit()).collect();
        let unit = &t[digits.len()..];
        !digits.is_empty() && matches!(unit, "s" | "m" | "h" | "d" | "w" | "mo" | "yr")
    };
    let months = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
    let date = months.iter().any(|m| t.starts_with(m)) && t.split_whitespace().nth(1).is_some_and(|d| d.trim_end_matches(',').parse::<u32>().is_ok());
    (rel || date).then(|| t.to_string())
}

/// When a LinkedIn time label was posted, and how precisely that is
/// known -- the same shape as `social::posted_at`.
pub fn posted_at(label: &str, seen_at: i64) -> (Option<i64>, &'static str) {
    let t = label.trim();
    let digits: String = t.chars().take_while(|c| c.is_ascii_digit()).collect();
    if let Ok(n) = digits.parse::<i64>() {
        let unit = &t[digits.len()..];
        let (ms, precision) = match unit {
            "s" | "m" => (n * 60_000, "minute"),
            "h" => (n * 3_600_000, "hour"),
            "d" => (n * 86_400_000, "day"),
            "w" => (n * 7 * 86_400_000, "day"),
            "mo" => (n * 30 * 86_400_000, "day"),
            "yr" => (n * 365 * 86_400_000, "day"),
            _ => return crate::social::posted_at(t, seen_at),
        };
        return (Some(seen_at - ms), precision);
    }
    // "Oct 3", "Sep 15, 2024": the same reading as X's dates.
    crate::social::posted_at(t, seen_at)
}

/// The name a profile link stands for: "View Asha Rao’s profile",
/// "Asha Rao Premium Profile 3rd+", "View: Acme 7,200 followers",
/// "Acme, graphic.".
fn name_in_link(label: &str) -> String {
    let mut l = label.trim().to_string();
    for p in ["View: ", "View "] {
        if let Some(rest) = l.strip_prefix(p) {
            l = rest.to_string();
        }
    }
    for s in ["’s profile", "'s profile", ", graphic.", " graphic."] {
        if let Some(i) = l.find(s) {
            l.truncate(i);
        }
    }
    for marker in [" Premium Profile", " Verified Profile", " Verified profile", " 1st", " 2nd", " 3rd+", " followers"] {
        if let Some(i) = l.find(marker) {
            l.truncate(i);
        }
    }
    // "Acme 7,200" once " followers" is gone.
    let trimmed = l.trim_end_matches(|c: char| c.is_ascii_digit() || c == ',' || c == ' ').to_string();
    if trimmed.is_empty() { l.trim().to_string() } else { trimmed.trim().to_string() }
}

/// Is this node itself a post: an article, or a group that opens with the
/// hidden "Feed post" heading.
pub fn is_post_root(n: &AxNode) -> bool {
    if n.is_article() {
        return true;
    }
    n.role == "AXGroup"
        && n.children.first().is_some_and(|h| {
            h.role == "AXHeading" && (h.title.starts_with("Feed post") || h.children.iter().any(|t| t.value.starts_with("Feed post")))
        })
}

/// Every post inside a node: nested posts (a company page's carousel
/// holds several) each parsed on their own.
pub fn posts_in(root: &AxNode) -> Vec<XPost> {
    let mut nested: Vec<&AxNode> = Vec::new();
    fn find<'a>(n: &'a AxNode, out: &mut Vec<&'a AxNode>, top: bool) {
        if !top && is_post_root(n) {
            out.push(n);
            return;
        }
        for c in &n.children {
            find(c, out, false);
        }
    }
    find(root, &mut nested, true);
    let mut out: Vec<XPost> = nested.iter().flat_map(|n| posts_in(n)).collect();
    if let Some(p) = parse_post(root) {
        out.push(p);
    }
    out
}

const CONTEXT: [&str; 10] = [
    "likes this",
    "loves this",
    "celebrates this",
    "supports this",
    "finds this insightful",
    "finds this funny",
    "is curious about this",
    "commented on this",
    "reposted this",
    "follows",
];

/// One post, from its own node (nested posts are skipped). None for an
/// ad, a suggestion block, or anything without an author and some text.
pub fn parse_post(root: &AxNode) -> Option<XPost> {
    // First pass: who wrote it (the post's own menu buttons name them),
    // whether it is an ad, and whether someone you know engaged with it.
    let mut author = String::new();
    let mut ad = false;
    let mut has_context = false;
    fn scan(n: &AxNode, top: bool, author: &mut String, ad: &mut bool, ctx: &mut bool) {
        if !top && is_post_root(n) {
            return;
        }
        let l = n.label.trim();
        for p in ["Hide post by ", "Open control menu for post by "] {
            if let (Some(rest), true) = (l.strip_prefix(p), author.is_empty()) {
                *author = rest.trim().to_string();
            }
        }
        if n.value.trim() == "Promoted" || l == "Promoted" {
            *ad = true;
        }
        if CONTEXT.iter().any(|c| n.value.trim().ends_with(c)) {
            *ctx = true;
        }
        for c in &n.children {
            scan(c, false, author, ad, ctx);
        }
    }
    scan(root, true, &mut author, &mut ad, &mut has_context);
    if ad {
        return None;
    }
    let mut w = Walk {
        post: XPost { platform: "linkedin".into(), ..Default::default() },
        author,
        has_context,
        body: false,
        done: false,
        pieces: Vec::new(),
        last_static: false,
        last_name: String::new(),
        seen_author: false,
    };
    for c in &root.children {
        w.visit(c);
    }
    let Walk { mut post, author, pieces, .. } = w;
    let mut text = pieces.concat().replace(" \n", "\n");
    while text.contains("\n\n\n") {
        text = text.replace("\n\n\n", "\n\n");
    }
    post.text = text.trim().to_string();
    if author.is_empty() || (post.text.is_empty() && post.media.is_empty()) {
        return None;
    }
    post.author = author.clone();
    if post.handle.is_empty() {
        post.handle = format!("name/{}", author.to_lowercase().replace(' ', "-"));
    }
    post.post_id = fingerprint(&post.handle, &post.text);
    if post.url.is_empty() {
        post.url = if post.handle.starts_with("company/") {
            format!("https://www.linkedin.com/{}/posts/", post.handle)
        } else if post.handle.starts_with("in/") {
            format!("https://www.linkedin.com/{}/recent-activity/all/", post.handle)
        } else {
            String::new()
        };
    }
    Some(post)
}

struct Walk {
    post: XPost,
    author: String,
    has_context: bool,
    /// Past the time label: what follows is the post's text.
    body: bool,
    /// Past the counts and the reaction bar: nothing more to read.
    done: bool,
    pieces: Vec<String>,
    last_static: bool,
    /// The last person named by a link, for "<name> reposted this".
    last_name: String,
    seen_author: bool,
}

impl Walk {
    fn visit(&mut self, n: &AxNode) {
        if self.done || is_post_root(n) {
            return;
        }
        let label = if n.label.trim().is_empty() { n.title.trim() } else { n.label.trim() };
        if (n.role == "AXLink" || n.role == "AXButton") && read_count(label, &mut self.post) {
            self.body = false;
            return;
        }
        if label.starts_with("Reaction button state") || label == "React Like" || label == "Open reactions menu" {
            self.done = true;
            return;
        }
        match n.role.as_str() {
            "AXLink" => {
                if self.link(n, label) {
                    return;
                }
            }
            "AXStaticText" => {
                self.text(&n.value);
                return;
            }
            "AXImage" | "AXButton" => {
                let l = label.to_lowercase();
                if l.contains("play video") || l == "video player" {
                    if !self.post.media.iter().any(|m| m.starts_with("video")) {
                        self.post.media.push("video".into());
                    }
                } else if l == "view image" || l.starts_with("activate to view larger image") {
                    let alt: String = label.split(", ").skip(1).collect::<Vec<_>>().join(", ");
                    let alt = alt.trim_start_matches("View image").trim_matches(|c: char| c == ',' || c.is_whitespace()).to_string();
                    self.post.media.push(if alt.is_empty() { "image".into() } else { format!("image: {alt}") });
                }
                return;
            }
            _ => {}
        }
        for c in &n.children {
            self.visit(c);
        }
    }

    /// Returns whether the link was read whole (its children skipped).
    fn link(&mut self, n: &AxNode, label: &str) -> bool {
        if n.url.contains("urn:li:activity") || n.url.contains("/feed/update/") {
            self.post.url = n.url.clone();
        }
        if !self.body {
            if let Some(h) = profile_of(&n.url) {
                let who = name_in_link(label);
                if !who.is_empty() {
                    self.last_name = who.clone();
                }
                if !self.author.is_empty() && who.eq_ignore_ascii_case(&self.author) {
                    self.post.handle = h;
                    self.post.verified |= label.contains("Verified");
                    self.seen_author = true;
                } else if self.author.is_empty() && !self.has_context && !who.is_empty() && self.post.handle.is_empty() {
                    self.author = who;
                    self.post.handle = h;
                    self.seen_author = true;
                }
            }
            return true;
        }
        // LinkedIn names the author a second time just after the time
        // label -- a link labelled "Asha Rao Premium Profile Following"
        // around an empty group (live feed, 2026-10-07: 85 of 86 posts
        // began with it). Before any text, a link to the author is
        // header, not post.
        if self.pieces.iter().all(|p| p.trim().is_empty()) {
            let to_author = profile_of(&n.url).is_some_and(|h| h == self.post.handle)
                || (!self.author.is_empty() && label.starts_with(self.author.as_str()));
            if to_author {
                return true;
            }
        }
        if label.contains("see more") || label == "…more" {
            self.post.truncated = true;
            return true;
        }
        if label.is_empty() {
            // An image or card wrapped in a link: read what is inside.
            return false;
        }
        let piece = if let Some(c) = label.strip_prefix("View company: ") {
            c.to_string()
        } else if label.starts_with("View ") && label.contains("profile") {
            name_in_link(label)
        } else if let Some(t) = label.strip_prefix("hashtag ") {
            t.to_string()
        } else {
            label.to_string()
        };
        if self.last_static && self.pieces.last().is_some_and(|p| !p.ends_with(char::is_whitespace)) {
            self.pieces.push(" ".into());
        }
        self.pieces.push(piece);
        self.last_static = false;
        true
    }

    fn text(&mut self, v: &str) {
        let t = v.trim();
        if !self.body {
            if let Some(when) = time_label(t) {
                self.post.when_label = when;
                self.body = true;
                return;
            }
            if let Some(c) = CONTEXT.iter().find(|c| t.ends_with(*c)) {
                if *c == "reposted this" {
                    self.post.reposted_by = Some(self.last_name.clone()).filter(|n| !n.is_empty());
                }
                return;
            }
            // The headline: the first real line after the author's name.
            if t.eq_ignore_ascii_case(&self.author) {
                self.seen_author = true;
            } else if self.seen_author
                && self.post.headline.is_none()
                && t.chars().count() >= 4
                && !t.starts_with('•')
                && !t.ends_with("followers")
                && t != "Visit website"
                && !t.starts_with("Feed post")
            {
                self.post.headline = Some(t.chars().take(160).collect());
            }
            return;
        }
        if t == "…more" || t == "...more" || t == "see more" {
            self.post.truncated = true;
            return;
        }
        if v.is_empty() {
            return;
        }
        // Two runs of plain text with nothing between them are two lines;
        // text split around a link is one.
        if self.last_static && !t.is_empty() && self.pieces.last().is_some_and(|p| !p.ends_with(char::is_whitespace)) && !v.starts_with(char::is_whitespace) {
            self.pieces.push("\n".into());
        }
        self.pieces.push(v.to_string());
        self.last_static = !t.is_empty();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(role: &str, label: &str, value: &str, url: &str, children: Vec<AxNode>) -> AxNode {
        AxNode { role: role.into(), subrole: String::new(), label: label.into(), title: String::new(), value: value.into(), url: url.into(), children }
    }
    fn text(v: &str) -> AxNode {
        node("AXStaticText", "", v, "", vec![])
    }
    fn group(kids: Vec<AxNode>) -> AxNode {
        node("AXGroup", "", "", "", kids)
    }

    /// The new feed's shape (spike, 2026-10-07), with invented people.
    fn feed_post() -> AxNode {
        group(vec![
            node("AXHeading", "", "", "", vec![text("Feed post")]),
            node("AXLink", "View Ravi Menon’s profile", "", "https://www.linkedin.com/in/ravi-menon/", vec![]),
            group(vec![node("AXLink", "View Ravi Menon’s profile", "", "https://www.linkedin.com/in/ravi-menon/", vec![text("Ravi Menon")]), text(" "), text("likes this")]),
            node("AXButton", "Open control menu for post by Asha Rao", "", "", vec![]),
            node("AXButton", "Hide post by Asha Rao", "", "", vec![]),
            node("AXLink", "Asha Rao Premium Profile 3rd+", "", "https://www.linkedin.com/in/asha-rao-12/", vec![text("Asha Rao"), text("• 3rd+")]),
            text("Co-founder at Tidepool (YC F26)"),
            text("Oct 3 •"),
            node("AXImage", "Visibility: Global", "", "", vec![]),
            // The author again, after the time (live feed, 2026-10-07).
            node("AXLink", "Asha Rao Premium Profile 3rd+", "", "https://www.linkedin.com/in/asha-rao-12/", vec![group(vec![])]),
            node("AXButton", "Follow Asha Rao", "", "", vec![]),
            group(vec![
                text("60 days to go until"),
                text(" "),
                node("AXLink", "View company: Y Combinator", "", "https://www.linkedin.com/company/y-combinator/", vec![text("Y Combinator")]),
                text(" "),
                text("Demo Day."),
                text("We built a countdown timer to keep ourselves honest."),
            ]),
            node("AXLink", "", "", "", vec![node("AXImage", "View image", "", "", vec![])]),
            node("AXLink", "149 reactions", "", "", vec![text("149"), text(" reactions")]),
            node("AXLink", "41 comments", "", "", vec![]),
            node("AXLink", "2 reposts", "", "", vec![]),
            node("AXButton", "Reaction button state: Like", "", "", vec![]),
            node("AXTextArea", "Text editor for creating comment", "Add a comment...", "", vec![]),
        ])
    }

    #[test]
    fn a_new_feed_post_reads_whole() {
        let p = parse_post(&feed_post()).unwrap();
        assert_eq!(p.platform, "linkedin");
        assert_eq!(p.author, "Asha Rao", "the author, not the friend who liked it");
        assert_eq!(p.handle, "in/asha-rao-12");
        assert_eq!(p.headline.as_deref(), Some("Co-founder at Tidepool (YC F26)"));
        assert_eq!(p.when_label, "Oct 3");
        assert_eq!(p.text, "60 days to go until Y Combinator Demo Day.\nWe built a countdown timer to keep ourselves honest.");
        assert_eq!(p.media, vec!["image".to_string()]);
        assert_eq!((p.likes, p.replies, p.reposts), (Some(149), Some(41), Some(2)));
        assert!(p.views.is_none(), "LinkedIn shows no views on others' posts");
        assert_eq!(p.post_id.len(), 16);
        assert_eq!(parse_post(&feed_post()).unwrap().post_id, p.post_id, "the same post, the same fingerprint");
    }

    #[test]
    fn ads_and_empty_blocks_are_not_posts() {
        let mut ad = feed_post();
        ad.children.insert(1, text("Promoted"));
        assert!(parse_post(&ad).is_none());
        let empty = group(vec![node("AXHeading", "", "", "", vec![text("Feed post")]), text("People you may know")]);
        assert!(parse_post(&empty).is_none());
    }

    #[test]
    fn a_company_page_carousel_yields_each_post() {
        let article = |words: &str, n: &str| AxNode {
            role: "AXGroup".into(),
            subrole: "AXDocumentArticle".into(),
            children: vec![
                node("AXLink", "Acme Robotics, graphic.", "", "https://www.linkedin.com/company/acme-robotics/posts", vec![]),
                group(vec![
                    node("AXLink", "View: Acme Robotics 7,200 followers", "", "https://www.linkedin.com/company/acme-robotics/posts", vec![text("Acme Robotics"), text("7,200 followers")]),
                    text("2d •"),
                ]),
                node("AXButton", "Open control menu for post by Acme Robotics", "", "", vec![]),
                group(vec![text(words), node("AXLink", "see more, visually reveals content which is already detected by screen readers", "", "", vec![text("…more")])]),
                node("AXButton", &format!("{n} reactions"), "", "", vec![]),
                node("AXLink", "2 comments on Acme Robotics’s post", "", "", vec![]),
            ],
            ..Default::default()
        };
        let outer = AxNode {
            role: "AXGroup".into(),
            subrole: "AXDocumentArticle".into(),
            children: vec![node("AXHeading", "", "", "", vec![text("Feed post number 1")]), group(vec![article("Pre-orders are live.", "37"), article("Our logo has a story.", "88")])],
            ..Default::default()
        };
        let posts = posts_in(&outer);
        assert_eq!(posts.len(), 2, "{posts:?}");
        assert!(posts.iter().all(|p| p.author == "Acme Robotics" && p.handle == "company/acme-robotics" && p.truncated));
        assert_eq!(posts[0].likes, Some(37));
        assert_eq!(posts[0].replies, Some(2));
        assert_eq!(posts[0].when_label, "2d");
    }

    #[test]
    fn linkedin_posts_are_stored_beside_x_and_kept_apart() {
        let storage = crate::storage::Storage::in_memory_for_tests();
        let now = 1_800_000_000_000;
        let p = parse_post(&feed_post()).unwrap();
        // Saved posts are LinkedIn's bookmarks; the reader is known by the
        // identity card's profile.
        crate::social::store(&storage, &[p.clone()], "https://www.linkedin.com/my-items/saved-posts/", Some("in/me-here"), now);
        let s = crate::social::summary(&storage);
        assert_eq!((s.posts, s.bookmarked), (1, 1));
        assert_eq!(s.linkedin_handle.as_deref(), Some("in/me-here"));
        assert_eq!(s.my_handle, None, "the X handle is untouched");
        assert_eq!(s.by_platform, vec![("linkedin".to_string(), 1)]);
        let got = &crate::social::search_on(&storage, "countdown", "", Some("linkedin"), 5)[0];
        assert!(got.id.starts_with("li:"));
        assert_eq!(got.headline.as_deref(), Some("Co-founder at Tidepool (YC F26)"));
        assert_eq!(got.posted_precision, "day");
        assert!(crate::social::search_on(&storage, "countdown", "", Some("x"), 5).is_empty());
        // Your own reactions page: your likes. Someone else's: not.
        let mut other = p.clone();
        other.text = "a different post entirely".into();
        other.post_id = fingerprint(&other.handle, &other.text);
        crate::social::store(&storage, &[other.clone()], "https://www.linkedin.com/in/me-here/recent-activity/reactions/", None, now);
        assert_eq!(crate::social::summary(&storage).liked, 1);
        // Your own post, by your profile.
        let mut mine = p.clone();
        mine.handle = "in/me-here".into();
        mine.text = "my own post about shipping".into();
        mine.post_id = fingerprint(&mine.handle, &mine.text);
        crate::social::store(&storage, &[mine], "https://www.linkedin.com/in/me-here/recent-activity/all/", None, now);
        assert_eq!(crate::social::summary(&storage).mine, 1);
    }

    #[test]
    fn places_times_and_who_you_are() {
        assert_eq!(surface_of("https://www.linkedin.com/feed/"), "feed");
        assert_eq!(surface_of("https://www.linkedin.com/my-items/saved-posts/"), "bookmarks");
        assert_eq!(surface_of("https://www.linkedin.com/in/asha-rao-12/recent-activity/all/"), "profile: in/asha-rao-12");
        assert_eq!(surface_of("https://www.linkedin.com/company/acme/"), "company: acme");
        assert_eq!(surface_of("https://www.linkedin.com/search/results/content/?keywords=launch%20day"), "search: launch day");
        let seen = 1_800_000_000_000;
        assert_eq!(posted_at("12h", seen), (Some(seen - 12 * 3_600_000), "hour"));
        assert_eq!(posted_at("3w", seen).1, "day");
        assert_eq!(posted_at("Oct 3", seen).1, "day");
        assert_eq!(
            me_from_link("Asha Rao, Founder at Tidepool, Pune, Verified profile", "https://www.linkedin.com/in/asha-rao-12/"),
            Some(("in/asha-rao-12".into(), "Asha Rao".into()))
        );
        assert_eq!(me_from_link("View Asha Rao’s profile", "https://www.linkedin.com/in/asha-rao-12/"), None);
        assert!(is_linkedin_url("https://www.linkedin.com/feed/"));
        assert!(!is_linkedin_url("https://example.com/linkedin.com"));
    }
}
