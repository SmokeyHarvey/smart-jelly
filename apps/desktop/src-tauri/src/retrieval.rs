//! Retrieval-Quality Prep. Sits between the scrub
//! pipeline and storage, addressing "swiss-cheese context" and
//! near-duplicate recapture: near-duplicate detection (SimHash), UI-chrome
//! stripping, salience (dwell-based, see scope note below), and the
//! recency/frequency weighting used by retrieval (`storage::search_events`).
//!
//! Scope notes:
//! - Salience here is dwell-time only (how long the same app stayed
//!   focused before this capture). "Scroll/interaction
//!   activity" would be another signal -- that needs real keyboard/mouse event hooks
//!   (a new permission category, Input Monitoring, not requested anywhere
//!   in this app), so it's deferred rather than faked.
//! - UI-chrome stripping is `clean_fragments` (normalization + a
//!   shape-based noise detector + a label list), app-agnostic by design;
//!   the per-app part lives in `capture.rs`'s
//!   role/landmark-aware walk instead, which removes most chrome before it
//!   ever becomes a fragment.

use std::collections::HashMap;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};

/// 64-bit SimHash: tokenize, weight tokens by term frequency, bit-vote
/// across each token's hash. Two chunks that are "mostly the same" (e.g.
/// the same webpage re-focused with one new sentence read) land a small
/// Hamming distance apart, unlike the exact-match `content_hash` in
/// `capture.rs`, which would treat them as entirely unrelated.
pub fn simhash(text: &str) -> u64 {
    let mut freq: HashMap<String, i64> = HashMap::new();
    for token in text.split(|c: char| !c.is_alphanumeric()) {
        if token.len() < 2 {
            continue;
        }
        *freq.entry(token.to_lowercase()).or_insert(0) += 1;
    }
    if freq.is_empty() {
        return 0;
    }

    let mut weights = [0i64; 64];
    for (token, weight) in freq {
        let mut hasher = DefaultHasher::new();
        token.hash(&mut hasher);
        let h = hasher.finish();
        for (bit, w) in weights.iter_mut().enumerate() {
            if (h >> bit) & 1 == 1 {
                *w += weight;
            } else {
                *w -= weight;
            }
        }
    }

    let mut result: u64 = 0;
    for (bit, w) in weights.iter().enumerate() {
        if *w > 0 {
            result |= 1 << bit;
        }
    }
    result
}

pub fn hamming_distance(a: u64, b: u64) -> u32 {
    (a ^ b).count_ones()
}

/// Within this many differing bits (out of 64), two captures are treated as
/// the same underlying content re-observed, not something new. 8/64 (12.5%)
/// was picked empirically against this module's own test fixtures (a
/// mostly-identical paragraph with a short clause appended lands at
/// distance 5; unrelated text lands far higher) -- a starting point to
/// refine against real recapture data, not a validated production value.
pub const NEAR_DUPLICATE_MAX_DISTANCE: u32 = 8;

/// Generic UI-chrome terms common across Chrome/Safari/VS Code/Slack-style
/// apps. A real per-app pass would strip e.g. Chrome's
/// bookmarks-bar labels or Slack's channel-list specifically; this is the
/// app-agnostic subset that's obviously never "content" anywhere.
const GENERIC_CHROME_TERMS: &[&str] = &[
    "search", "menu", "settings", "sign in", "sign out", "log in", "log out", "home", "back",
    "forward", "reload", "new tab", "bookmarks", "history", "downloads", "extensions", "profile",
    "notifications", "help", "file", "edit", "view", "window", "close", "minimize", "maximize",
    "more", "share", "options",
    // Google search-results-page furniture -- found live: these repeat
    // near-verbatim on *every* search capture (see `commands.rs`'s
    // `ask_jelly` grounding-failure investigation), consuming a chunk of
    // each source's fixed character budget on legal boilerplate/pagination
    // instead of the actual result snippets a question needed.
    "terms", "privacy", "send feedback", "update location", "from your ip address",
    "results are not personalised", "footer links", "next", "page navigation",
    "people also search for", "read more",
    // Chat-app chrome (WhatsApp Web and similar) -- found live: a chat
    // list's filter tabs/status labels ("All", "Unread", "Groups",
    // "Archived") pass through as fragments identical in shape to real
    // message text, unlike Google's search furniture above which at least
    // reads as obviously non-content. Deliberately conservative: only
    // exact, app-agnostic, unlikely-to-ever-be-real-message-text terms --
    // "New order"/"Message notifications are off." were left out despite
    // appearing in the same real capture, since either could plausibly be
    // genuine message content in a different conversation.
    "all", "unread", "groups", "archived",
];

/// Filters out fragments that are UI chrome rather than content, before
/// they're joined into what gets scrubbed/stored/embedded. Only meaningful
/// for the AX-walk path (`capture.rs`) -- file-disk-reads have no chrome to
/// strip, they're already just file content.
#[cfg(test)]
pub fn strip_ui_chrome(fragments: &[String]) -> Vec<String> {
    fragments
        .iter()
        .filter(|f| {
            let trimmed = f.trim();
            if trimmed.chars().count() < 3 {
                return false;
            }
            !GENERIC_CHROME_TERMS.contains(&trimmed.to_lowercase().as_str())
        })
        .cloned()
        .collect()
}

