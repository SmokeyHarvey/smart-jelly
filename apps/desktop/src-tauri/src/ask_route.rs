//! "Pick the action first", Phase 0: a cloud stand-in labels each Ask
//! Jelly question in the background, so a later router model has labelled
//! examples to learn from before it replaces the stand-in.
//!
//! **Shadow only.** It never changes how a question is answered: the label
//! runs on its own thread beside today's loop and is kept nowhere but in
//! the staging answer capture (purpose `ask_route`, `answers.rs`). It
//! runs only in a staging build and only while the
//! admin's `ask_route` switch is on for this person. The input is the same
//! user message the loop is given, so the two rows join by it.

/// The labels, in the order the scope names them.
pub const LABELS: &[&str] = &["answer", "tools", "email", "event", "deck", "deck_revise", "doc", "sheet"];

/// Labels a question by what has to happen next (shadow only).
pub const ROUTE_INSTRUCTIONS: &str = crate::named_prompt!("ask_route.route_instructions", r#"Label one question put to Smart Jelly, a personal memory assistant, by what must happen next. You get what Jelly already has (profile, people, open loops, conversation, CONTEXT) and the QUESTION. Do not answer it.

- answer: what is given already answers it.
- tools: something must be looked up first, and nothing made.
- email: write an email.
- event: add a calendar event or invite.
- deck: make a new slide deck.
- deck_revise: change a deck Jelly made.
- doc: write a new Google Doc.
- sheet: make a new Google Sheet.

If several apply, pick the first step.

Respond with a single JSON object and nothing else: {"label": "<one label>", "confidence": <0 to 1>}"#);

/// Labels this question in the background, if this build and the admin's
/// switch allow it. Returns at once; the answer is captured by the call
/// itself (`openai::generate_json` notes it in staging).
pub fn shadow(storage: &crate::storage::Storage, prompt: &str) {
    if !crate::answers::enabled() || !crate::features::enabled(storage, "ask_route") {
        return;
    }
    let prompt = prompt.to_string();
    std::thread::spawn(move || {
        match crate::openai::generate_json(ROUTE_INSTRUCTIONS, &prompt, "ask_route") {
            Ok(raw) => {
                let label = serde_json::from_str::<serde_json::Value>(&raw)
                    .ok()
                    .and_then(|v| v.get("label").and_then(|l| l.as_str()).map(str::to_string))
                    .filter(|l| LABELS.contains(&l.as_str()));
                println!("[ask_route] shadow label: {}", label.as_deref().unwrap_or("(not a label)"));
            }
            Err(e) => println!("[ask_route] shadow failed: {}", e.0),
        }
    });
}

/// Every named prompt in this file, for the registry test.
#[cfg(test)]
pub(crate) fn named_prompts() -> Vec<String> {
    vec![ROUTE_INSTRUCTIONS.to_string()]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_label_is_described_and_the_answer_shape_is_named() {
        for l in LABELS {
            assert!(ROUTE_INSTRUCTIONS.contains(&format!("- {l}:")), "{l} has no description");
        }
        assert!(ROUTE_INSTRUCTIONS.contains(r#"{"label""#));
    }

    #[test]
    fn it_never_runs_outside_staging_or_with_the_switch_off() {
        // Tests are not a staging build, and the switch defaults to off:
        // nothing is spawned and nothing is called.
        let s = crate::storage::Storage::in_memory_for_tests();
        assert!(!crate::features::enabled(&s, "ask_route"));
        shadow(&s, "QUESTION: email Pranav that Monday works");
    }
}
