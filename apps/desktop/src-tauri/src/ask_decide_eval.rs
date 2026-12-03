//! Before and after for the decision step (ask_decide.rs): the same
//! questions answered by the old path (the written plan first) and the new
//! one (Jev deciding while the reads run), timed to first words, and
//! compared by a judge.
//!
//! Runs on a COPY of this build's database and a clone of its vector index
//! (the live files are never opened), through the hosted relay. Compile
//! with `JELLY_ENV=staging` so the copy and the relay are that build's:
//!
//!   cd apps/desktop/src-tauri && JELLY_ENV=staging JELLYSYNC_LIVE_TESTS=1 JELLY_DECIDE_EVAL=1 \
//!     JELLY_DECIDE_EVAL_OUT=/path/to/decide-eval.json \
//!     cargo test --lib ask_decide_eval -- --ignored --nocapture --test-threads=1
//!
//! Questions are written from templates filled with this person's own
//! people and meetings, read from the copy; none are kept in the code.
//! A meter stops the run before it passes `STOP_USD`. Old-path answers
//! already in the output file are reused, not asked again.
//!
//! `JELLY_DECIDE_EVAL_COMPARE=first-words` compares the first-words
//! changes instead (2026-11-26): "old" is Jev's path without them, "new"
//! with them. `JELLY_DECIDE_EVAL_ONLY=me1,pe1` asks only those questions;
//! `JELLY_DECIDE_EVAL_NOSTREAM=1` reads each round whole, so its real token
//! counts (cached ones too) are logged.
//! `JELLY_DECIDE_EVAL_ARMS=new` asks only the "new" arm, and
//! `JELLY_DECIDE_EVAL_STOP_USD` sets a lower cap for one run.

use std::collections::BTreeMap;
use std::time::Instant;

use crate::ask_decide::{self, Path};
use crate::storage::Storage;
use crate::vector_store::VectorStore;

/// The run stops before its spend passes this.
const STOP_USD: f64 = 0.90;

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
struct Asked {
    answer: String,
    evidence: String,
    first_words_ms: Option<u128>,
    total_ms: u128,
    /// Jev's read, handler and thinking (new path); the written plan's
    /// route (old path).
    decided: String,
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize, Default)]
struct Row {
    id: String,
    kind: String,
    question: String,
    before: Option<String>,
    old: Option<Asked>,
    new: Option<Asked>,
    /// The flagship sorting a typed chat waited on before, in ms, and its label.
    sort_ms: Option<u128>,
    sort_label: Option<String>,
    /// Whether Jev let a typed chat skip that sorting.
    jev_answers_in_words: Option<bool>,
    jev_ms: Option<u128>,
    plan_route: Option<String>,
    jev_read: Option<String>,
    verdict: Option<String>,
    old_ok: Option<bool>,
    new_ok: Option<bool>,
    why: Option<String>,
}

fn env(k: &str) -> Option<String> {
    std::env::var(k).ok().filter(|v| !v.trim().is_empty())
}

/// What this process has spent so far, priced from the ledger: each
/// purpose at its model's rates, every uncached input token as a cache
/// write (the dearer reading), so the meter overstates rather than hides.
fn spent(ledger: &Storage) -> f64 {
    crate::usage::flush(ledger);
    let mut usd = 0.0;
    for row in ledger.token_usage_since("0000-00-00") {
        let uncached = (row.input_tokens - row.cached_tokens).max(0) as f64;
        let cached = row.cached_tokens as f64;
        let out = row.output_tokens as f64;
        usd += if row.engine == "typesafe" {
            // Jev bills input only, at a small fraction of the flagship's.
            row.input_tokens as f64 / 1e6 * 0.10
        } else if row.purpose == "embedding" {
            row.input_tokens as f64 / 1e6 * 0.02
        } else {
            let model = if row.purpose == "decide_eval_judge" { crate::openai::MID_MODEL } else { crate::openai::model_for(&row.purpose) };
            let (ri, ro) = crate::openai::rates_for_model(model);
            uncached / 1e6 * crate::openai::cache_write_rate_for_model(model).max(ri) + cached / 1e6 * ri * 0.1 + out / 1e6 * ro
        };
    }
    usd
}

