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
pub const ROUTE_INSTRUCTIONS: &str = crate::named_prompt!("ask_route.route_instructions", "You sort one question someone asked Smart Jelly, their personal memory assistant, by what has to happen next to answer it. You are given what Jelly already knows for this question (their profile, people, open loops, the conversation so far, CONTEXT from memory) and the QUESTION. You do not answer it.\n\
\n\
Pick exactly one label:\n\
- answer: what you are given already answers it; nothing to look up, nothing to make.\n\
- tools: it needs a memory search, a person looked up, their calendar, contacts, mail, documents or recent activity read first, and nothing is to be made.\n\
- email: they want an email written to someone (to send or keep as a draft).\n\
- event: they want a meeting or event put on their calendar, or an invite sent.\n\
- deck: they want a new slide deck or presentation made.\n\
- deck_revise: they want a deck Jelly already made changed (pictures, theme, slides added or removed).\n\
- doc: they want a new document written as a Google Doc.\n\
- sheet: they want a new spreadsheet or table made as a Google Sheet.\n\
\n\
Judge what they want done, not the words used. A question about an email they received is tools, not email. \"Reply to Maya that Monday works\" is email. \"Book 30 minutes with Leo on Friday\" is event. When several fit, pick the one that has to happen first.\n\
\n\
Respond with a single JSON object and nothing else: {\"label\": \"<one of the labels>\", \"confidence\": <0 to 1, how sure you are>}");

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
