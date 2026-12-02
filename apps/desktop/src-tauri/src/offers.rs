//! One step ahead, so Jelly does more than what it is told. After an
//! answer in Ask Jelly, at the end of the morning
//! brief, on a call's notes and before a call, Jelly offers the one next
//! thing the reader would very likely want: a line on why, a question, and
//! two or three choices. A choice is the message Jelly is then asked, as if
//! the reader had typed it; nothing is made or sent until they tap, and
//! every draft still waits on its own button after that.
//!
//! Whether there is anything worth offering is decided by `next_step.rs`,
//! the same six steps everywhere, from the reader's own memory and work;
//! most moments get none. What the reader does with each offer is kept and
//! shapes the next ones.

use chrono::{Datelike, Local, TimeZone};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Manager};

use crate::next_step::Moment;
use crate::storage::Storage;

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct OfferChoice {
    pub label: String,
    /// What Jelly is asked when this is tapped; with nothing below either,
    /// it is "Not now".
    #[serde(default)]
    pub ask: Option<String>,
    /// Opens this chat instead: the draft Jelly already made.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub open_chat: Option<String>,
    /// Puts that ready draft off until `later_until` ("Remind me Friday").
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ready_later: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub later_until: Option<i64>,
    /// A yes starts one of their agents on
    /// this work (Dream's `dream_start`) instead of asking in a chat.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<AgentStart>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct AgentStart {
    pub text: String,
    /// "code" | "docs" | "reply" | "research".
    pub kind: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct Offer {
    /// The `offer_log` row; empty for an offer about a ready draft, which
    /// is decided on the draft itself.
    #[serde(default)]
    pub id: String,
    /// What a tap makes: `next_step::KINDS`.
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub person: Option<String>,
    /// "answer" | "brief" | "meeting_notes" | "meeting_prep"
    #[serde(default)]
    pub moment: String,
    /// One line on what Jelly knows that makes this worth offering.
    pub why: String,
    pub question: String,
    pub choices: Vec<OfferChoice>,
}

/// Weighs a moment once and keeps the outcome, offer or not; a moment
/// already weighed returns what was decided then (`fresh_for`: weighed
/// again when the earlier "nothing" is older than that).
fn weigh_once(storage: &Storage, m: &Moment, fresh_for: Option<i64>) -> Option<Offer> {
    let now = crate::jobs::now_ms();
    if let Some((state, offer, at)) = storage.offer_logged(m.kind, &m.key) {
        let stale = state == "none" && fresh_for.is_some_and(|f| at < now - f);
        if !stale {
            return offer.filter(|_| state == "shown");
        }
    }
    let offer = crate::next_step::weigh(storage, m);
    storage.log_offer(m.kind, &m.key, offer.as_ref(), now);
    offer
}

/// The morning brief's offer.
pub fn for_brief(storage: &Storage, brief: &str) -> Option<Offer> {
    let key = Local::now().format("%Y-%m-%d").to_string();
    weigh_once(storage, &Moment { kind: "brief", key, said: brief.to_string(), ..Default::default() }, None)
}

/// The offer under a chat's latest answer: the one already
/// weighed, or (when `make` is true) a new one. Kept with the chat, so it
/// is there when the chat is opened again, until it is taken or put away.
#[tauri::command]
pub async fn answer_offer(app: AppHandle, chat_id: String, make: Option<bool>) -> Option<(i64, Offer)> {
    tauri::async_runtime::spawn_blocking(move || {
        let storage = app.state::<Storage>();
        let turns = storage.get_session_turns(&chat_id);
        let last = turns.iter().rposition(|t| t.speaker == "jelly")?;
        let at = last as i64;
        let key = format!("{chat_id}:{at}");
        if let Some((state, offer, _)) = storage.offer_logged("answer", &key) {
            return offer.filter(|_| state == "shown").map(|o| (at, o));
        }
        if !make.unwrap_or(false) {
            return None;
        }
        let asked = turns[..last].iter().rev().find(|t| t.speaker == "user").map(|t| t.text.clone()).unwrap_or_default();
        let m = Moment { kind: "answer", key, said: turns[last].text.clone(), asked, ..Default::default() };
        weigh_once(&storage, &m, None).map(|o| (at, o))
    })
    .await
    .ok()
    .flatten()
}

/// Taken or put away, under an answer: it doesn't come back, and it counts.
#[tauri::command]
pub fn offer_done(storage: tauri::State<Storage>, chat_id: String, turn: i64, state: String) {
    if let Some((_, Some(o), _)) = storage.offer_logged("answer", &format!("{chat_id}:{turn}")) {
        storage.decide_offer(&o.id, &state, crate::jobs::now_ms());
    }
}

/// Taken or put away anywhere else (the brief, a call's notes or prep).
#[tauri::command]
pub fn offer_decided(storage: tauri::State<Storage>, id: String, state: String) -> bool {
    !id.is_empty() && storage.decide_offer(&id, &state, crate::jobs::now_ms())
}

/// A choice tapped outside the main window (the morning brief): asked in a
/// new chat there.
#[tauri::command]
pub fn ask_in_main(app: AppHandle, question: String) {
    use tauri::Emitter;
    crate::commands::reveal_main_view(&app, "today");
    let _ = app.emit("ask-in-main", question);
}

/// "Remind me Friday": the ready draft waits until then.
#[tauri::command]
pub fn ready_later_until(app: AppHandle, storage: tauri::State<Storage>, id: String, until: i64) -> bool {
    use tauri::Emitter;
    let now = crate::jobs::now_ms();
    let ok = storage.set_ready_later(&id, until.max(now + 60 * 60_000), now);
    let _ = app.emit("ready-changed", ());
    ok
}

/// 9:00 on the day something is due (the day before when it is due
/// first thing), or tomorrow at 9:00 when that is too close: (when, label).
pub fn remind_at(due: Option<i64>, now: i64) -> (i64, String) {
    let nine = |ms: i64| {
        let d = Local.timestamp_millis_opt(ms).single().unwrap_or_else(Local::now);
        Local.with_ymd_and_hms(d.year(), d.month(), d.day(), 9, 0, 0).single().map(|t| t.timestamp_millis()).unwrap_or(ms)
    };
    let tomorrow = nine(now + 24 * 60 * 60_000);
    match due.map(nine).filter(|t| *t > now + 2 * 60 * 60_000 && *t > tomorrow) {
        Some(t) => (t, format!("Remind me {}", Local.timestamp_millis_opt(t).single().map(|d| d.format("%A").to_string()).unwrap_or_default())),
        None => (tomorrow, "Remind me tomorrow".into()),
    }
}

/// Under a call's follow-ups, what Jelly already did about them
/// (the draft it made after the call, to review), or, when nothing is
/// drafted, the one next step worth offering. Nothing once the follow-up
/// went or was put away.
#[tauri::command]
pub async fn meeting_notes_offer(app: AppHandle, meeting_id: String) -> Option<Offer> {
    tauri::async_runtime::spawn_blocking(move || {
        let storage = app.state::<Storage>();
        let now = crate::jobs::now_ms();
        if let Some(r) = storage.ready_by_key(&format!("followup:{meeting_id}")) {
            match r.state.as_str() {
                "ready" => {
                    let chat_app = (r.source != "gmail").then(|| r.source.clone());
                    let mine_due = storage
                        .list_tasks()
                        .into_iter()
                        .filter(|t| t.status == "open" && t.kind != "followup" && r.contact.as_deref().is_some_and(|c| t.contact.as_deref().is_some_and(|x| crate::resolution::same_person(c, x))))
                        .filter_map(|t| t.deadline_ts)
                        .filter(|d| *d > now)
                        .min();
                    let (until, label) = remind_at(mine_due, now);
                    let to = r.contact.clone().unwrap_or_default();
                    let first = to.split_whitespace().next().unwrap_or(&to).to_string();
                    return Some(Offer {
                        id: String::new(),
                        kind: if chat_app.is_some() { "chat_message".into() } else { "email".into() },
                        person: r.contact.clone(),
                        moment: "meeting_notes".into(),
                        why: format!("Your follow-up to {first} is drafted. {}", r.why.trim()).trim().to_string(),
                        question: "Review it and send?".into(),
                        choices: vec![
                            OfferChoice { label: if chat_app.is_some() { "Review the message".into() } else { "Review the email".into() }, open_chat: r.chat_id.clone(), ..Default::default() },
                            OfferChoice { label, ready_later: Some(r.id.clone()), later_until: Some(until), ..Default::default() },
                            OfferChoice { label: "Not now".into(), ..Default::default() },
                        ],
                    });
                }
                // Sent, or the reader said it isn't needed: settled.
                "done" | "dismissed" => return None,
                _ => {}
            }
        }
        let note = storage.list_meeting_notes(300).into_iter().find(|n| n.id == meeting_id)?;
        let summary = note.summary.clone().filter(|s| !s.trim().is_empty())?;
        let reader = storage.get_string_setting("user_name", "");
        let people: Vec<String> = note.participants.iter().filter(|p| !(reader.trim().len() > 1 && crate::resolution::same_person(p, &reader))).cloned().collect();
        let when = Local.timestamp_millis_opt(note.started_at).single().map(|t| t.format("%a %-d %b, %-I:%M %p").to_string()).unwrap_or_default();
        let said = format!("{} call{}, {when}. Jelly's notes:\n{summary}", note.service, if people.is_empty() { String::new() } else { format!(" with {}", people.join(", ")) });
        weigh_once(&storage, &Moment { kind: "meeting_notes", key: meeting_id, said, people, ..Default::default() }, None)
    })
    .await
    .ok()
    .flatten()
}

/// Before a call, one thing worth doing first, from what Jelly
/// knows about the people on it. Weighed again when an earlier "nothing"
/// is six hours old, since what is owed changes before a call.
#[tauri::command]
pub async fn meeting_prep_offer(app: AppHandle, task_id: String) -> Option<Offer> {
    tauri::async_runtime::spawn_blocking(move || {
        let storage = app.state::<Storage>();
        let now = crate::jobs::now_ms();
        let task = storage.get_task(&task_id)?;
        let at = task.deadline_ts.filter(|d| *d > now)?;
        let prep = storage.meeting_prep_for_task(&task_id);
        let people: Vec<String> = prep.as_ref().map(|p| p.participants.clone()).filter(|p| !p.is_empty()).or_else(|| task.contact.clone().map(|c| vec![c])).unwrap_or_default();
        if people.is_empty() {
            return None;
        }
        let when = Local.timestamp_millis_opt(at).single().map(|t| t.format("%a %-d %b, %-I:%M %p").to_string()).unwrap_or_default();
        let mut said = format!("A call with {} at {when}: {}", people.join(", "), task.description);
        if let Some(p) = &prep {
            if !p.agenda.trim().is_empty() {
                said.push_str(&format!("\nAgenda: {}", p.agenda.trim()));
            }
            for x in p.predictions.iter().take(4) {
                said.push_str(&format!("\nWill probably come up: {} ({})", x.point, x.why));
            }
            if let Some(l) = &p.last_time {
                said.push_str(&format!("\nLast time: {l}"));
            }
        }
        weigh_once(&storage, &Moment { kind: "meeting_prep", key: task_id, said, people, ..Default::default() }, Some(6 * 60 * 60_000))
    })
    .await
    .ok()
    .flatten()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_older_offer_without_the_new_fields_still_reads() {
        let o: Offer = serde_json::from_str(r#"{"why": "w", "question": "q?", "choices": [{"label": "Do it", "ask": "Do it"}, {"label": "Not now", "ask": null}]}"#).unwrap();
        assert_eq!(o.id, "");
        assert_eq!(o.choices[1].ask, None);
    }

    #[test]
    fn a_reminder_lands_on_the_day_it_is_due_or_tomorrow() {
        let now = Local.with_ymd_and_hms(2026, 10, 20, 22, 0, 0).single().unwrap().timestamp_millis();
        let friday = Local.with_ymd_and_hms(2026, 10, 23, 18, 0, 0).single().unwrap().timestamp_millis();
        let (at, label) = remind_at(Some(friday), now);
        assert_eq!(label, "Remind me Friday");
        assert_eq!(Local.timestamp_millis_opt(at).single().unwrap().format("%a %H:%M").to_string(), "Fri 09:00");
        let (_, label) = remind_at(None, now);
        assert_eq!(label, "Remind me tomorrow");
        let soon = Local.with_ymd_and_hms(2026, 10, 21, 12, 0, 0).single().unwrap().timestamp_millis();
        assert_eq!(remind_at(Some(soon), now).1, "Remind me tomorrow");
    }
}