/// The questions, by kind, from templates and this person's own data.
fn questions(storage: &Storage) -> Vec<(String, String, String, Option<String>)> {
    let people: Vec<String> = {
        let conn = storage.conn_for_tests();
        let mut stmt = conn
            .prepare(
                "SELECT p.display_name FROM people p JOIN person_aliases a ON a.person_id = p.id \
                 WHERE p.kind = 'person' AND length(p.display_name) > 2 GROUP BY p.id ORDER BY count(*) DESC LIMIT 6",
            )
            .unwrap();
        stmt.query_map([], |r| r.get::<_, String>(0)).unwrap().filter_map(Result::ok).collect()
    };
    let meetings: Vec<String> = {
        let conn = storage.conn_for_tests();
        let mut stmt = conn
            .prepare("SELECT title FROM meeting_notes WHERE title IS NOT NULL AND length(title) > 3 AND summary IS NOT NULL ORDER BY started_at DESC LIMIT 2")
            .unwrap();
        stmt.query_map([], |r| r.get::<_, String>(0)).unwrap().filter_map(Result::ok).collect()
    };
    let p = |i: usize| people.get(i).or(people.first()).cloned().unwrap_or_else(|| "my manager".into());
    let m0 = meetings.first().map(|t| format!("What was decided in {t}?")).unwrap_or_else(|| "What was decided in my last meeting?".into());
    let q = |id: &str, kind: &str, text: String, before: Option<String>| (id.to_string(), kind.to_string(), text, before);
    vec![
        q("me1", "about me", "What have I been working on this week?".into(), None),
        q("me2", "about me", "What do you know about how I like to work?".into(), None),
        q("pe1", "a person", format!("Who is {}?", p(0)), None),
        q("pe2", "a person", format!("What did {} and I last talk about?", p(1)), None),
        q("wa1", "what's waiting", "What do I owe people right now?".into(), None),
        q("wa2", "what's waiting", "Who am I waiting on for something?".into(), None),
        q("mt1", "a meeting", m0, None),
        q("mt2", "a meeting", "Do I have any meetings coming up tomorrow?".into(), None),
        q("ml1", "a fact from mail", "What's the latest email I got?".into(), None),
        q("ml2", "a fact from mail", "Did anyone email me about a payment or an invoice?".into(), None),
        q("ht1", "a how-to in my style", format!("Write a two-line update to {} on where things stand, the way I usually write.", p(2)), None),
        q("ht2", "a how-to in my style", "How do I usually reply when someone asks to set up a call?".into(), None),
        q("fu1", "a follow-up", "What did they last ask me for?".into(), Some(format!("Who is {}?", p(3)))),
        q("fu2", "a follow-up", "Which of those matters most, and why?".into(), Some("What's on my plate this week?".into())),
        q("st1", "small talk", "hey jelly".into(), None),
        q("st2", "small talk", "thanks, that was helpful".into(), None),
    ]
}

/// The comparison this run makes: the written plan against Jev, or Jev
/// without the first-words changes against Jev with them.
fn comparing_first_words() -> bool {
    env("JELLY_DECIDE_EVAL_COMPARE").as_deref() == Some("first-words")
}

/// One arm of the comparison: "old" (false) or "new" (true).
fn ask_arm(storage: &Storage, vectors: &VectorStore, chat: &str, question: &str, new: bool) -> Asked {
    if comparing_first_words() {
        crate::commands::FIRST_WORDS_OFF.store(!new, std::sync::atomic::Ordering::SeqCst);
        let a = ask(storage, vectors, chat, question, Path::Jev);
        crate::commands::FIRST_WORDS_OFF.store(false, std::sync::atomic::Ordering::SeqCst);
        a
    } else {
        ask(storage, vectors, chat, question, if new { Path::Jev } else { Path::Plan })
    }
}

