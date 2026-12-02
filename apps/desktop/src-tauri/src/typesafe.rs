//! Typed judgements from TypeSafe's Jev, beside the reasoning models --
//! never in place of them.
//!
//! A judgement is a closed question: which of these labels, is this true,
//! how much on this scale. Today those are asked of a generative model as
//! "respond with one JSON object", which pays for generation to get one
//! word back and gives the code nothing to threshold. Jev answers the same
//! questions with a label AND a probability, at roughly a fiftieth of the
//! input price, so the code can act above a floor, leave alone below one,
//! and put the middle in front of a person.
//!
//! Proxy-only, by construction. There is no direct URL and no BYOK path:
//! a reader who is not signed in gets `Err`, callers fall back to what they
//! do today, and nothing new joins the egress allowlist.
//!
//! Every purpose runs under a mode:
//!   off     -- the route exists; nothing calls it (production default)
//!   shadow  -- Jev is asked, its answer is logged beside the current
//!              model's, and the current answer acts
//!   live    -- Jev's answer acts, within the caller's confidence bands
//! The setting is `judge_backend`; `JELLY_JUDGE=shadow|live` overrides it
//! for a test run. Nothing here reads a setting on the hot path: the mode
//! is cached once per process, like the economy tier.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

use crate::deliberation::DeliberationError;

pub const MODEL: &str = "jev-latest";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JudgeMode {
    Off,
    Shadow,
    Live,
}

impl JudgeMode {
    pub fn parse(s: &str) -> JudgeMode {
        match s.trim().to_lowercase().as_str() {
            "shadow" => JudgeMode::Shadow,
            "live" => JudgeMode::Live,
            _ => JudgeMode::Off,
        }
    }
}

static MODE: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

/// Called once at startup from the persisted setting; the env var wins so
/// a test run can opt in without touching the database.
pub fn set_mode(from_setting: &str) {
    let chosen = std::env::var("JELLY_JUDGE").map(|v| JudgeMode::parse(&v)).unwrap_or_else(|_| JudgeMode::parse(from_setting));
    MODE.store(chosen as u8, std::sync::atomic::Ordering::Relaxed);
    if chosen != JudgeMode::Off {
        println!("[judge] TypeSafe judgements: {chosen:?}");
    }
}

pub fn mode() -> JudgeMode {
    match MODE.load(std::sync::atomic::Ordering::Relaxed) {
        1 => JudgeMode::Shadow,
        2 => JudgeMode::Live,
        _ => JudgeMode::Off,
    }
}

// ---- questions --------------------------------------------------------

#[derive(Serialize, Clone, Debug)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum Question {
    Noul { instructions: String },
    Choice { instructions: String, criteria: BTreeMap<String, String> },
    Score { instructions: String, criteria: Vec<String> },
}

/// A yes/no: P(yes) comes back.
pub fn noul(instructions: &str) -> Question {
    Question::Noul { instructions: instructions.to_string() }
}

/// One of a closed set. `options` maps the key the code will act on to
/// the description the model reads. Keys are what comes back.
pub fn choice(instructions: &str, options: &[(&str, &str)]) -> Question {
    Question::Choice {
        instructions: instructions.to_string(),
        criteria: options.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect(),
    }
}

/// Ordered levels, two to ten, lowest first.
pub fn score(instructions: &str, levels: &[&str]) -> Question {
    Question::Score { instructions: instructions.to_string(), criteria: levels.iter().map(|l| l.to_string()).collect() }
}

// ---- answers ----------------------------------------------------------

#[derive(Deserialize, Clone, Debug)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum Answer {
    Noul { noul: f64 },
    Choice { choice: String, probabilities: BTreeMap<String, f64>, confidence: f64 },
    Score { score: f64, probabilities: BTreeMap<String, f64>, confidence: f64 },
}

#[derive(Deserialize, Debug)]
struct Usage {
    #[serde(default)]
    input_tokens: i64,
    #[serde(default)]
    output_tokens: i64,
}

#[derive(Deserialize, Debug)]
struct Reply {
    #[serde(default)]
    model: String,
    answers: BTreeMap<String, Answer>,
    usage: Option<Usage>,
}

#[derive(Serialize)]
struct Body<'a> {
    model: &'a str,
    state: &'a serde_json::Value,
    questions: &'a BTreeMap<String, Question>,
}