/// Short UI labels that show up as their own AX fragment in chat clients,
/// mail clients, browsers, and Electron shells (Slack, WhatsApp, Discord,
/// Teams, Gmail, Notion...). Applied only to fragments of at most
/// `MAX_LABEL_WORDS` words, so a real sentence that merely *contains* one
/// of these words is never touched -- "reply" alone is a button, "can you
/// reply to the vendor by Friday" is content. Lowercase, exact match after
/// `normalize_fragment`; trailing "..." / "…" is stripped before matching
/// so "Loading..." and "Loading" are the same label.
const UI_LABELS: &[&str] = &[
    // Actions
    "reply", "reply all", "forward", "react", "edit", "delete", "copy", "paste", "cut", "undo",
    "redo", "save", "cancel", "submit", "send", "send message", "attach", "add",
    "remove", "open", "collapse", "expand", "show more", "show less", "see more", "see all",
    "view all", "load more", "refresh", "retry", "dismiss", "skip", "continue", "learn more",
    "get started", "try again", "select all", "mark as read", "mark as unread", "mute", "unmute",
    "pin", "unpin", "star", "unstar", "archive", "unarchive", "snooze", "follow", "unfollow",
    "like", "share", "download", "upload", "print", "sort", "filter", "filters", "sort by",
    // Navigation / chrome
    "inbox", "sent", "drafts", "spam", "trash", "starred", "important", "snoozed", "labels",
    "channels", "direct messages", "dms", "threads", "mentions", "activity", "later", "saved",
    "home", "explore", "calls", "status", "chats", "contacts", "communities", "updates",
    "servers", "friends", "nitro", "shop", "people", "apps", "files", "canvas", "huddle",
    "more", "tools", "help", "about", "account", "preferences", "general", "advanced",
    "sidebar", "toolbar", "tab", "tabs", "new chat", "new message", "compose", "new",
    "previous", "next", "prev", "first", "last", "top", "bottom", "up", "down", "left", "right",
    "close", "minimize", "maximize", "zoom", "full screen", "exit full screen",
    // Placeholders / status
    "type a message", "message", "write a message", "write a reply", "search or start new chat",
    "search messages", "search here", "search mail", "search everything", "jump to", "loading",
    "typing", "is typing", "online", "offline", "away", "active", "busy", "do not disturb",
    "read", "delivered", "seen", "sending", "sent", "edited", "deleted", "pinned", "forwarded",
    "you", "me", "today", "yesterday", "now", "just now", "unread messages", "new messages",
    "end of chat", "end-to-end encrypted", "messages and calls are end-to-end encrypted",
    "your personal messages are end-to-end encrypted", "compose message", "type a message here",
    "no results", "no results found", "nothing here", "empty",
    // Cookie / consent / newsletter furniture
    "accept", "accept all", "reject all", "decline", "manage cookies", "cookie settings",
    "subscribe", "sign up", "log in", "sign in", "register", "get the app", "open in app",
    "skip to content", "skip to main content", "advertisement", "sponsored", "ad",
];

const MAX_LABEL_WORDS: usize = 7;

/// Below this share of alphanumeric characters a fragment is treated as
/// decoration ("— — —", "| · |", "→", "★★★★☆", ":)"), not text.
const MIN_ALNUM_RATIO: f64 = 0.4;

/// Normalizes one raw AX fragment into stable, comparable text: strips
/// zero-width/bidi/format characters, private-use glyphs (icon fonts --
/// Slack, VS Code, and most Electron apps render their icons as PUA code
/// points that leak into `AXValue` as gibberish), and control characters;
/// turns every Unicode whitespace variant (NBSP, thin space, ideographic
/// space, tabs) into a plain space; and collapses runs of spaces. Newlines
/// inside a fragment are preserved as single `\n` so a multi-paragraph
/// text area stays readable.
pub fn normalize_fragment(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut pending_space = false;
    let mut pending_newline = false;
    for c in raw.chars() {
        let is_pua = matches!(c as u32, 0xE000..=0xF8FF | 0xF0000..=0xFFFFD | 0x100000..=0x10FFFD);
        let is_format = matches!(
            c,
            '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2060}'..='\u{2064}' | '\u{FEFF}'
        );
        if is_pua || is_format || (c.is_control() && c != '\n' && c != '\r' && c != '\t') {
            continue;
        }
        if c == '\n' || c == '\r' {
            pending_newline = true;
            continue;
        }
        if c.is_whitespace() {
            pending_space = true;
            continue;
        }
        if pending_newline {
            trim_end_spaces(&mut out);
            if !out.is_empty() {
                out.push('\n');
            }
            pending_newline = false;
            pending_space = false;
        } else if pending_space {
            if !out.is_empty() && !out.ends_with('\n') {
                out.push(' ');
            }
            pending_space = false;
        }
        out.push(c);
    }
    trim_end_spaces(&mut out);
    out
}

fn trim_end_spaces(s: &mut String) {
    while s.ends_with(' ') {
        s.pop();
    }
}

fn word_count(s: &str) -> usize {
    s.split_whitespace().count()
}

