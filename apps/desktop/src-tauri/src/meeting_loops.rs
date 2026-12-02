//! Commitments made on a call, into Open Loops.
//!
//! Chats have always fed Open Loops; calls only fed their own note, so a
//! promise made out loud -- "I'll send the checklist tonight" -- lived in
//! a Follow-ups bullet and nowhere that would remind anyone. This reads
//! each finished call's transcript once, a few minutes after it ends (the
//! cloud transcript lands just after the call), and records:
//!
//!   * what the reader agreed to do, as an ordinary loop, and
//!   * what someone else agreed to do for them, on Their turn,
//!
//! each with the exact words from the transcript as its evidence. Both go
//! through the same guards and the same "new loop" notice as a loop found
//! in a chat (`tasks::maybe_insert_id`), so a promise already on the list
//! from WhatsApp is not added twice. From there the ordinary machinery
//! takes over: reminders, and closing on evidence when the work goes out.
//!
//! Only recent calls are read. The first run after this shipped marks
//! older ones as read without reading them, so it cannot flood the list
//! with promises from calls weeks ago.
//!
//! Judging what counts as a commitment is the model's job
//! (`deliberation::meeting_commitments`); this file only checks the
//! answer is grounded -- the quote must really be in the transcript.

use tauri::{AppHandle, Manager};

use crate::storage::{MeetingForCommitments, Storage};
use crate::tasks::{maybe_insert_id, parse_deadline_exact, ExtractedTask};

/// How far back a finished call is still worth reading.
const LOOKBACK_MS: i64 = 3 * 24 * 60 * 60_000;
/// How long after a call ends before it is read -- the cloud transcript
/// replaces the on-device one a little after the call, and reading the
/// fragments first would mean reading the call twice or reading it badly.
const SETTLE_MS: i64 = 3 * 60_000;
/// Calls read per pass; a backlog drains over a few passes.
const PER_PASS: i64 = 3;

/// One commitment the model found, once it has been checked.
#[derive(Debug, Clone, PartialEq)]
pub struct Commitment {
    /// The reader owes it (`true`), or someone owes the reader (`false`).
    pub yours: bool,
    pub description: String,
    pub contact: Option<String>,
    pub deadline: Option<String>,
    /// The deadline in the fixed form the model works out ("tomorrow
    /// 11:00"); preferred over the words for the date.
    pub due: Option<String>,
    pub quote: String,
}

/// Runs on the five-minute tick.
pub fn scan(app: &AppHandle) {
    let storage = app.state::<Storage>();
    // Open loops switched off (Settings › Features, 2026-11-24).
    if !crate::user_features::open_loops_on(&storage) {
        return;
    }
    let now = crate::jobs::now_ms();
    let skipped = storage.skip_old_meetings_for_commitments(now - LOOKBACK_MS, now);
    if skipped > 0 {
        println!("[meeting-loops] {skipped} older call(s) marked read without reading");
    }
    for m in storage.meetings_needing_commitments(now - LOOKBACK_MS, now - SETTLE_MS, PER_PASS) {
        let chat_contact = m
            .code
            .as_deref()
            .and_then(|c| storage.meeting_thread_for_code(c))
            .filter(|t| !t.is_group)
            .map(|t| t.contact);
        let roster = others_on_call(&m.participants, &crate::notch::user_first_name(&storage), chat_contact.as_deref());
        match read(&m, &roster, &crate::deliberation::meeting_commitments) {
            Ok(found) => {
                let added = found.iter().filter(|c| record(app, &storage, &m, c)).count();
                // The follow-up email, drafted unasked when the reader
                // promised the other person something (`initiative.rs`).
                crate::initiative::after_call(app, &storage, &m, &found, &roster);
                // Marked either way: a call with no commitments costs one
                // look to find that out, never a look every five minutes.
                storage.mark_meeting_commitments_scanned(&m.id, now);
                // Then the whole story with each of them: did a booked
                // call just happen, what is owed now, what comes next.
                crate::situation::after_call(&storage, &m.id, &roster);
                println!("[meeting-loops] read {} ({}): {added} loop(s) added", m.id, m.service);
            }
            // Not marked, so the next pass tries again -- offline, or the
            // model was unavailable.
            Err(e) => println!("[meeting-loops] could not read {} yet: {}", m.id, e.0),
        }
    }
}

