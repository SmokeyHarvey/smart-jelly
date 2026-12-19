//! A living card per person: what an assistant who knew them would know,
//! such as where the two talk now and whether they are he or she.
//!
//! Built from the reader's own conversations with them, in every app, by
//! the reasoning model, and checked: he or she only with a quoted line that
//! shows it (how someone refers to them, or their own gendered words, like
//! Hindi "aa raha hoon"), never from the name; where the two talk now; the
//! language the reader uses with them; and one or two lines on where things
//! stand. Its facts join the fact ledger, so every reader of
//! `people_context_for` (answers, briefs, drafts, agents) gets them, and
//! the reader's own word always wins over it.

use serde_json::Value;
use tauri::{AppHandle, Manager};

use crate::storage::Storage;

const DAY: i64 = 24 * 60 * 60_000;
/// A card is rebuilt when it is older than this, or older than their
/// latest message.
const STALE_AFTER: i64 = 3 * DAY;

const CARD_SYSTEM: &str = crate::named_prompt!("person_card.card_system", "You keep an assistant's card on one person in the reader's life, from the reader's own conversations with them (newest last, in every app). Answer only from those lines.\n- pronoun: \"he\", \"she\" or null. Only when a line SHOWS it: someone refers to them as he or she, or their own words are gendered (Hindi: \"main aa raha hoon\" is he, \"aa rahi hoon\" is she; \"bhai\" from the reader is not proof). NEVER from the name alone. With no such line, null.\n- pronoun_evidence: the exact line(s) that show it, copied word for word from the conversations; empty when pronoun is null.\n- reach_on: the app where the two of them actually talk now (the most recent real back-and-forth), as its name (\"WhatsApp\", \"X\", \"Email\"); null when nothing is back-and-forth.\n- writes_in: the language and script the READER uses when writing to them (\"English\", \"Roman Hinglish\", \"Hindi in Devanagari\"), from the reader's own lines; null when the reader wrote nothing.\n- summary: one or two plain lines an assistant would want before acting: who they are to the reader as the lines show, and where things stand now (the last topic, anything either one is waiting on). No guesses.\nAnswer JSON: {\"pronoun\": null, \"pronoun_evidence\": [], \"reach_on\": null, \"writes_in\": null, \"summary\": \"...\"}");

/// What the model said, checked against the lines it was given.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Card {
    pub pronoun: Option<String>,
    pub evidence: Vec<String>,
    pub reach_on: Option<String>,
    pub writes_in: Option<String>,
    pub summary: String,
}

fn squash(t: &str) -> String {
    t.to_lowercase().chars().filter(|c| c.is_alphanumeric()).collect()
}

/// The model's card, kept only where it holds: he or she only with a
/// quoted line that is really in the conversations; a channel only if it
/// is one of the places listed.
pub fn parse_card(raw: &str, lines_text: &str, apps: &[String]) -> Option<Card> {
    let json = match (raw.find('{'), raw.rfind('}')) {
        (Some(a), Some(b)) if b > a => &raw[a..=b],
        _ => return None,
    };
    let v: Value = serde_json::from_str(json).ok()?;
    let text = |k: &str| v.get(k).and_then(|x| x.as_str()).map(str::trim).filter(|x| !x.is_empty() && !x.eq_ignore_ascii_case("null")).map(str::to_string);
    let haystack = squash(lines_text);
    let evidence: Vec<String> = v
        .get("pronoun_evidence")
        .and_then(|e| e.as_array())
        .into_iter()
        .flatten()
        .filter_map(|q| q.as_str().map(str::trim).map(str::to_string))
        .filter(|q| squash(q).chars().count() >= 6 && haystack.contains(&squash(q)))
        .take(3)
        .collect();
    let pronoun = text("pronoun").map(|p| p.to_lowercase()).filter(|p| p == "he" || p == "she").filter(|_| !evidence.is_empty());
    let reach_on = text("reach_on").and_then(|r| apps.iter().find(|a| a.eq_ignore_ascii_case(&r)).cloned());
    Some(Card { evidence: if pronoun.is_some() { evidence } else { Vec::new() }, pronoun, reach_on, writes_in: text("writes_in"), summary: text("summary").unwrap_or_default() })
}

