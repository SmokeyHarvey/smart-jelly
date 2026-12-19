//! Learning that sticks across every path: a one-line correction to any
//! agent becomes how the person works for every path.
//!
//! What the person says to their agents, and what they did with the work
//! their agents and coding jobs handed back (pushed, discarded, Jelly's
//! check), used to stay where it happened: a correction typed in one agent's
//! chat never reached the next agent, a coding job or Ask Jelly. Now:
//!
//! - every message they send an agent is kept here, and the model reads
//!   at once whether it is a standing rule for how they want work done
//!   ("never touch generated files", "always cc Sinead"); a rule is taught
//!   to How you work as theirs, so every path reads it from then on;
//! - the procedural learner reads those messages and the coding jobs'
//!   outcomes (J items) beside their other record, so patterns across many
//!   jobs become ways too, with the same evidence rules as everything else.

use crate::storage::Storage;

const MESSAGES_KEY: &str = "agent_user_messages";
const MESSAGES_KEEP: usize = 300;

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize, PartialEq)]
pub struct AgentMessage {
    pub id: String,
    pub at: i64,
    pub agent: String,
    pub text: String,
}

pub fn messages(storage: &Storage) -> Vec<AgentMessage> {
    serde_json::from_str(&storage.get_string_setting(MESSAGES_KEY, "[]")).unwrap_or_default()
}

/// Keeps a message the person sent an agent themselves.
pub fn note(storage: &Storage, agent: &str, text: &str, at: i64) -> AgentMessage {
    let m = AgentMessage { id: uuid::Uuid::new_v4().to_string(), at, agent: agent.trim().to_string(), text: text.trim().chars().take(1_200).collect() };
    let mut all = messages(storage);
    all.push(m.clone());
    let over = all.len().saturating_sub(MESSAGES_KEEP);
    all.drain(..over);
    storage.set_string_setting(MESSAGES_KEY, &serde_json::to_string(&all).unwrap_or_else(|_| "[]".into()));
    m
}

const RULE_SYSTEM: &str = crate::named_prompt!("work_lessons.rule_system", "A person sent one of their AI agents a message. Decide whether it states a STANDING rule for how they want work done from now on (a correction of how the agent did something, a preference for every job of this kind, a thing never or always to do), as opposed to an instruction only for this one job, a question, or chat.\n\nOnly a standing rule counts. \"Never touch generated files\", \"always cc my co-founder on client mails\", \"don't use emojis in my posts\" are standing. \"Send it now\", \"make this one shorter\", \"what did you find?\" are not. When unsure, false.\n\nWhen it is standing, write it as a rule any assistant can follow, in plain words, keeping their specifics. kind is lesson (something done wrong, not to repeat), preference (how they like a kind of work done) or workflow (steps for a recurring piece of work).\n\nRespond with JSON only: {\"standing\": true or false, \"kind\": \"lesson\" | \"preference\" | \"workflow\", \"title\": \"the rule in one line\", \"body\": \"detail, or empty\", \"scope\": \"the kind of work it is about, a few words, or empty\"}");

/// The model's reading of one message: Some((kind, title, body, scope))
/// when it is a standing rule. Pure on the model's JSON, for the tests.
pub fn rule_of(v: &serde_json::Value) -> Option<(String, String, String, String)> {
    if v.get("standing").and_then(|b| b.as_bool()) != Some(true) {
        return None;
    }
    let s = |k: &str| v.get(k).and_then(|x| x.as_str()).unwrap_or("").trim().to_string();
    let kind = match s("kind").as_str() {
        "preference" => "preference",
        "workflow" => "workflow",
        _ => "lesson",
    };
    let title = s("title");
    (title.chars().count() >= 4).then(|| (kind.to_string(), title, s("body"), s("scope")))
}