fn ask(storage: &Storage, vectors: &VectorStore, chat: &str, question: &str, path: Path) -> Asked {
    ask_decide::force(Some(path));
    *crate::ask_plan::LAST.lock().unwrap() = None;
    let started = Instant::now();
    let first = std::rc::Rc::new(std::cell::Cell::new(None::<u128>));
    let f = first.clone();
    let sink: std::rc::Rc<dyn Fn(&str)> = std::rc::Rc::new(move |so_far: &str| {
        if !so_far.trim().is_empty() && f.get().is_none() {
            f.set(Some(started.elapsed().as_millis()));
        }
    });
    crate::commands::LAST_PROMPT.with(|p| p.borrow_mut().clear());
    let res = if env("JELLY_DECIDE_EVAL_NOSTREAM").as_deref() == Some("1") {
        crate::commands::ask_jelly_core(storage, vectors, question, Some(chat.to_string()), crate::jobs::now_ms())
    } else {
        crate::openai::with_text_sink(sink, || crate::commands::ask_jelly_core(storage, vectors, question, Some(chat.to_string()), crate::jobs::now_ms()))
    };
    let prompt = crate::commands::LAST_PROMPT.with(|p| p.borrow().clone());
    let total_ms = started.elapsed().as_millis();
    let decided = match path {
        Path::Plan => crate::ask_plan::LAST.lock().unwrap().as_ref().map(|p| p.route.name().to_string()).unwrap_or_else(|| "no plan".into()),
        Path::Jev => match ask_decide::wait_for(chat, question, std::time::Duration::from_millis(1)) {
            Some(d) => format!("{} / {} / thinking {}", d.read_name(), d.handler_name(), d.effort().unwrap_or("none")),
            None => "no decision".into(),
        },
    };
    ask_decide::force(None);
    match res {
        Ok(r) => {
            // Everything the answer was written from: the whole prompt (who
            // the user is, their open loops, how they work, what was read),
            // then each lookup. CONTEXT alone, cut to 5,000 characters, left
            // the judge calling facts from the profile "invented" (2026-11-26:
            // both "about me" answers judged unacceptable for work the
            // profile names).
            let mut evidence = if prompt.is_empty() { r.prompt_context.clone() } else { prompt };
            for (call, out) in &r.tool_results {
                evidence.push_str(&format!("\n[looked up {call}]\n{out}"));
            }
            Asked { answer: r.answer, evidence: evidence.chars().take(EVIDENCE_CHARS).collect(), first_words_ms: first.get(), total_ms, decided }
        }
        Err(e) => Asked { answer: format!("(failed: {e})"), evidence: String::new(), first_words_ms: first.get(), total_ms, decided },
    }
}

/// What the judge reads of each answer's evidence.
const EVIDENCE_CHARS: usize = 60_000;

const JUDGE: &str = "You compare two answers a personal memory assistant gave to the same question from its user. Each answer was written from the EVIDENCE shown with it (what it read from the user's memory for that answer). Judge which answer serves the user better: correct and supported by its evidence, answers what was asked, complete enough, no invented names, dates or facts, plain and direct. Length alone is not better. When both are equally good or equally bad, say tie. Respond with one JSON object and nothing else: {\"better\": \"A\" | \"B\" | \"tie\", \"a_ok\": true | false, \"b_ok\": true | false, \"why\": \"one short sentence\"}. a_ok is whether answer A is acceptable on its own: it answers the question and invents nothing.";