/// One request, every question answered in parallel on the other side.
/// `state` is whatever the questions are about -- keep it to what the
/// decision needs; Jev's own docs say unrelated content acts as a
/// distractor.
pub fn judge(
    state: &serde_json::Value,
    questions: &BTreeMap<String, Question>,
    purpose: &'static str,
) -> Result<BTreeMap<String, Answer>, DeliberationError> {
    if questions.is_empty() {
        return Ok(BTreeMap::new());
    }
    let routed = crate::backend::route(
        crate::backend::Endpoint::Judge,
        "",
        Err(DeliberationError("typed judgements run only through the hosted backend".to_string())),
    )?;
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(30))
        .build()
        .unwrap_or_else(|_| reqwest::Client::new());
    let body = Body { model: MODEL, state, questions };
    let reply = crate::rt::block_on(async {
        let resp = client
            .post(&routed.url)
            .bearer_auth(&routed.bearer)
            .header("x-jelly-purpose", purpose)
            .json(&body)
            .send()
            .await
            .map_err(|e| DeliberationError(format!("failed to reach the judge: {e}")))?;
        if !resp.status().is_success() {
            let status = resp.status();
            if status == reqwest::StatusCode::UNAUTHORIZED {
                crate::backend::session_rejected(routed.hosted);
            }
            let text = resp.text().await.unwrap_or_default();
            return Err(DeliberationError(format!("judge returned HTTP {status}: {text}")));
        }
        resp.json::<Reply>().await.map_err(|e| DeliberationError(format!("bad reply from the judge: {e}")))
    })?;

    if let Some(u) = &reply.usage {
        crate::usage::record("typesafe", purpose, u.input_tokens, 0, u.output_tokens);
    }
    crate::usage::note_last_backend("typesafe", if reply.model.is_empty() { MODEL } else { &reply.model }, purpose);

    // Validated like jev-ultrafast validates: an answer that names an
    // option we did not offer, or whose probabilities do not add up, or
    // whose choice is not the most probable one, is a malformed answer,
    // and a malformed answer must never act.
    let mut out = BTreeMap::new();
    for (id, q) in questions {
        let Some(a) = reply.answers.get(id) else {
            return Err(DeliberationError(format!("judge answered nothing for {id:?}")));
        };
        validate(id, q, a)?;
        out.insert(id.clone(), a.clone());
    }
    Ok(out)
}

fn finite_unit(x: f64) -> bool {
    x.is_finite() && (0.0..=1.0).contains(&x)
}

pub fn validate(id: &str, q: &Question, a: &Answer) -> Result<(), DeliberationError> {
    let bad = |why: &str| Err(DeliberationError(format!("judge answer for {id:?} is invalid: {why}")));
    match (q, a) {
        (Question::Noul { .. }, Answer::Noul { noul }) => {
            if !finite_unit(*noul) {
                return bad("noul outside 0..1");
            }
        }
        (Question::Choice { criteria, .. }, Answer::Choice { choice, probabilities, confidence }) => {
            if !criteria.contains_key(choice) {
                return bad("choice is not an offered option");
            }
            if probabilities.keys().collect::<Vec<_>>() != criteria.keys().collect::<Vec<_>>() {
                return bad("probabilities do not cover exactly the offered options");
            }
            if !probabilities.values().all(|p| finite_unit(*p)) || !finite_unit(*confidence) {
                return bad("a probability is outside 0..1");
            }
            let sum: f64 = probabilities.values().sum();
            if (sum - 1.0).abs() > 0.02 {
                return bad("probabilities do not sum to 1");
            }
            let max = probabilities.values().cloned().fold(0.0, f64::max);
            if probabilities[choice] < max - 1e-6 {
                return bad("choice is not the most probable option");
            }
        }
        (Question::Score { criteria, .. }, Answer::Score { score, probabilities, confidence }) => {
            if !score.is_finite() || *score < 0.0 || *score > (criteria.len().saturating_sub(1)) as f64 + 1e-6 {
                return bad("score outside the offered levels");
            }
            if !probabilities.values().all(|p| finite_unit(*p)) || !finite_unit(*confidence) {
                return bad("a probability is outside 0..1");
            }
        }
        _ => return bad("answer type does not match the question type"),
    }
    Ok(())
}

// ---- shadow -----------------------------------------------------------

/// Asks Jev one yes/no beside a decision the current model already made,
/// and logs the two together. Returns P(yes), or None when judgements are
/// off or the call failed. Never changes what the caller does: in shadow
/// the current verdict acts, and this is only how the comparison log
/// fills. Errors are printed, not propagated -- a failed shadow call must
/// not cost the reader the real decision.
pub fn shadow_noul(purpose: &'static str, state: serde_json::Value, instructions: &str, current: Option<bool>) -> Option<f64> {
    if mode() == JudgeMode::Off {
        return None;
    }
    let mut questions = BTreeMap::new();
    questions.insert("verdict".to_string(), noul(instructions));
    match judge(&state, &questions, purpose) {
        Ok(answers) => {
            let p = match answers.get("verdict") {
                Some(Answer::Noul { noul }) => *noul,
                _ => return None,
            };
            let jev = if p >= 0.5 { "yes" } else { "no" };
            let cur = match current {
                Some(true) => "yes",
                Some(false) => "no",
                None => "no-verdict",
            };
            shadow_log(purpose, cur, jev, p);
            Some(p)
        }
        Err(e) => {
            println!("[judge:shadow] {purpose} unavailable: {}", e.0);
            None
        }
    }
}

