//! The card's main button is the agent's next step, not a fixed pair of
//! buttons.
//!
//! An agent that stops before a final step (the last Submit, Send or Post)
//! says so on the question it waits with: the question's card carries
//! `next` (the button's label, one line on what the step does and whether
//! it pays, posts or is free), and its first answer is that step. This
//! module reads that from the agent's chat for a task's card, here and on
//! the phone. The tap is sent as the answer, the way every chip is; the
//! agent then does that one step and checks the page itself. Nothing here
//! decides that a step worked: that is the agent's own report, read by
//! `loop_settle`.

use std::collections::HashMap;

use serde::Serialize;
use serde_json::Value;
use tauri::{AppHandle, Manager};

use crate::agents::AgentTurn;
use crate::storage::Storage;

/// The step as the agent named it, cleaned for a card.
#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct FinalStep {
    /// The button's words: "Submit the listing".
    pub label: String,
    /// What is pressed and where, and whether it pays, posts or is free.
    pub step: String,
    /// The step while it runs: "Submitting the listing on ScrollLaunch."
    pub doing: Option<String>,
}

/// One line for a person: no line breaks, no dashes, not too long.
fn line(v: Option<&Value>, max: usize) -> String {
    let s = v.and_then(|x| x.as_str()).unwrap_or("");
    let one = crate::openai::plain_dashes(s).split_whitespace().collect::<Vec<_>>().join(" ");
    one.chars().take(max).collect::<String>().trim().to_string()
}

/// The step on a question's card, if it names one. The server cleans it
/// when the agent writes it (final_step.ts `cleanFinalStep`); this keeps a
/// card from an older or odd server sound. Pure, for the tests.
pub fn of_card(card: &Value) -> Option<FinalStep> {
    if card.get("kind").and_then(|k| k.as_str()) != Some("question") {
        return None;
    }
    let next = card.get("next").filter(|n| n.is_object())?;
    let label = line(next.get("label"), 40).trim_end_matches(['.', '!', ':', ';', ',']).trim().to_string();
    let step = line(next.get("step"), 220);
    if label.is_empty() || step.is_empty() {
        return None;
    }
    Some(FinalStep { label, step, doing: Some(line(next.get("doing"), 220)).filter(|d| !d.is_empty()) })
}

/// What the tap on the step's button sends, and so what the chat shows the
/// person said (final_step.ts `finalYes`, the same words).
pub fn yes_value(label: &str) -> String {
    format!("Yes, go ahead: {label}")
}

/// Where a task's last step stands, for its card.
#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct Stage {
    /// "ready": the agent stopped before the step and waits for the tap.
    /// "working": they tapped, and the agent is doing it now.
    pub stage: &'static str,
    pub agent_id: String,
    /// The question's turn and the answer the button sends, as the chips
    /// of the agent's chat send it.
    pub turn_id: String,
    pub value: String,
    pub label: String,
    pub step: String,
    /// What the card says: what was done and where it stopped, or the step
    /// as it runs.
    pub line: String,
    /// When the agent stopped, ms: "See it first" opens the chat there.
    pub at: i64,
}

/// What the chat alone says: the agent's newest question that names a last
/// step, and whether they have tapped it. `Some(false)`: not answered yet.
/// `Some(true)`: the next thing they said was that button. None: no such
/// question, or they answered something else (the step no longer stands).
/// Pure, for the tests.
pub fn asked_in(turns: &[AgentTurn]) -> Option<(&AgentTurn, FinalStep, bool)> {
    // Only the agent's newest question counts: an older one is answered or stale.
    let i = turns.iter().rposition(|t| t.role == "agent" && t.step != Some(true) && t.chips.as_ref().is_some_and(|c| !c.is_empty()))?;
    let t = &turns[i];
    let next = of_card(t.card.as_ref()?)?;
    let yes = yes_value(&next.label);
    // The step's own button must be there to tap.
    if !t.chips.as_ref().is_some_and(|c| c.iter().any(|c| c.value == yes)) {
        return None;
    }
    match turns[i + 1..].iter().find(|t| t.role == "user") {
        None => Some((t, next, false)),
        Some(u) if u.text.trim() == yes => Some((t, next, true)),
        Some(_) => None,
    }
}