/// A bare clock time / duration / date-ish token that chat and mail apps
/// attach to every message as its own AX node: "10:42", "10:42 AM",
/// "3:05 pm", "12:00:07", "0:35", "Mon", "Tue 4:20 PM", "24/08/2026",
/// "Aug 24", "24 Aug 2026". Content that happens to *contain* a time
/// ("meet at 10:42 tomorrow") is untouched -- this only matches when the
/// whole fragment is the timestamp.
fn is_timestamp_like(s: &str) -> bool {
    let lower = s.to_lowercase();
    let words: Vec<&str> = lower.split_whitespace().collect();
    if words.is_empty() || words.len() > 4 {
        return false;
    }
    const DAY_MONTH: &[&str] = &[
        "mon", "tue", "wed", "thu", "fri", "sat", "sun", "monday", "tuesday", "wednesday",
        "thursday", "friday", "saturday", "sunday", "jan", "feb", "mar", "apr", "may", "jun",
        "jul", "aug", "sep", "sept", "oct", "nov", "dec", "january", "february", "march", "april",
        "june", "july", "august", "september", "october", "november", "december", "am", "pm",
        "at", "yesterday", "today", "tomorrow",
    ];
    let is_clock = |w: &str| {
        let core = w.trim_end_matches("am").trim_end_matches("pm");
        let parts: Vec<&str> = core.split(':').collect();
        (2..=3).contains(&parts.len())
            && parts.iter().all(|p| !p.is_empty() && p.len() <= 2 && p.chars().all(|c| c.is_ascii_digit()))
    };
    let is_date = |w: &str| {
        let parts: Vec<&str> = w.split(['/', '-', '.']).collect();
        (2..=3).contains(&parts.len())
            && parts.iter().all(|p| !p.is_empty() && p.len() <= 4 && p.chars().all(|c| c.is_ascii_digit()))
    };
    let is_day_number = |w: &str| {
        let t = w.trim_end_matches(',').trim_end_matches(|c| matches!(c, 's' | 't' | 'n' | 'd' | 'r' | 'h'));
        !t.is_empty() && t.len() <= 4 && t.chars().all(|c| c.is_ascii_digit())
    };
    words.iter().all(|w| {
        let w = w.trim_matches(|c: char| c == ',' || c == '.');
        DAY_MONTH.contains(&w) || is_clock(w) || is_date(w) || is_day_number(w)
    }) && words.iter().any(|w| w.chars().any(|c| c.is_ascii_digit()) || DAY_MONTH[..14].contains(w))
}

/// Keyboard-shortcut hints rendered as their own fragment next to menu
/// items and command palettes: "⌘K", "⌘⇧P", "Ctrl+Shift+P", "Alt+F4".
fn is_shortcut_like(s: &str) -> bool {
    if word_count(s) > 3 {
        return false;
    }
    let has_mac_modifier = s.chars().any(|c| matches!(c, '⌘' | '⌥' | '⌃' | '⇧' | '⏎' | '⌫' | '⇥' | '⎋'));
    if has_mac_modifier && s.chars().count() <= 8 {
        return true;
    }
    let lower = s.to_lowercase();
    let parts: Vec<&str> = lower.split('+').map(str::trim).collect();
    parts.len() >= 2
        && parts.iter().all(|p| {
            matches!(*p, "ctrl" | "cmd" | "alt" | "shift" | "opt" | "option" | "meta" | "win" | "esc" | "enter" | "tab" | "space" | "del" | "backspace")
                || p.chars().count() == 1
                || (p.starts_with('f') && p[1..].chars().all(|c| c.is_ascii_digit()))
        })
}

/// A badge/counter fragment: "3", "12", "99+", "1,204", "+5", "(2)".
fn is_counter_like(s: &str) -> bool {
    let t = s.trim_matches(|c: char| matches!(c, '(' | ')' | '[' | ']' | '+' | '#'));
    !t.is_empty() && t.chars().all(|c| c.is_ascii_digit() || c == ',' || c == '.')
}

/// Icon fonts (Material Icons, WhatsApp's glyph set) render through the
/// Unicode Private Use Area. Real emoji never do, so this cleanly
/// separates a decorative glyph row from a thumbs-up reply.
fn is_private_use_glyph(c: char) -> bool {
    matches!(c as u32, 0xE000..=0xF8FF | 0xF_0000..=0xF_FFFD | 0x10_0000..=0x10_FFFD)
}

/// "Is this noise?" for text already **proven to be a message** -- it sat
/// inside the app's message container and carried a resolved sender.
///
/// `is_noise_fragment` is tuned for raw window captures, where anything
/// short is almost certainly a badge, a glyph or a button. Applying that
/// to messages loses real content: "ok", "no", "ya", "hi" and "8" were
/// all silently dropped, which is worse than cosmetic here -- "ok" is the
/// single most common acknowledgement in a chat, "no" is a refusal, and
/// resolution logic that never sees them cannot judge whether a task was
/// answered. Structure already did the filtering work, so this keeps
/// anything with content and removes only true furniture: empty rows,
/// icon glyphs, pure punctuation, and the per-message timestamp that
/// WhatsApp Web renders as a sibling of the message body.
pub fn is_noise_message_text(s: &str) -> bool {
    let t = s.trim();
    if t.is_empty() {
        return true;
    }
    if t.chars().any(is_private_use_glyph) {
        return true;
    }
    if t.chars().all(|c| c.is_ascii_punctuation() || c.is_whitespace()) {
        return true;
    }
    is_timestamp_like(t)
}