fn judge(row: &Row) -> Option<(String, bool, bool, String)> {
    let (old, new) = (row.old.as_ref()?, row.new.as_ref()?);
    // Order by the question's id so neither path is always first.
    let swap = row.id.bytes().map(|b| b as u32).sum::<u32>() % 2 == 1;
    let (a, b) = if swap { (new, old) } else { (old, new) };
    let before = row.before.as_deref().map(|b| format!("THE QUESTION BEFORE IT IN THIS CHAT: {b}\n\n")).unwrap_or_default();
    let prompt = format!(
        "{before}QUESTION: {}\n\nEVIDENCE A:\n{}\n\nANSWER A:\n{}\n\nEVIDENCE B:\n{}\n\nANSWER B:\n{}",
        row.question,
        a.evidence.chars().take(EVIDENCE_CHARS).collect::<String>(),
        a.answer,
        b.evidence.chars().take(EVIDENCE_CHARS).collect::<String>(),
        b.answer
    );
    let raw = crate::openai::generate_json_with_model(JUDGE, &prompt, "decide_eval_judge", crate::openai::MID_MODEL).ok()?;
    let v: serde_json::Value = serde_json::from_str(raw.trim()).ok()?;
    let better = v["better"].as_str()?.to_string();
    let (a_ok, b_ok) = (v["a_ok"].as_bool()?, v["b_ok"].as_bool()?);
    let why = v["why"].as_str().unwrap_or("").to_string();
    // Back to old/new.
    let verdict = match (better.as_str(), swap) {
        ("tie", _) => "tie",
        ("A", false) | ("B", true) => "old",
        _ => "new",
    };
    let (old_ok, new_ok) = if swap { (b_ok, a_ok) } else { (a_ok, b_ok) };
    Some((verdict.to_string(), old_ok, new_ok, why))
}

fn median(mut v: Vec<u128>) -> Option<u128> {
    if v.is_empty() {
        return None;
    }
    v.sort();
    Some(v[v.len() / 2])
}

fn print_table(rows: &[Row]) {
    let mut kinds: Vec<String> = Vec::new();
    for r in rows {
        if !kinds.contains(&r.kind) {
            kinds.push(r.kind.clone());
        }
    }
    eprintln!("\n[decide-eval] kind | first words old -> new (ms, median) | typed chat old -> new | new won / tie / old won | acceptable old, new");
    let line = |label: &str, rs: Vec<&Row>| {
        let fw = |f: &dyn Fn(&Row) -> Option<&Asked>| median(rs.iter().filter_map(|r| f(r).and_then(|a| a.first_words_ms.or(Some(a.total_ms)))).collect());
        let (o, n) = (fw(&|r: &Row| r.old.as_ref()), fw(&|r: &Row| r.new.as_ref()));
        // A typed chat showed nothing until the sorting finished as well.
        let chat_old = median(rs.iter().filter_map(|r| Some(r.old.as_ref()?.first_words_ms.unwrap_or(r.old.as_ref()?.total_ms).max(r.sort_ms.unwrap_or(0)))).collect());
        let chat_new = median(
            rs.iter()
                .filter_map(|r| {
                    let n = r.new.as_ref()?;
                    let words = n.first_words_ms.unwrap_or(n.total_ms);
                    Some(if r.jev_answers_in_words == Some(true) { words } else { words.max(r.sort_ms.unwrap_or(0)) })
                })
                .collect(),
        );
        let count = |v: &str| rs.iter().filter(|r| r.verdict.as_deref() == Some(v)).count();
        let ok = |f: &dyn Fn(&Row) -> Option<bool>| rs.iter().filter(|r| f(r) == Some(true)).count();
        eprintln!(
            "[decide-eval] {label:<22} | {:>6?} -> {:>6?} | {:>6?} -> {:>6?} | {} / {} / {} | {}/{}, {}/{}",
            o,
            n,
            chat_old,
            chat_new,
            count("new"),
            count("tie"),
            count("old"),
            ok(&|r: &Row| r.old_ok),
            rs.len(),
            ok(&|r: &Row| r.new_ok),
            rs.len()
        );
    };
    for k in &kinds {
        line(k, rows.iter().filter(|r| &r.kind == k).collect());
    }
    line("ALL", rows.iter().collect());
    let agree = rows.iter().filter(|r| r.plan_route.is_some() && r.jev_read.is_some()).filter(|r| {
        let plan = r.plan_route.as_deref().unwrap_or("");
        let jev = r.jev_read.as_deref().unwrap_or("");
        (plan == "direct") == (jev == "conversation")
    });
    eprintln!("[decide-eval] Jev and the written plan agree on reading memory or not: {} of {}", agree.count(), rows.iter().filter(|r| r.plan_route.is_some() && r.jev_read.is_some()).count());
    let jev_ms = median(rows.iter().filter_map(|r| r.jev_ms).collect());
    let sort_ms = median(rows.iter().filter_map(|r| r.sort_ms).collect());
    eprintln!("[decide-eval] Jev decision median {jev_ms:?} ms; flagship sorting median {sort_ms:?} ms");
}