/// The card's stage from the chat and from what the server says the job is
/// doing (`loop_settle`'s `live`: "needs_ok" while it waits on them,
/// "working" while it runs, None once it stopped). A step is offered only
/// while the job truly waits, and shown as running only while it runs
/// (every state needs real evidence). Just after the
/// tap the record may still say it waits: their tap is in the chat, so it
/// is running. Pure, for the tests.
pub fn stage_of(agent_id: &str, turns: &[AgentTurn], live: Option<&str>) -> Option<Stage> {
    let (t, next, tapped) = asked_in(turns)?;
    let stage = match (tapped, live) {
        (false, Some("needs_ok")) => "ready",
        (true, Some("needs_ok" | "working")) => "working",
        _ => return None,
    };
    let line = if stage == "ready" {
        t.card.as_ref().and_then(|c| c.get("title")).and_then(|x| x.as_str()).filter(|s| !s.trim().is_empty()).unwrap_or(&t.text).trim().to_string()
    } else {
        next.doing.clone().unwrap_or_else(|| format!("Working on it now: {}.", next.label))
    };
    Some(Stage {
        stage,
        agent_id: agent_id.to_string(),
        turn_id: t.id.clone(),
        value: yes_value(&next.label),
        label: next.label,
        step: next.step,
        line: crate::openai::plain_dashes(&line),
        at: chrono::DateTime::parse_from_rfc3339(&t.at).map(|d| d.timestamp_millis()).unwrap_or(0),
    })
}

/// Every open task whose agent stopped before a last step, or is doing it
/// now: from the settle step's record of each hand-over and that agent's
/// chat as kept here. Reads only; no network.
pub fn all(app: &AppHandle) -> HashMap<String, Stage> {
    let storage = app.state::<Storage>();
    let settled = crate::loop_settle::all(&storage);
    let mut chats: HashMap<String, Vec<AgentTurn>> = HashMap::new();
    let mut out: HashMap<String, Stage> = HashMap::new();
    for (task_id, s) in &settled {
        let Some(live) = s.live.as_deref() else { continue };
        let turns = chats.entry(s.agent_id.clone()).or_insert_with(|| crate::agents::agent_turns_cached(app.clone(), s.agent_id.clone()));
        if let Some(stage) = stage_of(&s.agent_id, turns, Some(live)) {
            out.insert(task_id.clone(), stage);
        }
    }
    // One question is one task's: when an agent has several loops live, the
    // step belongs to the one handed over last.
    let handed = |id: &str| settled.get(id).map(|s| s.handed_at).unwrap_or(0);
    let mut newest: HashMap<String, i64> = HashMap::new();
    for (id, st) in &out {
        let e = newest.entry(st.agent_id.clone()).or_insert(i64::MIN);
        *e = (*e).max(handed(id));
    }
    out.retain(|id, st| newest.get(&st.agent_id).copied() == Some(handed(id)));
    out
}