/// The single decision "is this fragment noise?" -- see `clean_fragments`
/// for how it's applied. Expects already-normalized input.
pub fn is_noise_fragment(s: &str) -> bool {
    let chars = s.chars().count();
    if chars < 3 {
        return true;
    }
    let alnum = s.chars().filter(|c| c.is_alphanumeric()).count();
    if alnum == 0 {
        return true;
    }
    let non_space = s.chars().filter(|c| !c.is_whitespace()).count().max(1);
    if (alnum as f64) / (non_space as f64) < MIN_ALNUM_RATIO {
        return true;
    }
    if is_counter_like(s) || is_timestamp_like(s) || is_shortcut_like(s) {
        return true;
    }
    if word_count(s) <= MAX_LABEL_WORDS {
        let lower = s.to_lowercase();
        let label = lower.trim_end_matches(['.', '…', ':', '›', '>', '»']).trim();
        if GENERIC_CHROME_TERMS.contains(&label) || UI_LABELS.contains(&label) {
            return true;
        }
        // `UI_LABELS`'s "typing"/"is typing" only ever matches a fragment
        // that IS, verbatim, that whole phrase -- but WhatsApp's real
        // label names the contact first: "Harbour Cafe is
        // typing…". That never equals "is typing", so it never matched,
        // and slipped through as if it were a real message. Real bug,
        // live 2026-09-07: silently becoming the newest item in a
        // capture batch, it became `new_messages.last()` in both
        // extraction's context and `update_reply_items_checked`'s "only
        // the newest message decides" check -- pushing the actual
        // question sitting right before it out of consideration
        // entirely, in both pipelines, for every contact whose name
        // happens to precede this label. A suffix check instead of exact
        // equality handles any contact name without hardcoding one --
        // this is a small, genuinely bounded set of ephemeral UI status
        // phrases (a typing/recording indicator), not open-ended message
        // content, so unlike a promise-phrase list this doesn't have the
        // "always missing the next real-world phrasing" problem.
        const NAME_PREFIXED_STATUS_SUFFIXES: &[&str] =
            &["is typing", "are typing", "is recording audio", "is recording a voice message"];
        if NAME_PREFIXED_STATUS_SUFFIXES.iter().any(|suffix| label.ends_with(suffix)) {
            return true;
        }
    }
    false
}

pub const ATTACHMENT_EXTENSIONS: &[&str] = &[
    "pdf", "doc", "docx", "xls", "xlsx", "ppt", "pptx", "csv", "txt", "rtf", "pages", "numbers",
    "key", "zip", "rar", "7z", "jpg", "jpeg", "png", "gif", "heic", "webp", "mp3", "m4a", "wav",
    "ogg", "opus", "mp4", "mov", "avi", "mkv", "apk", "dmg",
];

pub fn is_attachment_filename(t: &str) -> bool {
    t.rsplit_once('.')
        .is_some_and(|(stem, ext)| !stem.is_empty() && ATTACHMENT_EXTENSIONS.contains(&ext.to_lowercase().as_str()))
}

/// The capture pipeline's fragment cleaner: normalizes every raw AX
/// fragment (`normalize_fragment`), drops the ones that are UI furniture
/// rather than content (`is_noise_fragment` -- symbols, icon glyphs,
/// timestamps, badge counts, shortcut hints, short known labels), and
/// dedupes case- and whitespace-insensitively while keeping first-seen
/// order. Supersedes the `strip_ui_chrome` + `dedupe_exact` pair, which
/// stay as the narrower building blocks. Real motivation: a WhatsApp Web
/// capture observed live was ~5KB of which one line was the actual
/// message -- the rest was filter tabs, per-message timestamps, status
/// ticks, and icon-font glyphs, all of which then got embedded, stored,
/// and fed to the extraction model as if they were content.
pub fn clean_fragments(fragments: &[String]) -> Vec<String> {
    let mut seen = std::collections::HashSet::new();
    fragments
        .iter()
        .map(|f| normalize_fragment(f))
        .filter(|f| !is_noise_fragment(f))
        .filter(|f| seen.insert(f.to_lowercase()))
        .collect()
}

/// Drops exact-duplicate fragments, keeping first occurrence order.
///
/// Real bug this fixes, found live: some apps' AX trees expose the same
/// string twice via different attribute paths -- observed on Terminal,
/// where the window title showed up as two separate fragments with
/// identical text. Joined naively, that ate a fixed chunk of every
/// downstream character budget (preview snippets, the Reflex model's
/// prompt) on pure redundancy before a single character of the *next*
/// fragment -- often the actually substantive one -- was included. For a
/// short capture this barely matters; for a large single content fragment
/// sitting behind a small duplicated prefix, it silently starved every
/// consumer of the content that was supposed to matter.
#[cfg(test)]
pub fn dedupe_exact(fragments: &[String]) -> Vec<String> {
    let mut seen = std::collections::HashSet::new();
    fragments
        .iter()
        .filter(|f| seen.insert(f.as_str()))
        .cloned()
        .collect()
}

/// Dwell-based salience proxy (see module doc's scope note): saturates at
/// 1.0 after `DWELL_SATURATION_POLLS` consecutive poll iterations focused
/// on the same app, on the premise that content still open after ~10s was
/// more likely actually read than something glanced at for one tick.
const DWELL_SATURATION_POLLS: f64 = 20.0;