/// Reads at once whether a message to an agent is a standing rule, and if
/// it is, teaches it as theirs. On its own thread; nothing waits on it.
pub fn learn_soon(app: &tauri::AppHandle, agent_id: &str, text: &str) {
    let t = text.trim();
    if t.starts_with("__") || t.split_whitespace().count() < 3 {
        return;
    }
    let (app, agent_id, text) = (app.clone(), agent_id.to_string(), t.to_string());
    std::thread::spawn(move || {
        use tauri::Manager;
        let storage = app.state::<Storage>();
        let agent = crate::rt::block_on(async { tokio::time::timeout(std::time::Duration::from_secs(4), crate::agents::agents_list(app.clone())).await })
            .ok()
            .and_then(Result::ok)
            .and_then(|list| list.into_iter().find(|a| a.id == agent_id).map(|a| a.name))
            .unwrap_or_else(|| "their agent".to_string());
        note(&storage, &agent, &text, crate::jobs::now_ms() as i64);
        let prompt = format!("THE AGENT: {agent}\nTHEIR MESSAGE: {}", text.chars().take(1_200).collect::<String>());
        let Ok(raw) = crate::openai::generate_json(&format!("{RULE_SYSTEM}\n\n{}", crate::deliberation::NO_DASHES), &crate::scrub::for_model(&prompt), "work_lesson") else { return };
        let Some((kind, title, body, scope)) = serde_json::from_str::<serde_json::Value>(raw.trim()).ok().as_ref().and_then(rule_of) else { return };
        // Already known in other words: nothing new.
        let known = crate::procedural::active(&storage).iter().any(|p| p.title.trim().eq_ignore_ascii_case(title.trim()));
        if known {
            return;
        }
        match crate::procedural::teach(&storage, &kind, &scope, &title, &body, &[]) {
            Ok(_) => {
                println!("[lessons] kept as how you work, from a message to {agent}: {title}");
                crate::procedural::embed_soon(&app);
                crate::picker::forget_picks();
                crate::library::refresh_soon(&app);
            }
            Err(e) => println!("[lessons] not kept: {e}"),
        }
    });
}

/// The procedural learner's J items: what they told their agents, and
/// what came of coding jobs, in the window. (token text, source).
pub fn material(storage: &Storage, since: i64, until: i64) -> Vec<(String, &'static str, String, String, i64)> {
    let mut out: Vec<(String, &'static str, String, String, i64)> = Vec::new();
    for m in messages(storage).into_iter().filter(|m| m.at > since && m.at <= until) {
        out.push((format!("told their agent {}: {}", m.agent, m.text), "agent_turn", m.id.clone(), m.text.clone(), m.at));
    }
    for l in crate::job_context::all_learned().into_iter().filter(|l| l.at > since && l.at <= until) {
        if !matches!(l.outcome.as_str(), "pushed" | "discarded") {
            continue;
        }
        let check = if l.check.is_empty() { String::new() } else { format!(" Jelly's check said: {}.", l.check.join(" ")) };
        let line = format!("a coding job they {} (asked: {}; it did: {}).{check}", l.outcome, l.asked, l.did);
        out.push((line.clone(), "coding_job", l.job_id.clone(), line, l.at));
    }
    out.sort_by_key(|x| x.4);
    out
}

/// Every named prompt in this file, for the registry test.
#[cfg(test)]
pub(crate) fn named_prompts() -> Vec<String> {
    vec![RULE_SYSTEM.to_string()]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_standing_rule_is_kept_and_as_a_rule() {
        let v = serde_json::json!({ "standing": true, "kind": "lesson", "title": "Never touch generated files", "body": "Files under dist/ are built.", "scope": "coding" });
        assert_eq!(rule_of(&v), Some(("lesson".into(), "Never touch generated files".into(), "Files under dist/ are built.".into(), "coding".into())));
        assert_eq!(rule_of(&serde_json::json!({ "standing": false, "title": "Send it now" })), None);
        assert_eq!(rule_of(&serde_json::json!({ "standing": true, "kind": "odd", "title": "Always cc Sinead" })).unwrap().0, "lesson");
        assert_eq!(rule_of(&serde_json::json!({ "standing": true, "title": "ok" })), None);
    }

    #[test]
    fn messages_to_agents_are_kept_bounded_and_read_by_the_learner() {
        let storage = Storage::in_memory_for_tests();
        for i in 0..(MESSAGES_KEEP + 5) {
            note(&storage, "Code Helper", &format!("message {i}"), 1_000 + i as i64);
        }
        let all = messages(&storage);
        assert_eq!(all.len(), MESSAGES_KEEP);
        assert_eq!(all[0].text, "message 5");
        let items = material(&storage, 1_000 + MESSAGES_KEEP as i64 - 1, i64::MAX);
        assert_eq!(items.len(), 5);
        assert_eq!(items[0].1, "agent_turn");
        assert!(items[0].0.starts_with("told their agent Code Helper: message"));
    }
}
