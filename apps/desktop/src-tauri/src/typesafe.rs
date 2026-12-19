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
//! Jev is proxy-only, by construction: there is no direct URL to it and
//! nothing new joins the egress allowlist. When the relay does not think
//! for the person (the open build, or their own AI chosen), the same
//! questions go to their own AI in one short request that answers in
//! numbers (`judge_own`), so what Jev decides for the main app is decided
//! for them too (owner, 2026-12-13: "they should be able to do all the
//! things they can do with main app"). With neither, `Err`, and callers
//! fall back to what they did before.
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
    if own_can_judge() {
        return judge_own(state, questions, purpose);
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

// ---- on the person's own AI ------------------------------------------------

/// The purpose a judgement on their own AI is asked under: the smallest
/// model, and one the person waits for (`own_engine::tier_for`, `waited_for`).
pub const OWN_PURPOSE: &str = "judge";

const OWN_SYSTEM: &str = crate::named_prompt!("typesafe.own_system", "You answer closed questions about STATE for a person's assistant, each on its own, reading STATE literally. Answer only in numbers. A yes/no question: the probability from 0 to 1 that the answer is yes. A choice: a probability from 0 to 1 for every option, adding up to 1. A level: the number of the level that fits best, which may fall between two levels. Give every question id. JSON only, one key per id, for example: {\"q1\": 0.8, \"q2\": {\"a\": 0.7, \"b\": 0.3}, \"q3\": 1}");

/// Whether the person's own AI answers the judgements: the relay does not
/// think for them, and something of theirs can.
pub fn own_can_judge() -> bool {
    !crate::backend::relay_thinks() && crate::openai::is_available()
}

/// The questions as their own AI reads them: STATE, then each question by
/// its id, with its options or levels. Short, so the answer comes fast.
pub fn own_prompt(state: &serde_json::Value, questions: &BTreeMap<String, Question>) -> String {
    let mut out = format!("STATE:\n{state}\n\nQUESTIONS:\n");
    for (id, q) in questions {
        match q {
            Question::Noul { instructions } => out.push_str(&format!("- {id} (yes/no): {instructions}\n")),
            Question::Choice { instructions, criteria } => {
                let options = criteria.iter().map(|(k, v)| format!("{k}: {v}")).collect::<Vec<_>>().join(" | ");
                out.push_str(&format!("- {id} (choice): {instructions} Options: {options}\n"));
            }
            Question::Score { instructions, criteria } => {
                let levels = criteria.iter().enumerate().map(|(i, v)| format!("{i}: {v}")).collect::<Vec<_>>().join(" | ");
                out.push_str(&format!("- {id} (level 0 to {}): {instructions} Levels: {levels}\n", criteria.len().saturating_sub(1)));
            }
        }
    }
    out
}

fn number(v: &serde_json::Value) -> Option<f64> {
    let n = match v {
        serde_json::Value::Number(n) => n.as_f64(),
        serde_json::Value::Bool(b) => Some(if *b { 1.0 } else { 0.0 }),
        serde_json::Value::String(s) => s.trim().trim_end_matches('%').trim().parse::<f64>().ok().map(|n| if s.contains('%') { n / 100.0 } else { n }),
        _ => None,
    };
    n.filter(|n| n.is_finite())
}

/// Their AI's numbers as the answers Jev gives, held to the same checks.
/// A yes/no left out is a no; a choice or a level left out is no answer.
pub fn read_own(raw: &str, questions: &BTreeMap<String, Question>) -> Result<BTreeMap<String, Answer>, DeliberationError> {
    let bad = |why: String| DeliberationError(format!("their AI's judgement is unusable: {why}"));
    let json = crate::own_engine::first_json(raw).ok_or_else(|| bad("no JSON".into()))?;
    let v: serde_json::Value = serde_json::from_str(&json).map_err(|e| bad(e.to_string()))?;
    let mut out = BTreeMap::new();
    for (id, q) in questions {
        let given = v.get(id);
        let a = match q {
            Question::Noul { .. } => Answer::Noul { noul: given.and_then(number).unwrap_or(0.0).clamp(0.0, 1.0) },
            Question::Choice { criteria, .. } => {
                let mut probabilities: BTreeMap<String, f64> = criteria.keys().map(|k| (k.clone(), 0.0)).collect();
                match given {
                    Some(serde_json::Value::Object(m)) => {
                        for (k, p) in m {
                            if let (Some(slot), Some(p)) = (probabilities.get_mut(k), number(p)) {
                                // Weights as given (70 and 30 too); made to add up to 1 below.
                                *slot = p.max(0.0);
                            }
                        }
                    }
                    // One option named: that one.
                    Some(serde_json::Value::String(k)) if probabilities.contains_key(k.trim()) => {
                        probabilities.insert(k.trim().to_string(), 1.0);
                    }
                    _ => return Err(bad(format!("no answer for {id:?}"))),
                }
                let sum: f64 = probabilities.values().sum();
                if sum <= 0.0 {
                    return Err(bad(format!("no option chosen for {id:?}")));
                }
                probabilities.values_mut().for_each(|p| *p /= sum);
                let (choice, confidence) = probabilities.iter().fold((String::new(), -1.0), |best, (k, p)| if *p > best.1 { (k.clone(), *p) } else { best });
                Answer::Choice { choice, probabilities, confidence }
            }
            Question::Score { criteria, .. } => {
                let top = criteria.len().saturating_sub(1) as f64;
                let score = given.and_then(number).ok_or_else(|| bad(format!("no level for {id:?}")))?.clamp(0.0, top);
                // How near a level it falls: their AI gives no spread.
                Answer::Score { score, probabilities: BTreeMap::new(), confidence: 1.0 - (score - score.round()).abs() }
            }
        };
        validate(id, q, &a)?;
        out.insert(id.clone(), a);
    }
    Ok(out)
}

/// The judgements on the person's own AI: one request, numbers back.
/// Blocking; nothing is held while it runs.
fn judge_own(state: &serde_json::Value, questions: &BTreeMap<String, Question>, purpose: &'static str) -> Result<BTreeMap<String, Answer>, DeliberationError> {
    let started = std::time::Instant::now();
    let raw = crate::openai::generate_json(OWN_SYSTEM, &own_prompt(state, questions), OWN_PURPOSE)?;
    let out = read_own(&raw, questions);
    println!("[judge] {purpose} on their own AI in {} ms{}", started.elapsed().as_millis(), if out.is_ok() { "" } else { ", unusable" });
    out
}

/// Every named prompt in this file, for the registry test.
#[cfg(test)]
pub(crate) fn named_prompts() -> Vec<String> {
    vec![OWN_SYSTEM.to_string()]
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

    /// The person's own AI answers the same questions in numbers, held to
    /// Jev's checks (owner, 2026-12-13).
    #[test]
    fn their_own_ai_answers_the_same_questions_in_numbers() {
        let mut qs = BTreeMap::new();
        qs.insert("kind".to_string(), choice("Which?", &[("a", "the first"), ("b", "the second")]));
        qs.insert("yes".to_string(), noul("Is it?"));
        qs.insert("level".to_string(), score("How much?", &["none", "some", "lots"]));
        let p = own_prompt(&serde_json::json!({ "question": "hi" }), &qs);
        assert!(p.starts_with("STATE:\n{\"question\":\"hi\"}") && p.contains("- kind (choice): Which? Options: a: the first | b: the second") && p.contains("- yes (yes/no): Is it?") && p.contains("- level (level 0 to 2): How much? Levels: 0: none | 1: some | 2: lots"), "{p}");
        let a = read_own("Here you go: {\"kind\": {\"a\": 2, \"b\": 6}, \"yes\": \"80%\", \"level\": 1.4}", &qs).unwrap();
        match &a["kind"] {
            Answer::Choice { choice, probabilities, confidence } => assert!(choice == "b" && (probabilities["b"] - 0.75).abs() < 1e-9 && (confidence - 0.75).abs() < 1e-9, "normalised"),
            other => panic!("{other:?}"),
        }
        assert!(matches!(a["yes"], Answer::Noul { noul } if (noul - 0.8).abs() < 1e-9));
        assert!(matches!(a["level"], Answer::Score { score, .. } if (score - 1.4).abs() < 1e-9));
        // A yes/no left out is a no; one option named is that one; a level past the top is the top.
        let a = read_own("{\"kind\": \"a\", \"level\": 9}", &qs).unwrap();
        assert!(matches!(a["yes"], Answer::Noul { noul } if noul == 0.0));
        assert!(matches!(&a["kind"], Answer::Choice { choice, .. } if choice == "a"));
        assert!(matches!(a["level"], Answer::Score { score, .. } if score == 2.0));
        // A choice or a level left out, or no JSON at all, is no answer.
        assert!(read_own("{\"yes\": 1, \"level\": 1}", &qs).is_err());
        assert!(read_own("{\"yes\": 1, \"kind\": {\"a\": 0, \"b\": 0}, \"level\": 1}", &qs).is_err());
        assert!(read_own("{\"kind\": \"a\", \"yes\": 1}", &qs).is_err());
        assert!(read_own("I think it is a", &qs).is_err());
        let text = OWN_SYSTEM.to_string() + &p;
        assert!(!text.contains('\u{2014}') && !text.contains('\u{2013}'));
    }

    /// Ask Jelly's decision reads their AI's answers as it reads Jev's.
    #[test]
    fn ask_jellys_decision_reads_their_own_ais_answers() {
        let qs = crate::ask_decide::questions(false);
        let raw = r#"{"reads": {"conversation": 0.05, "memory": 0.9, "web": 0.03, "memory_web": 0.02}, "follow_on": 0.1, "acts": 0.05, "thinking": 0.3, "handler": {"answer": 0.9, "tasks": 0.05, "messages": 0.02, "action": 0.01, "task_detail": 0.01, "noise": 0.01}}"#;
        let d = crate::ask_decide::read(&read_own(raw, &qs).unwrap(), false, 1).unwrap();
        assert!(d.reads_memory() && !d.needs_plan() && d.answers_in_words());
        assert_eq!(d.read_name(), "memory");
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