/// Builds (or rebuilds) one person's card. `false` when there is nothing
/// to build it from.
pub fn build(storage: &Storage, name: &str, now: i64) -> bool {
    let Some(pid) = storage.find_person_by_name(name) else { return false };
    let email = crate::initiative::email_for(storage, name, None, now);
    let channels = crate::initiative::channels_with(storage, name, email.as_deref(), now - 60 * DAY);
    if channels.iter().all(|c| c.lines.is_empty()) {
        return false;
    }
    let lines_text = crate::initiative::channels_text(&channels);
    let apps: Vec<String> = channels.iter().map(|c| c.app.clone()).collect();
    let prompt = format!("THE PERSON: {name}\nTHE READER: {}\nTHEIR CONVERSATIONS:\n{lines_text}", storage.get_string_setting("user_name", ""));
    let raw = match crate::openai::generate_json(CARD_SYSTEM, &prompt, "person_card") {
        Ok(r) => r,
        Err(e) => {
            println!("[person-card] {name}: model unavailable: {}", e.0);
            return false;
        }
    };
    let Some(card) = parse_card(&raw, &lines_text, &apps) else { return false };
    let ev = card.evidence.join(" / ");
    if let Some(p) = &card.pronoun {
        storage.set_person_fact_from_card(&pid, "pronoun", p, &ev, now);
    }
    if let Some(r) = &card.reach_on {
        storage.set_person_fact_from_card(&pid, "reach_on", r, "most recent back-and-forth", now);
    }
    if let Some(w) = &card.writes_in {
        storage.set_person_fact_from_card(&pid, "writes_in", w, "the reader's own messages to them", now);
    }
    storage.save_person_card(&pid, name, &card.summary, &card.evidence, now);
    println!(
        "[person-card] {name}: {}{}{}",
        card.pronoun.as_deref().map(|p| format!("{p} (quoted), ")).unwrap_or_default(),
        card.reach_on.as_deref().map(|r| format!("talks on {r}, ")).unwrap_or_default(),
        card.writes_in.as_deref().map(|w| format!("in {w}")).unwrap_or_default()
    );
    true
}

/// The card fresh enough to act on: rebuilt first when older than a day.
/// For anything Jelly does unasked about someone.
pub fn fresh(storage: &Storage, name: &str, now: i64) {
    let stale = storage.find_person_by_name(name).and_then(|pid| storage.person_card(&pid)).is_none_or(|(_, built)| built < now - DAY);
    if stale {
        build(storage, name, now);
    }
}

/// Everything known about someone, as one block for a prompt: the fact
/// ledger (with the reader's own word first) and where things stand.
pub fn text_for(storage: &Storage, name: &str) -> String {
    let Some(pid) = storage.find_person_by_name(name) else { return String::new() };
    let facts = storage.people_context_for(&pid).unwrap_or_default();
    let summary = storage.person_card(&pid).map(|(s, _)| s).unwrap_or_default();
    match (facts.is_empty(), summary.is_empty()) {
        (true, true) => String::new(),
        (false, true) => format!("THEIR CARD: {facts}\n"),
        (true, false) => format!("THEIR CARD: {name}. Where things stand: {summary}\n"),
        (false, false) => format!("THEIR CARD: {facts}. Where things stand: {summary}\n"),
    }
}

/// On the five-minute tick: one card a pass, for the people the reader is
/// talking to now.
pub fn tick(app: &AppHandle) {
    let storage = app.state::<Storage>();
    let now = crate::jobs::now_ms();
    if let Some((name, _)) = storage.people_needing_cards(now - 14 * DAY, now - STALE_AFTER, 1).into_iter().next() {
        if !build(&storage, &name, now) {
            // Nothing to build from: marked built so it isn't tried every pass.
            if let Some(pid) = storage.find_person_by_name(&name) {
                storage.save_person_card(&pid, &name, "", &[], now);
            }
        }
    }
}

/// Every named prompt in this file, for the registry test.
#[cfg(test)]
pub(crate) fn named_prompts() -> Vec<String> {
    vec![CARD_SYSTEM.to_string()]
}

#[cfg(test)]
mod tests {
    use super::*;

    const LINES: &str = "[c1] WhatsApp chat \"Sinead\" (last message 20 Oct)\n  20 Oct Sinead: main kal aa raha hoon office\n  20 Oct Reader: haan bhai, app ka update dekh lena";

    #[test]
    fn he_or_she_needs_a_line_that_shows_it() {
        let apps = vec!["WhatsApp".to_string()];
        let shown = parse_card(r#"{"pronoun":"he","pronoun_evidence":["main kal aa raha hoon office"],"reach_on":"WhatsApp","writes_in":"Roman Hinglish","summary":"Tests the app."}"#, LINES, &apps).unwrap();
        assert_eq!(shown.pronoun.as_deref(), Some("he"));
        assert_eq!(shown.reach_on.as_deref(), Some("WhatsApp"));
        assert_eq!(shown.writes_in.as_deref(), Some("Roman Hinglish"));
        // From the name alone, or a quote that isn't in the chat: nothing.
        let guessed = parse_card(r#"{"pronoun":"she","pronoun_evidence":["Sinead is a name for women"],"reach_on":"Email","summary":"x"}"#, LINES, &apps).unwrap();
        assert_eq!(guessed.pronoun, None);
        assert!(guessed.evidence.is_empty());
        assert_eq!(guessed.reach_on, None, "only a place they actually talk");
        let none = parse_card(r#"{"pronoun":"she","pronoun_evidence":[],"summary":"x"}"#, LINES, &apps).unwrap();
        assert_eq!(none.pronoun, None);
    }
}