/// Stage 1 record: what the current model said, what Jev said, and
/// whether they agree. One line per judgement, so a week of them can be
/// grepped into an agreement rate before anything is allowed to act.
pub fn shadow_log(purpose: &str, current: &str, jev: &str, probability: f64) {
    let agree = current.eq_ignore_ascii_case(jev);
    println!("[judge:shadow] {purpose} current={current:?} jev={jev:?} p={probability:.2} {}", if agree { "agree" } else { "DISAGREE" });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn opts() -> BTreeMap<String, String> {
        [("a", "first"), ("b", "second"), ("c", "third")].iter().map(|(k, v)| (k.to_string(), v.to_string())).collect()
    }

    #[test]
    fn a_choice_must_be_offered_probable_and_normalised() {
        let q = Question::Choice { instructions: "x".into(), criteria: opts() };
        let good = Answer::Choice {
            choice: "b".into(),
            probabilities: [("a", 0.2), ("b", 0.7), ("c", 0.1)].iter().map(|(k, v)| (k.to_string(), *v)).collect(),
            confidence: 0.55,
        };
        assert!(validate("q", &q, &good).is_ok());

        let not_offered = Answer::Choice { choice: "z".into(), probabilities: [("a", 0.2), ("b", 0.7), ("c", 0.1)].iter().map(|(k, v)| (k.to_string(), *v)).collect(), confidence: 0.5 };
        assert!(validate("q", &q, &not_offered).is_err());

        let not_argmax = Answer::Choice { choice: "a".into(), probabilities: [("a", 0.2), ("b", 0.7), ("c", 0.1)].iter().map(|(k, v)| (k.to_string(), *v)).collect(), confidence: 0.5 };
        assert!(validate("q", &q, &not_argmax).is_err(), "the choice must be the most probable option");

        let unnormalised = Answer::Choice { choice: "b".into(), probabilities: [("a", 0.5), ("b", 0.7), ("c", 0.1)].iter().map(|(k, v)| (k.to_string(), *v)).collect(), confidence: 0.5 };
        assert!(validate("q", &q, &unnormalised).is_err());

        let missing_option = Answer::Choice { choice: "b".into(), probabilities: [("a", 0.3), ("b", 0.7)].iter().map(|(k, v)| (k.to_string(), *v)).collect(), confidence: 0.5 };
        assert!(validate("q", &q, &missing_option).is_err(), "every offered option must have a probability");
    }

    #[test]
    fn a_noul_is_a_probability_and_types_must_match() {
        let q = noul("is it?");
        assert!(validate("n", &q, &Answer::Noul { noul: 0.83 }).is_ok());
        assert!(validate("n", &q, &Answer::Noul { noul: 1.2 }).is_err());
        assert!(validate("n", &q, &Answer::Noul { noul: f64::NAN }).is_err());
        let wrong_type = Answer::Choice { choice: "a".into(), probabilities: BTreeMap::new(), confidence: 1.0 };
        assert!(validate("n", &q, &wrong_type).is_err());
    }

    #[test]
    fn a_score_stays_within_its_levels() {
        let q = score("how much?", &["none", "some", "lots"]);
        let ok = Answer::Score { score: 1.4, probabilities: BTreeMap::new(), confidence: 0.6 };
        assert!(validate("s", &q, &ok).is_ok());
        let high = Answer::Score { score: 2.5, probabilities: BTreeMap::new(), confidence: 0.6 };
        assert!(validate("s", &q, &high).is_err());
    }

    #[test]
    fn shadow_is_a_no_op_when_off() {
        // Off must mean no request at all -- not a request that fails.
        // The process-wide mode starts at Off, and this asserts the
        // helper returns before touching the network.
        MODE.store(JudgeMode::Off as u8, std::sync::atomic::Ordering::Relaxed);
        assert_eq!(shadow_noul("test", serde_json::json!({}), "is it?", Some(true)), None);
    }

    #[test]
    fn mode_parses_and_defaults_to_off() {
        assert_eq!(JudgeMode::parse("shadow"), JudgeMode::Shadow);
        assert_eq!(JudgeMode::parse(" LIVE "), JudgeMode::Live);
        assert_eq!(JudgeMode::parse("anything else"), JudgeMode::Off);
        assert_eq!(JudgeMode::parse(""), JudgeMode::Off);
    }

    #[test]
    fn questions_serialise_in_the_wire_shape() {
        let q = choice("which?", &[("x", "the x one")]);
        let v = serde_json::to_value(&q).unwrap();
        assert_eq!(v["type"], "choice");
        assert_eq!(v["criteria"]["x"], "the x one");
        let n = serde_json::to_value(noul("yes?")).unwrap();
        assert_eq!(n["type"], "noul");
    }
}