/// The model, as a call is read: the text, the others on it, the service.
pub(crate) type Reader<'a> = &'a dyn Fn(&str, &[String], &str) -> Result<String, crate::deliberation::DeliberationError>;

/// One call's commitments, each checked against its text.
pub(crate) fn read(m: &MeetingForCommitments, roster: &[String], model: Reader) -> Result<Vec<Commitment>, crate::deliberation::DeliberationError> {
    // One other person: their lines carry their name, so the loop
    // says "DM Aarav", never "their number".
    let transcript = match roster {
        [one] => crate::meeting_transcribe::named(&m.transcript, one),
        _ => m.transcript.clone(),
    };
    Ok(parse_commitments(&model(&transcript, roster, &m.service)?, &m.transcript, roster))
}

/// One commitment as the loop it becomes: (the task, its title, its
/// evidence), as `maybe_insert_id` takes them. `said_in` replaces the
/// line on where it was said, for a meeting the person brought in.
pub(crate) fn loop_for(m: &MeetingForCommitments, c: &Commitment, said_in: Option<&str>) -> (ExtractedTask, Option<String>, String) {
    let when = chrono::DateTime::from_timestamp_millis(m.ended_at)
        .map(|d| d.with_timezone(&chrono::Local).format("%-d %b, %-I:%M %p").to_string())
        .unwrap_or_default();
    let who = if c.yours { "You agreed to this" } else { "This was promised to you" };
    let extracted = ExtractedTask {
        description: c.description.clone(),
        deadline_ts: c
            .due
            .as_deref()
            .and_then(|d| crate::tasks::parse_deadline_label(d, m.ended_at))
            .or_else(|| c.deadline.as_deref().and_then(|d| parse_deadline_exact(d, m.ended_at))),
        deadline_label: c.deadline.clone(),
        confidence: "high".to_string(),
        reasoning: Some(match said_in {
            Some(place) => format!("{who}. {place}"),
            None => format!("{who} on the {} call, {when}.", m.service),
        }),
        source_line: Some(c.quote.clone()),
    };
    (extracted, m.title.clone().filter(|t| !t.trim().is_empty()), context_around(&m.transcript, &c.quote))
}

/// What a loop from a call carries once it is saved: where it came from,
/// whose turn it is, and who it is with.
pub(crate) fn settle(storage: &Storage, id: &str, c: &Commitment) {
    storage.set_task_origin(id, "call");
    let kind = if c.yours { "task" } else { "followup" };
    match c.contact.as_deref() {
        Some(contact) => storage.set_task_contact_and_kind(id, contact, kind),
        None => storage.set_task_kind(id, kind),
    }
}

/// Records one commitment as a loop. `false` when the guards turned it
/// away (already on the list, closed by the reader before, ...).
fn record(app: &AppHandle, storage: &Storage, m: &MeetingForCommitments, c: &Commitment) -> bool {
    let (extracted, title, snippet) = loop_for(m, c, None);
    let Some(id) = maybe_insert_id(
        app,
        storage,
        extracted,
        None,
        None,
        &m.service,
        title.as_deref(),
        &snippet,
        // The moment the call ended: a reply sent after the call is what
        // can close this loop, and nothing said before it can.
        Some(m.ended_at),
        None,
    ) else {
        return false;
    };
    settle(storage, &id, c);
    true
}