pub fn salience_from_dwell(dwell_polls: u32) -> f64 {
    (dwell_polls as f64 / DWELL_SATURATION_POLLS).min(1.0)
}

/// Common English words that carry essentially no retrieval signal on
/// their own -- filtered out before a natural-language question is turned
/// into keyword-search terms. Not exhaustive linguistics, just enough to
/// stop question words/articles/auxiliaries from being treated as content
/// words (see `extract_keywords`'s doc comment for why this matters).
const STOPWORDS: &[&str] = &[
    "the", "and", "for", "are", "was", "were", "been", "being", "have", "has", "had", "does",
    "did", "will", "would", "can", "could", "should", "shall", "may", "might", "must", "you",
    "your", "his", "her", "its", "our", "their", "this", "that", "these", "those", "what",
    "when", "where", "who", "whom", "which", "why", "how", "not", "with", "from", "about",
    "into", "over", "after", "before", "again", "just", "next", "last", "now", "them", "him",
    "she", "they", "let", "get",
];

/// Turns a natural-language question into the terms worth keyword-matching
/// against captured content. Real bug this fixes: `Storage::search_events`
/// does a literal `LIKE '%<query>%'` match, which is fine for a short
/// direct search ("India") but never matches a full question verbatim --
/// "when is India's next match?" is not a substring of "when is next
/// india cricket match", even though every content word overlaps. Without
/// this, `ask_jelly`'s keyword-search path silently returns nothing for
/// any real question, leaving vector similarity as the only signal --
/// which is exactly the failure mode that let stale, high-recapture
/// Terminal noise outrank a Chrome tab that had just been read.
///
/// 2-letter abbreviations real enough to keep as keyword terms despite
/// being shorter than the general 3-character floor below -- not
/// exhaustive (there's no principled way to enumerate every real
/// abbreviation), just the common ones likely to show up in a real
/// question. A short token typed in ALL CAPS in the original text (see
/// `extract_keywords`) catches the rest without needing this list to be
/// complete.
const SHORT_MEANINGFUL_TERMS: &[&str] = &["pm", "ai", "us", "uk", "eu", "hr", "vp", "tv", "pc", "ui", "ux", "id", "ev"];

/// Collapses any run of 3+ identical consecutive characters down to 2 --
/// normalizes an emphatic or careless repeated-letter typo ("soooo",
/// "crickeeet") toward its real spelling without breaking genuine
/// double-letter words ("book", "committee", "bookkeeper", all real
/// English with runs of exactly 2). Not a full fix on its own -- a
/// collapsed-but-still-slightly-off token ("crickeet") is what
/// `Storage::suggest_correction`'s existing fuzzy-typo tolerance then
/// finishes resolving to the real word ("cricket"); the two are meant to
/// compound, not duplicate each other.
fn collapse_repeated_chars(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut last: Option<char> = None;
    let mut run_len = 0;
    for c in s.chars() {
        if Some(c) == last {
            run_len += 1;
        } else {
            last = Some(c);
            run_len = 1;
        }
        if run_len <= 2 {
            out.push(c);
        }
    }
    out
}

/// Splits on non-alphanumeric boundaries, lowercases, drops stopwords and
/// anything under 3 characters -- except a 2-character token that's
/// either a known short abbreviation (`SHORT_MEANINGFUL_TERMS`) or was
/// typed in ALL CAPS in the original text, both real signals of an
/// intentional acronym rather than a stray filler word (also clears
/// apostrophe-split fragments like the "s" in "India's"). Falls back to
/// the trimmed input itself if filtering leaves nothing (e.g. a query
/// that's only stopwords), so a query never becomes zero keyword terms.
///
/// Real bug this fixes, found live: "who is PM of India?" refused
/// entirely -- "pm" was silently dropped by the length filter before
/// search ever ran, leaving only "india" as a keyword term, which
/// matched so much unrelated captured content (cricket news, random
/// notes) that the real Modi-related sources got buried under noise.
/// "who is Prime Minister of India?" worked fine, since "minister" alone
/// is long enough to survive -- the exact same underlying content should
/// answer both phrasings, not just the longer one.
pub fn extract_keywords(text: &str) -> Vec<String> {
    let mut seen = std::collections::HashSet::new();
    let terms: Vec<String> = text
        .split(|c: char| !c.is_alphanumeric())
        .filter(|raw| !raw.is_empty())
        .filter_map(|raw| {
            let collapsed = collapse_repeated_chars(raw);
            let lower = collapsed.to_lowercase();
            let long_enough = lower.chars().count() >= 3;
            let short_but_meaningful = lower.chars().count() == 2
                && (SHORT_MEANINGFUL_TERMS.contains(&lower.as_str())
                    || collapsed.chars().all(|c| c.is_uppercase() || !c.is_alphabetic()));
            ((long_enough || short_but_meaningful) && !STOPWORDS.contains(&lower.as_str())).then_some(lower)
        })
        .filter(|t| seen.insert(t.clone()))
        .collect();

    if terms.is_empty() {
        let trimmed = text.trim();
        if trimmed.is_empty() { Vec::new() } else { vec![trimmed.to_lowercase()] }
    } else {
        terms
    }
}

