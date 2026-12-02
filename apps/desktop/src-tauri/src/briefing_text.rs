//! Splitting the morning briefing into the parts it already has.
//!
//! `BRIEFING_INSTRUCTIONS` asks for a greeting, then two to four short
//! sentences where *each sentence is one thing that matters*, then a
//! brief offer to go deeper. It also says "no lists, no headers" -- and
//! that instruction is right, because the briefing is read aloud and a
//! spoken bulleted list sounds like a form being filled in.
//!
//! So the structure is in the text already and only the rendering loses
//! it. This recovers it for the eye while the ear keeps the prose: the
//! same string is still what gets spoken.
//!
//! Splitting is done here rather than in the overlay because sentence
//! boundaries are full of traps -- "3 days." and "Dr. Shah" and "$1.50"
//! all contain a full stop that ends nothing -- and a briefing that
//! breaks mid-sentence looks broken in a way a wall of text does not.

#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct Briefing {
    /// "Hey --", "Morning --". Empty when the model skipped it.
    pub greeting: String,
    /// One per thing that matters.
    pub points: Vec<String>,
    /// The closing offer, "Want the full list?". Shown quietly, and never
    /// as a point -- it is not a thing that matters, it is an invitation.
    pub closing: String,
}

/// Whether a full stop at `idx` actually ends a sentence.
fn ends_a_sentence(text: &str, idx: usize) -> bool {
    let bytes = text.as_bytes();
    let ch = bytes[idx] as char;
    if ch != '.' {
        // '?' and '!' are unambiguous.
        return true;
    }
    // A decimal point: "1.50", "v2.3".
    let prev = text[..idx].chars().next_back();
    let next = text[idx + 1..].chars().next();
    if prev.is_some_and(|c| c.is_ascii_digit()) && next.is_some_and(|c| c.is_ascii_digit()) {
        return false;
    }
    // An abbreviation. Only the handful that plausibly appear in a
    // briefing about someone's messages -- this is not a general
    // sentence tokeniser and should not pretend to be.
    const ABBREVIATIONS: &[&str] = &[
        "mr", "mrs", "ms", "dr", "prof", "sr", "jr", "st", "vs", "etc", "e.g", "i.e", "approx", "no",
    ];
    let head = &text[..idx];
    let last_word: String = head
        .chars()
        .rev()
        .take_while(|c| c.is_alphanumeric() || *c == '.')
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    !ABBREVIATIONS.contains(&last_word.to_lowercase().trim_start_matches('.'))
}

/// Splits prose into sentences, keeping their punctuation.
fn sentences(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut start = 0;
    let bytes = text.as_bytes();
    for idx in 0..bytes.len() {
        let ch = bytes[idx] as char;
        if !matches!(ch, '.' | '?' | '!') {
            continue;
        }
        if !ends_a_sentence(text, idx) {
            continue;
        }
        // Run past any trailing quote or bracket so it stays attached.
        let mut end = idx + 1;
        while end < bytes.len() && matches!(bytes[end] as char, '"' | '\'' | ')' | ']' | '”') {
            end += 1;
        }
        // A boundary needs whitespace after it, or it is mid-token.
        if end < bytes.len() && !(bytes[end] as char).is_whitespace() {
            continue;
        }
        let piece = text[start..end].trim();
        if !piece.is_empty() {
            out.push(piece.to_string());
        }
        start = end;
    }
    let tail = text[start..].trim();
    if !tail.is_empty() {
        out.push(tail.to_string());
    }
    out
}

/// Pulls the greeting off the front, if there is one.
///
/// The prompt asks for "Morning --" or "Hey --", so the dash is the
/// reliable marker. Bounded in length so a sentence that merely contains
/// a dash is never mistaken for one.
fn split_greeting(text: &str) -> (String, String) {
    for marker in [" -- ", " — ", " – ", ", "] {
        if let Some((head, rest)) = text.split_once(marker) {
            let words = head.split_whitespace().count();
            if words <= 3 && head.chars().count() <= 24 && !head.ends_with('.') {
                return (head.trim().to_string(), rest.trim().to_string());
            }
        }
    }
    (String::new(), text.trim().to_string())
}

/// Whether a sentence is the closing offer rather than a thing that
/// matters. The prompt asks for "one short clause" offering to go
/// deeper, and it always arrives as a question.
fn is_closing(sentence: &str) -> bool {
    let s = sentence.trim();
    // Twelve, not eight: the closing is an offer to help now ("Want me to
    // help with any of these?"), which is a longer sentence than the
    // "Want the full list?" it replaced, and at eight it was being kept as
    // a point and rendered as a bullet (2026-09-26).
    s.ends_with('?') && s.split_whitespace().count() <= 12
}