/// The model's reply, kept only where it holds: a known owner, a real
/// description, and a quote that is actually in the transcript. A contact
/// is kept only when the roster or the transcript names them; a call with
/// exactly one other person on it names them by default.
pub fn parse_commitments(raw: &str, transcript: &str, roster: &[String]) -> Vec<Commitment> {
    let json = match (raw.find('{'), raw.rfind('}')) {
        (Some(a), Some(b)) if b > a => &raw[a..=b],
        _ => return Vec::new(),
    };
    let Ok(v) = serde_json::from_str::<serde_json::Value>(json) else {
        return Vec::new();
    };
    // Quotes are checked against the labelled text too: on a one-on-one
    // the other side's lines carry the person's name.
    let labelled = match roster { [one] => crate::meeting_transcribe::named(transcript, one), _ => transcript.to_string() };
    let text = format!("{}\n{}", squash(transcript), squash(&labelled));
    let known = format!("{}\n{}", roster.join("\n").to_lowercase(), transcript.to_lowercase());
    let only_other = (roster.len() == 1).then(|| roster[0].clone());
    let s = |x: &serde_json::Value, k: &str| {
        x.get(k)
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|t| !t.is_empty() && !t.eq_ignore_ascii_case("null"))
            .map(str::to_string)
    };
    v.get("commitments")
        .and_then(|c| c.as_array())
        .map(|list| {
            list.iter()
                .filter_map(|c| {
                    let yours = match s(c, "owner")?.to_lowercase().as_str() {
                        "you" => true,
                        "them" => false,
                        _ => return None,
                    };
                    let description = crate::openai::plain_dashes(&s(c, "description")?);
                    let quote = s(c, "quote")?;
                    if description.chars().count() < 6 || quote.chars().count() < 6 || !text.contains(&squash(&quote)) {
                        return None;
                    }
                    let contact = s(c, "contact")
                        .filter(|name| known.contains(&name.to_lowercase()))
                        // A Hindi call wrote "सिंधु बिस्वाल" for Sinead Bhatt
                        // (2026-10-20): with one other person on the call,
                        // the name the meeting shows wins over another script.
                        .map(|name| match &only_other {
                            Some(other) if !same_script(&name, other) => other.clone(),
                            _ => name,
                        })
                        .or_else(|| only_other.clone());
                    Some(Commitment { yours, description, contact, deadline: s(c, "deadline"), due: s(c, "due"), quote })
                })
                .take(8)
                .collect()
        })
        .unwrap_or_default()
}

/// Whether two names are written in the same alphabet (Latin, or not).
fn same_script(a: &str, b: &str) -> bool {
    let latin = |s: &str| s.chars().filter(|c| c.is_alphabetic()).all(|c| c.is_ascii_alphabetic() || ('\u{00C0}'..='\u{024F}').contains(&c));
    latin(a) == latin(b)
}

/// Who else was on the call: the names the meeting window showed, less
/// the reader's own, plus the person whose one-to-one chat carried the
/// link. The window can show only the reader (the 30 Sep Meet with
/// Pranav read as just "Nishant"), and a roster of just the reader's name used to make the reader the
/// "contact" of their own promise and leave the description saying "the
/// other caller". With one other person known, the commitment names them.
pub fn others_on_call(participants: &[String], own_name: &str, chat_contact: Option<&str>) -> Vec<String> {
    let first = |n: &str| n.split_whitespace().next().unwrap_or("").to_lowercase();
    let own = own_name.trim().to_lowercase();
    let is_self = |n: &str| {
        let l = n.trim().to_lowercase();
        l == "you" || l.ends_with("(you)") || (!own.is_empty() && first(n) == own)
    };
    let mut out: Vec<String> = participants.iter().filter(|p| !is_self(p)).cloned().collect();
    if let Some(c) = chat_contact.map(str::trim).filter(|c| !c.is_empty() && !is_self(c)) {
        // "Pranav Bro" from the chat and "Pranav Chinchole" from the
        // window are one person: the first name decides.
        if !out.iter().any(|p| first(p) == first(c)) {
            out.push(c.to_string());
        }
    }
    out
}

/// The quoted line with one line either side, as the card's evidence --
/// enough to see what was being answered.
pub(crate) fn context_around(transcript: &str, quote: &str) -> String {
    let lines: Vec<&str> = transcript.lines().filter(|l| !l.trim().is_empty()).collect();
    let q = squash(quote);
    match lines.iter().position(|l| squash(l).contains(&q)) {
        Some(i) => lines[i.saturating_sub(1)..(i + 2).min(lines.len())].join("\n"),
        None => quote.to_string(),
    }
}

fn squash(t: &str) -> String {
    t.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase()
}

#[cfg(test)]
mod tests {
    use super::*;

    const CALL: &str = "Others: Okay, the dates look fine to me.\n\
        You: Good, then we lock the eighteenth.\n\
        Others: So where are we on the rollback side?\n\
        You: It's drafted. I'll send it tonight, right after this.\n\
        Others: Fair. Dry run stays. I'll find out who can take Saturday.\n";