/// Down-weights a keyword-match bonus by how common the matched term is
/// across the whole corpus (`document_frequency`, from
/// `Storage::count_matching_events`) -- a real IDF (inverse document
/// frequency), the standard IR answer to "not every literal match is
/// equally good evidence." Real bug this fixes: a term like "apple" can
/// legitimately appear in dozens of unrelated captures (this project's
/// own Claude Code terminal discussing Apple's Foundation Models
/// framework, several unrelated browser tabs), so treating it the same as
/// a rare, distinctive term ("cricbuzz", "variable-aperture") let bulk
/// coincidental mentions outrank the one source that actually answered
/// the question. A term matching 5 or fewer events is treated as fully
/// diagnostic (weight 1.0); the weight decays smoothly as document
/// frequency climbs, never quite reaching zero.
pub fn idf_weight(document_frequency: i64) -> f64 {
    1.0 / (1.0 + ((document_frequency.max(1) as f64) / 5.0).ln().max(0.0))
}

/// Builds the text actually handed to the LLM for one source: a window of
/// `max_chars` centered on the earliest point any query term appears,
/// rather than always the start of the capture. Real bug this fixes: a
/// blind `chars().take(max_chars)` truncation meant a long capture whose
/// real content came *after* a page's nav/footer chrome (apple.com: ~240
/// AX fragments of "Support / Accessories / Site Map / Legal..." before
/// the actual iOS feature copy, all inside one capture) silently fed the
/// model nothing but boilerplate -- even though the real answer was in
/// that very same capture, just further in. Falls back to a plain leading
/// truncation when no term matches at all, since there's no better anchor.
pub fn extract_relevant_window(content: &str, terms: &[String], max_chars: usize) -> String {
    let lower = content.to_lowercase();
    let earliest_byte = terms.iter().filter_map(|t| lower.find(t.as_str())).min();

    let Some(idx) = earliest_byte else {
        return content.chars().take(max_chars).collect();
    };

    // A little room *before* the match for surrounding context, the rest
    // of the budget after it.
    let lead = max_chars / 5;
    let start_byte = idx.saturating_sub(lead).min(content.len());
    let start = content
        .char_indices()
        .map(|(i, _)| i)
        .take_while(|&i| i <= start_byte)
        .last()
        .unwrap_or(0);
    content[start..].chars().take(max_chars).collect()
}

/// Hybrid retrieval weights by how recent a capture is -- applied
/// only at the retrieval/search step, never to the raw chronological
/// Activity Log (which should show literal capture order, not a re-ranked
/// view). Exponential recency decay, ~24h half-life-ish.
///
/// No longer has a frequency term. Real bug this fixed, found live: the
/// old formula rewarded `recapture_count` (see `capture.rs`'s dedup gate,
/// which used to bump this on every merged near-duplicate) -- an app that
/// just sits focused for hours (Terminal, an editor) accumulated recapture
/// counts in the hundreds purely from dwell time, which has nothing to do
/// with a given query's relevance, and worse, the same merge also reset
/// `ts_utc` to now, so a long-dwelled-on window looked both maximally
/// recent *and* maximally frequent at once. Capping the frequency term
/// (an earlier band-aid) only slowed the compounding; removing the merge
/// path entirely (`Storage::insert_event` is now the only write path,
/// `recapture_count` stays hardcoded to 1) is the actual fix, and once
/// `recapture_count` is always 1 the frequency term is a no-op, so it's
/// removed here too rather than left as dead weight.
pub fn retrieval_score(ts_utc_ms: i64, now_ms: i64) -> f64 {
    let age_hours = ((now_ms - ts_utc_ms).max(0) as f64) / 3_600_000.0;
    (-age_hours / 24.0).exp()
}