pub fn parse(briefing: &str) -> Briefing {
    let (greeting, body) = split_greeting(briefing.trim());
    let mut points = sentences(&body);
    // Only the LAST sentence can be the closing. A question in the middle
    // ("Want me to chase it? Also, the invoice is late.") is a real point.
    let mut closing = match points.last() {
        Some(last) if is_closing(last) && points.len() > 1 => points.pop().unwrap_or_default(),
        _ => String::new(),
    };
    // The offer names what Jelly can do before it asks (2026-10-21: "I can
    // draft Harsh's requirements from your Monday notes. Shall I start with
    // Harsh?"): that sentence is part of the closing, not a point.
    if !closing.is_empty() && points.len() > 1 && points.last().is_some_and(|p| p.trim_start().starts_with("I can ")) {
        let offer = points.pop().unwrap_or_default();
        closing = format!("{} {}", offer.trim(), closing.trim());
    }
    Briefing { greeting, points, closing }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_offer_of_what_jelly_can_do_closes_the_brief() {
        let b = parse("Good morning -- Harsh is still waiting on the requirements, from X yesterday. Your call with Sidney is at 6 PM and the prep is thin. I can draft Harsh's requirements from your Monday notes, and the prep for Sidney's call. Shall I start with Harsh?");
        assert_eq!(b.points.len(), 2, "{:?}", b.points);
        assert!(b.closing.starts_with("I can draft Harsh's requirements"), "{}", b.closing);
        assert!(b.closing.ends_with("Shall I start with Harsh?"));
    }

    /// The real briefing from 2026-09-18, which rendered as one dense
    /// block. Every sentence in it is a separate thing to act on.
    const REAL: &str = "Hey -- The replies to Niraj Swaraj Vision and the phone contact have been waiting three days, so someone may be blocked on you. Confirm the returned-books refund and update Netflix billing before they turn into money or access problems. Housekeeping is unavailable tomorrow, so clarify the pending status or share your location today if either affects scheduling. Want the full list?";

    #[test]
    fn the_real_briefing_splits_into_its_parts() {
        let b = parse(REAL);
        assert_eq!(b.greeting, "Hey");
        assert_eq!(b.points.len(), 3, "three things that matter: {:#?}", b.points);
        assert!(b.points[0].starts_with("The replies to"), "{:?}", b.points[0]);
        assert!(b.points[1].starts_with("Confirm the returned-books"), "{:?}", b.points[1]);
        assert!(b.points[2].starts_with("Housekeeping is unavailable"), "{:?}", b.points[2]);
        assert_eq!(b.closing, "Want the full list?");
    }

    /// Nothing may be lost in the split. A briefing is short and every
    /// clause was chosen; dropping one silently is worse than not
    /// splitting at all.
    #[test]
    fn splitting_loses_nothing() {
        let b = parse(REAL);
        let rebuilt = format!("{} {} {}", b.greeting, b.points.join(" "), b.closing);
        let normalise = |s: &str| s.split_whitespace().collect::<Vec<_>>().join(" ");
        // The greeting's dash is the only thing dropped.
        assert_eq!(normalise(&rebuilt), normalise(&REAL.replace(" -- ", " ")));
    }

    /// A full stop inside a number or an abbreviation ends nothing.
    #[test]
    fn a_full_stop_is_not_always_a_sentence() {
        let b = parse("Morning -- The invoice for $1.50 is overdue. Dr. Shah replied yesterday.");
        assert_eq!(b.points.len(), 2, "{:#?}", b.points);
        assert!(b.points[0].contains("$1.50"));
        assert!(b.points[1].starts_with("Dr. Shah"));
    }

    /// A question in the middle is a real point, not the closing.
    #[test]
    fn only_the_last_sentence_can_be_the_closing() {
        let b = parse("Hey -- Want me to chase the refund? The Netflix bill is late. Want the full list?");
        assert_eq!(b.points.len(), 2, "{:#?}", b.points);
        assert!(b.points[0].starts_with("Want me to chase"));
        assert_eq!(b.closing, "Want the full list?");
    }

    /// A briefing that is a single sentence keeps it as a point rather
    /// than mistaking it for a closing and showing nothing at all.
    #[test]
    fn a_one_line_briefing_still_has_a_point() {
        let b = parse("Morning -- Nothing is urgent today. Want the full list?");
        assert_eq!(b.points.len(), 1);
        assert_eq!(b.closing, "Want the full list?");

        let alone = parse("All clear today?");
        assert_eq!(alone.points.len(), 1, "a lone question is still the briefing");
        assert_eq!(alone.closing, "");
    }

    /// No greeting is a normal case, not a failure.
    #[test]
    fn a_briefing_without_a_greeting_still_parses() {
        let b = parse("The refund is still pending. The bill is late.");
        assert_eq!(b.greeting, "");
        assert_eq!(b.points.len(), 2);
    }

    /// A long opening clause is not a greeting. Splitting on the comma
    /// would otherwise decapitate the first real point.
    #[test]
    fn a_sentence_that_merely_contains_a_dash_is_not_a_greeting() {
        let b = parse("The replies to the vendor -- three of them -- have been waiting.");
        assert_eq!(b.greeting, "");
        assert_eq!(b.points.len(), 1);
        assert!(b.points[0].starts_with("The replies"));
    }
}