/// One task's last step, for its pane on the Mac.
#[tauri::command(async)]
pub fn task_final_step(app: AppHandle, task_id: String) -> Option<Stage> {
    all(&app).remove(&task_id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agents::Chip;
    use serde_json::json;

    fn turn(id: &str, role: &str, text: &str) -> AgentTurn {
        AgentTurn { id: id.into(), role: role.into(), text: text.into(), chips: None, card: None, image: None, step: None, mark: None, ack: None, at: "2026-11-28T10:00:00Z".into() }
    }

    fn asked() -> AgentTurn {
        let q = "The ScrollLaunch listing is filled in. I stopped before Submit.";
        AgentTurn {
            chips: Some(vec![Chip { label: "Submit the listing".into(), value: "Yes, go ahead: Submit the listing".into() }, Chip { label: "Change the tagline".into(), value: "Change the tagline".into() }]),
            card: Some(json!({ "kind": "question", "title": q, "sub": "Next: Press Submit for review on ScrollLaunch. Free launch, nothing is paid.", "next": { "label": "Submit the listing", "step": "Press Submit for review on ScrollLaunch. Free launch, nothing is paid.", "check": "ScrollLaunch shows it as waiting for review", "doing": "Submitting the listing on ScrollLaunch." } })),
            ..turn("q", "agent", q)
        }
    }

    #[test]
    fn a_card_names_a_step_only_with_its_label_and_its_line() {
        let full = json!({ "kind": "question", "title": "x", "next": { "label": "Submit the listing.", "step": "Press Submit \u{2014} free.", "doing": "" } });
        let got = of_card(&full).unwrap();
        assert_eq!(got.label, "Submit the listing");
        assert!(!got.step.contains('\u{2014}'), "no dash reaches a card: {}", got.step);
        assert_eq!(got.doing, None);
        assert_eq!(of_card(&json!({ "kind": "question", "title": "x" })), None);
        assert_eq!(of_card(&json!({ "kind": "question", "next": { "label": "Submit", "step": " " } })), None);
        assert_eq!(of_card(&json!({ "kind": "question", "next": { "label": "", "step": "Press it." } })), None);
        // Another kind of card never offers a step.
        assert_eq!(of_card(&json!({ "kind": "report", "next": { "label": "Submit", "step": "Press it." } })), None);
    }

    #[test]
    fn the_step_is_offered_only_while_the_job_waits() {
        let turns = vec![turn("u", "user", "Launch it on Scrolllaunch too"), asked()];
        let st = stage_of("a1", &turns, Some("needs_ok")).unwrap();
        assert_eq!((st.stage, st.label.as_str(), st.turn_id.as_str()), ("ready", "Submit the listing", "q"));
        assert_eq!(st.value, "Yes, go ahead: Submit the listing");
        assert_eq!(st.line, "The ScrollLaunch listing is filled in. I stopped before Submit.");
        assert_eq!(st.step, "Press Submit for review on ScrollLaunch. Free launch, nothing is paid.");
        // The job stopped (a day passed, or it was stopped): no button that would do nothing.
        assert_eq!(stage_of("a1", &turns, None), None);
        // Running without their tap is not this step running.
        assert_eq!(stage_of("a1", &turns, Some("working")), None);
    }

    #[test]
    fn their_tap_shows_it_running_until_the_job_stops() {
        let mut turns = vec![asked(), turn("y", "user", "Yes, go ahead: Submit the listing"), turn("d", "agent", "Submitting the listing on ScrollLaunch.")];
        // Just after the tap the record still says it waits: the tap is in the chat.
        let st = stage_of("a1", &turns, Some("needs_ok")).unwrap();
        assert_eq!((st.stage, st.line.as_str()), ("working", "Submitting the listing on ScrollLaunch."));
        assert_eq!(stage_of("a1", &turns, Some("working")).unwrap().stage, "working");
        // Once it stopped, the card is no longer this one: the agent's own
        // report and the settle step say how it ended.
        turns.push(turn("r", "agent", "Done. Submitted. ScrollLaunch shows it as waiting for their review."));
        assert_eq!(stage_of("a1", &turns, None), None);
    }

    #[test]
    fn another_answer_or_a_newer_question_ends_the_offer() {
        // They asked for a change instead.
        let changed = vec![asked(), turn("c", "user", "Change the tagline")];
        assert_eq!(stage_of("a1", &changed, Some("working")), None);
        assert_eq!(stage_of("a1", &changed, Some("needs_ok")), None);
        // A newer question without a step (something is missing first).
        let mut missing = turn("m", "agent", "It needs a logo before it can be submitted.");
        missing.chips = Some(vec![Chip { label: "Use the Smart Jelly logo".into(), value: "Use the Smart Jelly logo".into() }]);
        missing.card = Some(json!({ "kind": "question", "title": "It needs a logo before it can be submitted." }));
        assert_eq!(stage_of("a1", &[asked(), missing], Some("needs_ok")), None);
        // The step's own button is gone from the answers: nothing to tap.
        let mut odd = asked();
        odd.chips = Some(vec![Chip { label: "Change the tagline".into(), value: "Change the tagline".into() }]);
        assert_eq!(stage_of("a1", &[odd], Some("needs_ok")), None);
        // A step line after the question does not hide it.
        let mut step = turn("s", "agent", "Waiting for your approval: Submit the listing");
        step.step = Some(true);
        assert_eq!(stage_of("a1", &[asked(), step], Some("needs_ok")).unwrap().stage, "ready");
    }
}