    /// A Hindi call (2026-10-20) named Sinead Bhatt "सिंधु बिस्वाल": the
    /// meeting's own spelling is kept for the one other person on it.
    #[test]
    fn a_name_in_another_script_takes_the_meetings_spelling() {
        let transcript = "You: haan, main kal tak deck bhej dunga.\nOthers: सिंधु बिस्वाल yahan, theek hai.";
        let raw = r#"{"commitments":[{"owner":"you","description":"Send the deck","contact":"सिंधु बिस्वाल","deadline":"tomorrow","quote":"main kal tak deck bhej dunga"}]}"#;
        let found = parse_commitments(raw, transcript, &["Sinead Bhatt".to_string()]);
        assert_eq!(found[0].contact.as_deref(), Some("Sinead Bhatt"));
        assert!(same_script("Pranav", "Sinead Bhatt"));
        assert!(!same_script("सिंधु", "Sinead"));
    }

    #[test]
    fn the_roster_is_the_other_people_never_the_reader() {
        let own = "Nishant";
        // An example: the window showed only the reader; the link came
        // from a one-to-one WhatsApp chat with Pranav.
        assert_eq!(others_on_call(&["Nishant".into()], own, Some("Pranav Bro")), vec!["Pranav Bro".to_string()]);
        // The window and the chat name the same person: listed once.
        assert_eq!(
            others_on_call(&["Nishant Chinchole".into(), "Pranav Chinchole".into()], own, Some("Pranav Bro")),
            vec!["Pranav Chinchole".to_string()]
        );
        // A group call keeps everyone else; "(You)" marks are dropped.
        assert_eq!(
            others_on_call(&["Nishant (You)".into(), "Dana".into(), "Kenji".into()], own, None),
            vec!["Dana".to_string(), "Kenji".to_string()]
        );
        // Nothing known: an empty roster, never the reader's own name.
        assert!(others_on_call(&["Nishant".into()], own, None).is_empty());
    }

    #[test]
    fn keeps_grounded_commitments_both_ways() {
        let raw = r#"{"commitments": [
            {"owner": "you", "description": "Send Kenji the rollback checklist", "contact": "Kenji", "deadline": "tonight", "quote": "I'll send it tonight, right after this."},
            {"owner": "them", "description": "Kenji to find who can take Saturday", "contact": null, "deadline": null, "quote": "I'll find out who can take Saturday"}
        ]}"#;
        let found = parse_commitments(raw, CALL, &["Kenji Watanabe".to_string()]);
        assert_eq!(found.len(), 2);
        assert!(found[0].yours && !found[1].yours);
        assert_eq!(found[0].deadline.as_deref(), Some("tonight"));
        // "Kenji" is in the roster line "Kenji Watanabe".
        assert_eq!(found[0].contact.as_deref(), Some("Kenji"));
        // No contact given, one other person on the call: that person.
        assert_eq!(found[1].contact.as_deref(), Some("Kenji Watanabe"));
    }

    #[test]
    fn drops_a_commitment_whose_quote_is_not_in_the_transcript() {
        let raw = r#"{"commitments": [{"owner": "you", "description": "Send the invoice", "contact": null, "deadline": null, "quote": "I will send the invoice on Monday"}]}"#;
        assert!(parse_commitments(raw, CALL, &[]).is_empty());
    }

    #[test]
    fn drops_an_unknown_owner_and_an_invented_contact() {
        let raw = r#"{"commitments": [
            {"owner": "someone", "description": "Lock the date", "contact": null, "deadline": null, "quote": "then we lock the eighteenth"},
            {"owner": "you", "description": "Send the rollback checklist", "contact": "Priya", "deadline": null, "quote": "I'll send it tonight"}
        ]}"#;
        let found = parse_commitments(raw, CALL, &["Kenji Watanabe".to_string(), "Dana Whitfield".to_string()]);
        assert_eq!(found.len(), 1, "the unknown owner is dropped");
        // Priya is named nowhere, and two others were on the call.
        assert_eq!(found[0].contact, None);
    }

    #[test]
    fn a_reply_that_is_not_json_yields_nothing() {
        assert!(parse_commitments("no commitments here", CALL, &[]).is_empty());
        assert!(parse_commitments(r#"{"commitments": []}"#, CALL, &[]).is_empty());
    }

    #[test]
    fn evidence_is_the_quoted_line_with_its_neighbours() {
        let snippet = context_around(CALL, "I'll send it tonight");
        assert!(snippet.contains("where are we on the rollback side"));
        assert!(snippet.contains("I'll send it tonight"));
        assert!(snippet.contains("Dry run stays"));
    }
}