/// Per-query min-max fusion of three signals -- (recency, vector,
/// keyword) per candidate -- into one score each, with the given weights.
///
/// Each signal is normalised across the candidates first ("how good
/// relative to today's candidates"), so a weight is a statement about
/// signals, not about the raw scales, which drift with corpus size and
/// query shape. A signal that is the same for every candidate normalises
/// to 1 where it is present and 0 where it is not. A weight of 0 switches
/// a signal off entirely, which is how a question about a period drops
/// recency: inside "August" nothing is more recent for the question's
/// purpose.
pub fn fuse_min_max(rows: &[(f64, f64, f64)], weights: (f64, f64, f64)) -> Vec<f64> {
    let norm = |values: Vec<f64>| -> Vec<f64> {
        let (lo, hi) = values.iter().fold((f64::MAX, f64::MIN), |(l, h), v| (l.min(*v), h.max(*v)));
        if hi - lo < 1e-9 {
            values.iter().map(|v| if *v > 0.0 { 1.0 } else { 0.0 }).collect()
        } else {
            values.iter().map(|v| (v - lo) / (hi - lo)).collect()
        }
    };
    let a = norm(rows.iter().map(|r| r.0).collect());
    let b = norm(rows.iter().map(|r| r.1).collect());
    let c = norm(rows.iter().map(|r| r.2).collect());
    (0..rows.len()).map(|i| a[i] * weights.0 + b[i] * weights.1 + c[i] * weights.2).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// With recency on, the newer of two otherwise-equal candidates wins;
    /// with it off (a question about a period) they tie and only the
    /// other signals decide.
    #[test]
    fn fusion_drops_recency_when_told_to_and_keeps_the_ordering_otherwise() {
        let now = 1_000_000_000_000i64;
        let rows = [
            (retrieval_score(now - 3_600_000, now), 0.5, 1.0), // an hour old, keyword match
            (retrieval_score(now - 30 * 86_400_000, now), 0.5, 1.0), // a month old, same otherwise
            (retrieval_score(now - 3_600_000, now), 0.9, 0.0), // recent, by meaning only
        ];
        let with = fuse_min_max(&rows, (1.0, 2.0, 4.0));
        assert!(with[0] > with[1], "recency separates two equal matches");
        assert!(with[0] > with[2], "a keyword match outranks a meaning-only one");

        let without = fuse_min_max(&rows, (0.0, 2.0, 4.0));
        assert!((without[0] - without[1]).abs() < 1e-9, "inside a period age is not a signal");
        assert!(without[0] > without[2]);

        // A signal that is flat across candidates reads as present/absent.
        assert_eq!(fuse_min_max(&[(0.0, 0.0, 2.0), (0.0, 0.0, 2.0)], (1.0, 1.0, 1.0)), vec![1.0, 1.0]);
        assert_eq!(fuse_min_max(&[], (1.0, 1.0, 1.0)), Vec::<f64>::new());
    }

    #[test]
    fn dedupe_exact_drops_repeats_but_keeps_order_and_distinct_content() {
        let fragments = vec![
            "Jellysync.AI — window title".to_string(),
            "Jellysync.AI — window title".to_string(),
            "the actual substantive captured content goes here".to_string(),
        ];
        let deduped = dedupe_exact(&fragments);
        assert_eq!(
            deduped,
            vec![
                "Jellysync.AI — window title".to_string(),
                "the actual substantive captured content goes here".to_string(),
            ]
        );
    }

    #[test]
    fn near_identical_text_has_small_hamming_distance() {
        // SimHash's accuracy scales with document length -- a one-word diff
        // in an 11-word sentence is a ~9% token change, too large a swing
        // for a short input to land within a tight bit threshold. Realistic
        // recaptures (the same webpage/file re-focused with a little new
        // text) look like this instead: mostly-identical, longer content.
        let base = "the architecture doc describes a tiered scrub pipeline that runs on \
                     every captured fragment before it reaches storage embedding or any \
                     llm prompt buffer this is considered the highest priority privacy \
                     component in the entire system and must be reliable";
        let a = simhash(base);
        let b = simhash(&format!("{base} and thoroughly tested"));
        assert!(
            hamming_distance(a, b) <= NEAR_DUPLICATE_MAX_DISTANCE,
            "expected near-duplicate texts to have a small Hamming distance, got {}",
            hamming_distance(a, b)
        );
    }

    #[test]
    fn unrelated_text_has_large_hamming_distance() {
        let a = simhash("the quick brown fox jumps over the lazy dog");
        let b = simhash("quarterly revenue projections for the eastern sales region");
        assert!(hamming_distance(a, b) > NEAR_DUPLICATE_MAX_DISTANCE);
    }

    #[test]
    fn chrome_terms_are_stripped() {
        let fragments = vec![
            "Search".to_string(),
            "Settings".to_string(),
            "This is real article content about rust programming.".to_string(),
        ];
        let stripped = strip_ui_chrome(&fragments);
        assert_eq!(stripped.len(), 1);
        assert!(stripped[0].contains("rust programming"));
    }

    #[test]
    fn normalize_fragment_strips_icon_glyphs_and_collapses_whitespace() {
        // PUA glyph (icon font), zero-width space, NBSP, tabs, CRLF.
        let raw = "\u{E0B0} Hello\u{200B}\u{00A0}\u{00A0}world \t there\r\n\r\n  second  line  ";
        assert_eq!(normalize_fragment(raw), "Hello world there\nsecond line");
    }

    #[test]
    fn noise_detector_drops_furniture_and_keeps_content() {
        let noise = [
            "•", "→", "— — —", "★★★★☆", ":)", "99+", "(2)", "1,204", "10:42", "10:42 AM", "3:05 pm",
            "Tue 4:20 PM", "24/08/2026", "Aug 24", "⌘K", "⌘⇧P", "Ctrl+Shift+P", "Alt+F4", "Reply",
            "Reply all", "Type a message", "Loading...", "Search or start new chat", "All", "Unread",
            "Archived", "Mark as read", "Accept all", "Skip to content", "Yesterday", "Today",
        ];
        for n in noise {
            assert!(is_noise_fragment(&normalize_fragment(n)), "expected noise: {n:?}");
        }
        let content = [
            "Can you send me the PDF by tomorrow 10:42?",
            "Reply to the vendor by Friday, please.",
            "Q3 revenue was 1,204 units above plan",
            "Meeting moved to Aug 24 at 3pm in room B",
            "ok will do",
            "The quick brown fox",
            "Press Ctrl+Shift+P to open the palette, then type 'format'.",
        ];
        for c in content {
            assert!(!is_noise_fragment(&normalize_fragment(c)), "expected content: {c:?}");
        }
    }

    /// Real bug, live 2026-09-07: `UI_LABELS`'s "is typing" only matched a
    /// fragment that was *exactly* that phrase -- WhatsApp's real label
    /// names the contact first ("Harbour Cafe is typing…"), which
    /// never equalled it, so it slipped through as if it were a real
    /// message and became the newest item in the capture batch, pushing
    /// the actual question sitting right before it out of consideration
    /// in both extraction and the reply-item pipeline. Any contact name
    /// must be caught, not just the one that happened to be observed.
    #[test]
    fn typing_indicator_is_noise_regardless_of_whose_name_prefixes_it() {
        let typing = [
            "Harbour Cafe is typing…",
            "Harbour Cafe is typing...",
            "Kamran Mehra is typing",
            "Rahul (Boss) is typing…",
            "Kamran, Priya are typing…",
        ];
        for t in typing {
            assert!(is_noise_fragment(&normalize_fragment(t)), "expected a typing indicator to read as noise: {t:?}");
        }
        // A real message that happens to mention someone typing must not
        // be swept up by the same check -- this only strips the bare
        // ephemeral status line, not message content that discusses it.
        assert!(!is_noise_fragment(&normalize_fragment("Sorry I was typing a really long reply and lost it")));
    }

    #[test]
    fn clean_fragments_reconstructs_a_chat_from_a_noisy_whatsapp_style_capture() {
        let raw: Vec<String> = [
            "\u{E0B0}", "All", "Unread", "Groups", "Archived", "Search or start new chat",
            "Rahul (Boss)", "10:41 AM", "Hey, can you send me the final PDF by EOD?",
            "10:42 AM", "\u{E0B1} ", "You", "sure, on it", "10:42 AM", "✓✓", "Type a message",
            "Rahul (Boss)", "Rahul  (Boss)", "99+", "⌘F",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        let cleaned = clean_fragments(&raw);
        assert_eq!(
            cleaned,
            vec![
                "Rahul (Boss)".to_string(),
                "Hey, can you send me the final PDF by EOD?".to_string(),
                "sure, on it".to_string(),
            ]
        );
    }

    #[test]
    fn extract_keywords_drops_question_words_and_apostrophe_fragments() {
        let terms = extract_keywords("when is India's next match?");
        assert_eq!(terms, vec!["india".to_string(), "match".to_string()]);
    }

    #[test]
    fn extract_keywords_keeps_short_acronyms_typed_in_caps_or_on_the_allowlist() {
        // "PM" typed in caps -- a real acronym signal, not filtered as a
        // stray short word the way "is"/"of" correctly are.
        let terms = extract_keywords("who is PM of India?");
        assert_eq!(terms, vec!["pm".to_string(), "india".to_string()]);
        // Lowercase "pm" still survives via the curated allowlist, even
        // without the caps signal (a user typing quickly won't always
        // capitalize). "of" (also 2 chars, lowercase, not on the
        // allowlist) is correctly dropped in both cases above -- the
        // fix rescues specific short *meaningful* tokens, it doesn't
        // disable the length floor generally.
        let terms = extract_keywords("who is pm of india?");
        assert_eq!(terms, vec!["pm".to_string(), "india".to_string()]);
    }

    #[test]
    fn collapse_repeated_chars_normalizes_runs_but_keeps_real_doubles() {
        assert_eq!(collapse_repeated_chars("soooo"), "soo");
        assert_eq!(collapse_repeated_chars("crickeeet"), "crickeet");
        // Genuine double letters (not 3+) must survive untouched.
        assert_eq!(collapse_repeated_chars("book"), "book");
        assert_eq!(collapse_repeated_chars("committee"), "committee");
    }

    #[test]
    fn extract_keywords_normalizes_repeated_letters_before_matching() {
        let terms = extract_keywords("crickeeet match");
        assert_eq!(terms, vec!["crickeet".to_string(), "match".to_string()]);
    }

    #[test]
    fn extract_keywords_falls_back_to_the_whole_query_if_all_stopwords() {
        let terms = extract_keywords("what is this");
        assert_eq!(terms, vec!["what is this".to_string()]);
    }

    #[test]
    fn idf_weight_favors_rare_terms_over_common_ones() {
        let rare = idf_weight(2);
        let common = idf_weight(200);
        assert!(rare > common, "expected a rare term ({rare}) to weigh more than a common one ({common})");
        assert!((rare - 1.0).abs() < 1e-9, "a term matching only a couple events should be fully diagnostic");
        assert!(common > 0.0, "weight should never bottom out at zero");
    }

    #[test]
    fn extract_relevant_window_finds_a_match_buried_after_a_lot_of_boilerplate() {
        let boilerplate = "nav link ".repeat(300);
        let content = format!("{boilerplate}the real answer is forty two{boilerplate}");
        let terms = vec!["answer".to_string()];
        let window = extract_relevant_window(&content, &terms, 100);
        assert!(
            window.contains("forty two"),
            "expected the window to include the real content near the match, got: {window}"
        );
    }

    #[test]
    fn extract_relevant_window_falls_back_to_the_start_when_no_term_matches() {
        let content = "abcdefghij".repeat(50);
        let window = extract_relevant_window(&content, &["zzz".to_string()], 10);
        assert_eq!(window, content.chars().take(10).collect::<String>());
    }

    #[test]
    fn salience_saturates() {
        assert_eq!(salience_from_dwell(0), 0.0);
        assert!(salience_from_dwell(10) > 0.0 && salience_from_dwell(10) < 1.0);
        assert_eq!(salience_from_dwell(100), 1.0);
    }
}