#[test]
#[ignore]
fn ask_decide_eval() {
    if env("JELLY_DECIDE_EVAL").as_deref() != Some("1") {
        eprintln!("skipping: set JELLY_DECIDE_EVAL=1 (and see the command at the top of ask_decide_eval.rs)");
        return;
    }
    assert_eq!(crate::storage::build_env(), Some("staging"), "compile with JELLY_ENV=staging: the copy and the relay must be staging's");
    // Never mint a key: the run stops when this account's is not there.
    assert!(crate::keychain::db_key_present(), "this account's database key is not in the Keychain; stopping");
    assert!(crate::openai::prime_key_from_settings_for_tests(), "no hosted session (set JELLYSYNC_LIVE_TESTS=1)");
    assert!(crate::backend::session_token().is_some(), "the run goes through the hosted relay only");
    let storage = Storage::open_copy_for_tests().expect("a copy of the database");
    // The vector index, cloned (copy-on-write) so the live one is never
    // opened; an old LanceDB folder not yet moved in comes too, and is
    // moved in on the clone.
    let live = crate::app_paths::vectors_file();
    let clone = std::env::temp_dir().join("jelly_decide_eval_vectors");
    let _ = std::fs::remove_dir_all(&clone);
    std::fs::create_dir_all(&clone).expect("a folder for the clone");
    let names = [crate::vector_store::FILE_NAME.to_string(), format!("{}-wal", crate::vector_store::FILE_NAME), crate::vector_store::LEGACY_DIR.to_string()];
    for name in names {
        let from = live.with_file_name(&name);
        if from.exists() {
            let ok = std::process::Command::new("cp").arg("-cR").arg(&from).arg(clone.join(&name)).status().map(|s| s.success()).unwrap_or(false);
            assert!(ok, "could not clone the vector index");
        }
    }
    let key = crate::keychain::get_or_create_db_key();
    let vectors = crate::rt::block_on(VectorStore::open_in(&clone, crate::openai::EMBED_DIMENSION, &key));

    let out_path = env("JELLY_DECIDE_EVAL_OUT").unwrap_or_else(|| std::env::temp_dir().join("jelly-decide-eval.json").to_string_lossy().to_string());
    let earlier: BTreeMap<String, Row> = std::fs::read_to_string(&out_path)
        .ok()
        .and_then(|t| serde_json::from_str::<Vec<Row>>(&t).ok())
        .map(|v| v.into_iter().map(|r| (r.id.clone(), r)).collect())
        .unwrap_or_default();
    let ledger = Storage::in_memory_for_tests();
    let save = |rows: &[Row]| {
        let _ = std::fs::write(&out_path, serde_json::to_string_pretty(rows).unwrap());
    };

    // A rerun's own cap, never above the default, for what earlier runs spent.
    let stop_usd = env("JELLY_DECIDE_EVAL_STOP_USD").and_then(|v| v.parse::<f64>().ok()).map_or(STOP_USD, |v| v.min(STOP_USD));
    let only: Option<Vec<String>> = env("JELLY_DECIDE_EVAL_ONLY").map(|v| v.split(',').map(|s| s.trim().to_string()).collect());
    // The Keychain is read once before any clock starts: a new test build
    // waits on the Mac's permission for it, which once put 70 s into the
    // first question's "plan" (2026-11-26).
    let _ = crate::google_auth::connected();
    // Only the "new" arm, to time it against an earlier run's "old" one at
    // half the cost; nothing is judged.
    let new_only = env("JELLY_DECIDE_EVAL_ARMS").as_deref() == Some("new");
    let qs: Vec<_> = questions(&storage).into_iter().filter(|q| only.as_ref().map_or(true, |o| o.contains(&q.0))).collect();
    let mut rows: Vec<Row> = Vec::new();
    let mut stopped = None;
    for (i, (id, kind, question, before)) in qs.iter().enumerate() {
        let usd = spent(&ledger);
        // After the first question, a projection: stop before a run that
        // would pass the cap, not in the middle of it.
        if i >= 1 {
            let projected = usd / i as f64 * qs.len() as f64;
            eprintln!("[decide-eval] spent ${usd:.3} after {i} question(s); projected ${projected:.2} for {}", qs.len());
            if projected > stop_usd && i == 1 {
                stopped = Some(format!("projected ${projected:.2} for the whole set, over the cap; stopped after one question"));
                break;
            }
        }
        // Stopped before a question that would likely pass the cap, not after.
        let next = if i >= 1 { usd / i as f64 } else { 0.0 };
        if usd + next > stop_usd {
            stopped = Some(format!("spent ${usd:.3}; stopped before question {}", i + 1));
            break;
        }
        let mut row = earlier.get(id).cloned().filter(|r| r.question == *question).unwrap_or_default();
        row.id = id.clone();
        row.kind = kind.clone();
        row.question = question.clone();
        row.before = before.clone();
        // Two chats, one per path, holding the same exchange before it.
        let now = crate::jobs::now_ms();
        let (chat_old, chat_new) = (storage.open_session("Smart Jelly", "chat", now), storage.open_session("Smart Jelly", "chat", now));
        if let Some(b) = before.as_ref().filter(|_| !new_only) {
            let first = ask_arm(&storage, &vectors, &chat_old, b, false);
            storage.insert_session_turn(&chat_new, "user", b);
            storage.insert_session_turn(&chat_new, "jelly", &first.answer);
        }
        // Alternate which path goes first, so neither always finds the
        // other's prompt and embedding already cached.
        let old_first = i % 2 == 0;
        for turn in 0..2 {
            let run_old = (turn == 0) == old_first;
            if run_old && new_only {
                continue;
            }
            if run_old {
                if row.old.is_none() || before.is_some() {
                    row.old = Some(ask_arm(&storage, &vectors, &chat_old, question, false));
                }
                row.plan_route = row.old.as_ref().map(|a| a.decided.clone());
            } else {
                row.new = Some(ask_arm(&storage, &vectors, &chat_new, question, true));
                row.jev_read = row.new.as_ref().map(|a| a.decided.split(" / ").next().unwrap_or("").to_string());
            }
        }
        if let Some(d) = ask_decide::wait_for(&chat_new, question, std::time::Duration::from_millis(1)) {
            row.jev_answers_in_words = Some(d.answers_in_words());
            row.jev_ms = Some(d.ms);
        }
        // The sorting a typed chat waited on before.
        if row.sort_ms.is_none() && !comparing_first_words() {
            let t = Instant::now();
            let label = crate::deliberation::classify_intent(question, None).map(|i| i.intent).unwrap_or_else(|e| format!("failed: {}", e.0));
            row.sort_ms = Some(t.elapsed().as_millis());
            row.sort_label = Some(label);
        }
        if let Some((verdict, old_ok, new_ok, why)) = judge(&row) {
            row.verdict = Some(verdict);
            row.old_ok = Some(old_ok);
            row.new_ok = Some(new_ok);
            row.why = Some(why);
        }
        eprintln!(
            "[decide-eval] {id} {kind}: old {:?} ms ({}), new {:?} ms ({}), verdict {:?}",
            row.old.as_ref().and_then(|a| a.first_words_ms),
            row.old.as_ref().map(|a| a.decided.as_str()).unwrap_or(""),
            row.new.as_ref().and_then(|a| a.first_words_ms),
            row.new.as_ref().map(|a| a.decided.as_str()).unwrap_or(""),
            row.verdict
        );
        rows.push(row);
        save(&rows);
    }
    print_table(&rows);
    let usd = spent(&ledger);
    eprintln!("[decide-eval] spent ${usd:.3} (meter, priced high); results in {out_path}");
    if let Some(why) = stopped {
        eprintln!("[decide-eval] STOPPED: {why}");
    }
    let _ = std::fs::remove_dir_all(&clone);
}
