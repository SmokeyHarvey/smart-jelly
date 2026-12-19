//! Research before a meeting, done the way a person would do it: look
//! for the answers to what is not yet known, and use the reader's own
//! context and the meeting's people and project to judge relevance.
//!
//! Until now the prep gathered a fixed set of material once (the booking,
//! chats that name the person, one cached web search per name, the reader's
//! own context) and asked a model to write from it. Nothing looked for
//! what was missing, and "relevance" was the reader's context set beside
//! theirs. Here the model plans what it needs to know about THIS meeting,
//! investigates with tools until each question is answered or it has
//! looked everywhere (the reader's memory and the public web), keeps every
//! fact with its source, and keeps from the reader's own work only what it
//! can say concretely would come up with these people for this purpose.
//! What it still cannot find is all the prep asks the reader.
//!
//! The result is kept per meeting (`person_research` under "meeting:<id>")
//! and fed to the brief and the prep; `keep_relevant` then judges each
//! predicted point against it.

use crate::storage::{Storage, Task};
use crate::vector_store::VectorStore;

/// A meeting's research is kept until something new about its people
/// arrives (`has_news`), and at most this long.
const MAX_AGE_MS: i64 = 3 * 86_400_000;
/// News re-researches a meeting at most this often: reading their site or
/// their mail for an hour must not re-run the research every few minutes.
const MIN_REFRESH_MS: i64 = 2 * 3_600_000;
/// How far ahead meetings are researched: from when they are booked,
/// not only the day before.
const AHEAD_MS: i64 = 7 * 86_400_000;
const KEY_PREFIX: &str = "meeting3:";
/// Tool rounds luna may spend on one assignment from sol.
const ROUNDS: usize = 6;
/// Times sol may send luna back for what is still missing. A safety
/// ceiling: sol stops sooner when its plan is answered.
const PASSES: usize = 4;
/// Wall-clock ceiling for one meeting's research.
const BUDGET_SECS: u64 = 300;

/// The memory tools the research may use (`memory_tools.rs`), besides its
/// own two (the thread a meeting came from, and the web).
const MEMORY_TOOLS: &[&str] = &["search_memory", "lookup_person", "related_memories", "open_loops", "mail", "calendar", "contacts", "recent_activity"];

const SYSTEM: &str = crate::named_prompt!("prep_research.system", "You prepare the user for one meeting by finding things out, never by guessing. You have tools for the user's own memory (everything Smart Jelly read: mail, chats, screens, meetings, notes, people) and for the public web.\nStep 1, plan. Decide what the user needs to know for THIS meeting: exactly who each person is (name, role, company; when the booking says 'the founder' or names only a team or company, find the person's name), what their company does and anything notable lately, why this meeting exists (who asked for it, when, what they wrote, what they want), the history between them and the user, anything still open between them, and what the user wants from it.\nStep 2, investigate. Answer each question with the tools. Search memory with several phrasings (the meeting title, the company, each name, their email domain), read the thread the meeting came from, look people up, and search the web (the person together with the company, the company's own site, their LinkedIn, accelerator, startup database or press pages). When a search finds nothing, try other words and other places before giving up. Keep going until each question is answered or you have looked everywhere it could be.\nWho the call is with: the person who wrote to the user about this meeting, sent the booking link, or signed with the role the title names (\"Chat with the Founder\" and an email signed \"Mara, Founder\") IS the person the user is meeting. Do not call that unknown, and never list the user themselves.\nUnknowns: only what you searched for in memory and on the web and did not find. Never list as unknown what any source answered.\nStep 3, relevance. Reason about what matters for a meeting with these people for this purpose. From the user's own work, keep only what the evidence shows would come up, each with that reason. A point about the user's own work stays only when (a) the evidence shows the other side raised it or that this meeting's purpose is about it, or (b) you can tie what their product actually does (from a source) to one specific feature or need in the user's work (from memory) that it would directly serve, naming that feature and why. Reason it through: list the user's features or needs their product could touch, and keep only the one or two it serves most directly (for a company that sells a payments service, the checkout in the user's own app is direct; the user's blog, a hiring plan or their pitch are not). Never a link to fundraising, the pitch or generic buzzwords. Never add the user's unrelated projects, fundraising, pitch or other products when nothing about this meeting links them.\nAnswer with JSON only: {\"people\": [{\"name\": \"...\", \"email\": null or \"...\", \"role\": \"...\", \"company\": \"...\", \"source\": \"...\"}], \"company\": {\"name\": \"...\", \"what_it_does\": \"...\", \"notable\": [\"...\"], \"sources\": [\"...\"]}, \"purpose\": {\"why\": \"...\", \"who_asked\": \"...\", \"what_they_want\": \"...\", \"sources\": [\"...\"]}, \"history\": [{\"when\": \"...\", \"where\": \"...\", \"what\": \"...\", \"source\": \"...\"}], \"relevant_to_user\": [{\"point\": \"...\", \"why\": \"...\", \"source\": \"...\"}], \"unknowns\": [\"a question you could not answer after searching\"], \"looked_up\": [\"one short line per lookup you made\"]}. Every fact carries its source: a web address, or 'memory: <app, date, a few words>'. Report only what a source says; write 'unknown' rather than guess.");

/// The flagship's pass over what the search loop gathered: the same rules,
/// no tools, so it reasons (thinking on).
const FINAL_SYSTEM: &str = crate::named_prompt!("prep_research.final_system", "You are given everything a search of the user's memory and the public web found for one meeting (KNOWN, EVIDENCE with each lookup and its result) and THE RESEARCHER'S NOTES. Write the final research from the evidence alone (Step 1 and Step 2 below were done for you; apply the rest exactly). JELLY'S EARLIER NOTES, when given, are not evidence: they are Jelly's own past conclusions and may be wrong or out of date. State a fact from them only when KNOWN or a lookup in EVIDENCE confirms it; where they disagree, the evidence wins. What happened at earlier meetings may be kept as history, with its date. Say what is new since the notes. The rules:\n");

/// Sol's plan: what must be known for this meeting, and where to look.
const PLAN_SYSTEM: &str = crate::named_prompt!("prep_research.plan_system", "You direct the research for one meeting the user has. You do not search yourself: a researcher with tools for the user's memory (mail, chats, screens, meetings, notes, people) and the public web will carry out your plan. Think about what the user needs to walk in fully prepared for THIS meeting: exactly who each person is (when the booking says 'the founder' or names only a team, who that person is by name), what their company does and anything notable lately, why the meeting exists (who asked, when, what they wrote and want), the history between them and the user, anything still open between them, and which of the user's own work their product or purpose would directly touch. When JELLY'S EARLIER NOTES are given, they are Jelly's own past conclusions, not evidence: use them to know who and what to look for, make the first question a quick check, in the user's memory or on the web, of the facts in them this meeting depends on (who each person is, their role, their company), then ask what may have changed or is new since then (new messages, news, what they want now) and what they left unknown. Write the questions in priority order, each with where the answer is likely to be and the searches to try (concrete: memory phrasings, the thread title, names, email domains, web queries, the company's own site). Respond with JSON only: {\"questions\": [{\"id\": \"q1\", \"question\": \"...\", \"look\": [\"memory: ...\", \"thread: ...\", \"web: ...\"]}]}.");

/// Sol's review of what luna found so far.
const REVIEW_SYSTEM: &str = crate::named_prompt!("prep_research.review_system", "You direct the research for one meeting. Given YOUR PLAN and the EVIDENCE the researcher gathered so far (every lookup with its result), decide for each question whether the evidence answers it. For each that is not answered or only weakly answered, give the next concrete searches to try that have NOT been tried yet (other phrasings, other places, the web). A question counts as answered when a source settles it; the person who sent the booking link or signed with the title's role IS who the call is with. Keep to the plan's questions: never add new ones. Stop (done true) when every question is answered or no untried search is left. Also return KNOWN: the facts found so far, short lines, each with its source, merging what was KNOWN before with the new evidence; and KEEP: the numbers of the NEW lookups (each is headed [n]) whose results hold a fact the final research will use, so the writer reads those in full and not the rest. Respond with JSON only: {\"known\": \"...\", \"keep\": [3, 7], \"answered\": [\"q1\"], \"open\": [{\"id\": \"q2\", \"question\": \"...\", \"look\": [\"...\"]}], \"done\": false}.");

/// Luna's assignment: carry out these searches and report what it found.
const SEARCH_SYSTEM: &str = crate::named_prompt!("prep_research.search_system", "You are a researcher. Carry out the searches you are given for one meeting, using the tools: search memory with each phrasing, read the thread, look people up, search the web. When a search finds nothing, try the variations you are given and one or two of your own. Do not judge relevance and do not write a summary for the user; at the end, list plainly what you found for each question, with where it came from.");

const WEB_INSTRUCTIONS: &str = crate::named_prompt!("prep_research.web_instructions", "Search the public web for what is asked and report what the pages say, in short lines, each with the page it came from. Prefer the company's own site, LinkedIn, accelerator and startup database pages, and recent press. Say plainly when nothing matches; never guess.");

const RELEVANCE_SYSTEM: &str = crate::named_prompt!("prep_research.relevance_system", "You check a meeting preparation point by point. Given what research found about the meeting (who, their company, why the meeting exists, what they want, the history) and a numbered list of POINTS (from 0), keep a point only when you can say concretely why it would come up in THIS meeting with THESE people for THIS purpose. A point about the user's own work stays only when (a) the research shows the other side raised it or that this meeting's purpose is about it, or (b) you can tie what their product actually does (from the research) to one specific feature or need in the user's work (from memory) that it would directly serve, naming that feature and why. Reason it through: list the user's features or needs their product could touch, and keep only the one or two it serves most directly (for a company that sells a payments service, the checkout in the user's own app is direct; the user's blog, a hiring plan or their pitch are not). Never a link to fundraising, the pitch or generic buzzwords. Drop points about the user's unrelated work, fundraising, pitch or other products when nothing about this meeting links them, and drop generic points. Decide by meaning, not by shared words. Respond with JSON only: {\"keep\": [indexes], \"dropped\": [{\"index\": n, \"why\": \"...\"}]}.");

/// What the research found, as the brief and the prep read it.
pub struct MeetingResearch {
    /// The research as text, every fact with its source.
    pub text: String,
    /// The people it identified: name and email when found.
    pub people: Vec<(String, Option<String>)>,
    /// What it could not find after searching: all the prep asks the reader.
    pub unknowns: Vec<String>,
}

fn key_for(task: &Task) -> String {
    // v2 (2026-10-22): luna searches, the flagship decides; research kept
    // under the first version is redone.
    format!("{KEY_PREFIX}{}", task.id)
}

/// Whether research kept for a meeting still stands: young enough, and
/// nothing new about its people or company has arrived since (a mail, a
/// chat, a page that names them).
pub fn kept_research(storage: &Storage, task: &Task, now: i64) -> Option<(serde_json::Value, i64, bool)> {
    let kept = storage.person_research(&key_for(task))?;
    let v: serde_json::Value = serde_json::from_str(&kept.summary).ok()?;
    let age = now - kept.researched_at;
    let stands = age < MAX_AGE_MS && (age < MIN_REFRESH_MS || !has_news(storage, &v, kept.researched_at, now));
    Some((v, kept.researched_at, stands))
}

/// Something about the research's people or company arrived after `since`.
fn has_news(storage: &Storage, v: &serde_json::Value, since: i64, now: i64) -> bool {
    let mut names: Vec<String> = v["people"].as_array().into_iter().flatten().filter_map(|p| p["name"].as_str().map(str::to_string)).collect();
    if let Some(c) = v.pointer("/company/name").and_then(|c| c.as_str()) {
        names.push(c.to_string());
    }
    names
        .iter()
        .map(|n| n.trim())
        .filter(|n| n.chars().count() >= 3 && !n.eq_ignore_ascii_case("unknown"))
        .any(|n| !storage.search_events_between(n, since, now, 1).is_empty())
}

/// The latest research for an EARLIER meeting with the same people or
/// company, for a repeat meeting to start from: only what changed since is
/// looked up again.
fn earlier_research(storage: &Storage, task: &Task) -> Option<(serde_json::Value, i64)> {
    let mine = key_for(task);
    let about = format!("{} {}", task.description, task.contact.clone().unwrap_or_default()).to_lowercase();
    storage.research_with_prefix(KEY_PREFIX, 40).into_iter().filter(|(k, _, _)| *k != mine).find_map(|(_, summary, at)| {
        let v: serde_json::Value = serde_json::from_str(&summary).ok()?;
        let person = v["people"].as_array().into_iter().flatten().filter_map(|p| p["name"].as_str()).any(|n| n.len() >= 3 && about.contains(&n.to_lowercase()));
        let company = v.pointer("/company/name").and_then(|c| c.as_str()).is_some_and(|c| c.len() >= 3 && about.contains(&c.to_lowercase()));
        (person || company).then_some((v, at))
    })
}

/// The meeting's research: kept while it stands (`kept_research`), else
/// done now (a minute or two: sol's plan, luna's searches, sol's review
/// and final pass). A repeat meeting, or a meeting whose research went
/// stale, starts from what was known. `None` when it could not run.
pub fn research(storage: &Storage, vectors: &VectorStore, task: &Task, now: i64) -> Option<MeetingResearch> {
    let kept = kept_research(storage, task, now);
    if let Some((v, _, true)) = &kept {
        return Some(from_json(v));
    }
    // What was known: this meeting's own research, gone stale or with news
    // since, else an earlier meeting's with the same people.
    let previous = kept.map(|(v, at, _)| (v, at)).or_else(|| earlier_research(storage, task));
    let started = std::time::Instant::now();
    let mut prompt = material(storage, task);
    if let Some((v, at)) = &previous {
        prompt.push_str(&format!(
            "\nJELLY'S EARLIER NOTES ({}, written by Jelly for an earlier meeting; not evidence, and possibly wrong or out of date):\n{}\n",
            date(*at),
            from_json(v).text.chars().take(5_000).collect::<String>()
        ));
    }
    let tools = tool_schemas();
    let dashes = crate::deliberation::NO_DASHES;
    // Every lookup and what it returned: sol reads it to review and to write.
    let evidence: std::cell::RefCell<Vec<String>> = std::cell::RefCell::new(Vec::new());
    let handler = |name: &str, args: &serde_json::Value| -> String {
        let out = handle(storage, vectors, task, name, args, now);
        let n = evidence.borrow().len() + 1;
        evidence.borrow_mut().push(format!("### [{n}] {name} {args}\n{}", out.chars().take(6_000).collect::<String>()));
        out
    };
    // 1. Sol plans what must be known and where to look.
    let plan = match crate::openai::generate_json(&format!("{PLAN_SYSTEM}\n\n{dashes}"), &prompt, "prep_research_plan") {
        Ok(p) => p,
        Err(e) => {
            println!("[prep-research] {:?}: the plan failed: {}", short(task), e.0);
            return None;
        }
    };
    let questions = serde_json::from_str::<serde_json::Value>(&plan).ok().and_then(|v| v["questions"].as_array().map(|a| a.len())).unwrap_or(0);
    // 2. Luna searches; sol reviews and sends it back for what is missing.
    let mut assignment = plan.clone();
    let mut passes = 0;
    let mut drafts: Vec<String> = Vec::new();
    // What the reviews established so far, and how much evidence each has
    // already read: a review reads its own summary and only the new
    // lookups (the whole evidence re-sent each pass was half the bill,
    // 2026-10-22).
    let mut known = String::new();
    let mut reviewed = 0usize;
    let mut last_open = usize::MAX;
    // The lookups the reviews said hold facts the research will use: the
    // final pass reads those and anything not yet reviewed, not every
    // result (context distraction, 2026-10-22). `None` once a review did
    // not say, and then the final pass reads everything as before.
    let mut keep: Option<Vec<usize>> = Some(Vec::new());
    while passes < PASSES && started.elapsed().as_secs() < BUDGET_SECS {
        passes += 1;
        let ask = format!("{prompt}\n\nTHE SEARCHES TO CARRY OUT (from the plan):\n{assignment}");
        match crate::openai::generate_with_tools(&format!("{SEARCH_SYSTEM}\n\n{dashes}"), &ask, &tools, "prep_research", &handler, crate::openai::SearchPolicy::UpTo(ROUNDS)) {
            Ok(found) => drafts.push(found),
            Err(e) => println!("[prep-research] {:?}: search pass {passes} failed: {}", short(task), e.0),
        }
        // Past the ceiling: no review, straight to the final pass.
        if started.elapsed().as_secs() >= BUDGET_SECS || passes == PASSES {
            break;
        }
        let fresh: String = evidence.borrow()[reviewed..].join("\n\n");
        let total = evidence.borrow().len();
        let review_prompt = format!(
            "{prompt}\n\nYOUR PLAN:\n{plan}\n\nKNOWN SO FAR (from your earlier reviews):\n{}\n\nNEW EVIDENCE (lookups [{}] to [{}]):\n{}",
            if known.is_empty() { "(nothing yet)" } else { known.as_str() },
            reviewed + 1,
            total,
            tail(&fresh, 40_000)
        );
        let first_new = reviewed;
        reviewed = total;
        let Ok(review) = crate::openai::generate_json(&format!("{REVIEW_SYSTEM}\n\n{dashes}"), &review_prompt, "prep_research_review") else { break };
        let v: serde_json::Value = serde_json::from_str(&review).unwrap_or_default();
        if let Some(k) = v["known"].as_str().filter(|k| !k.trim().is_empty()) {
            known = k.chars().take(8_000).collect();
        }
        keep = match (keep.take(), v["keep"].as_array()) {
            (Some(mut kept), Some(numbers)) => {
                kept.extend(numbers.iter().filter_map(|n| n.as_u64()).map(|n| n as usize).filter(|n| *n > first_new && *n <= total).map(|n| n - 1));
                Some(kept)
            }
            _ => None,
        };
        let open = v["open"].as_array().map(|a| a.len()).unwrap_or(0);
        println!("[prep-research] {:?} pass {passes}: {} lookups so far, {} question(s) still open", short(task), total, open);
        // Done, or no progress since the last review: stop searching.
        if v["done"].as_bool().unwrap_or(false) || open == 0 || open >= last_open {
            break;
        }
        last_open = open;
        assignment = v["open"].to_string();
    }
    let gathered = evidence.into_inner();
    let draft = drafts.join("\n\n");
    let read = final_evidence(&gathered, reviewed, keep.as_deref());
    let final_prompt = format!(
        "{prompt}\n\nKNOWN (from the reviews):\n{known}\n\nEVIDENCE ({} of {} lookups: the ones the reviews kept, and any not yet reviewed):\n{}\n\nTHE RESEARCHER'S NOTES:\n{}",
        read.0,
        gathered.len(),
        read.1,
        tail(&draft, 8_000)
    );
    // 3. Sol writes the research from everything found, and judges what matters.
    let raw = match crate::openai::generate_json(&format!("{FINAL_SYSTEM}{SYSTEM}\n\n{dashes}"), &final_prompt, "prep_research_final") {
        Ok(r) => r,
        Err(e) => {
            println!("[prep-research] {:?}: the final pass failed: {}", short(task), e.0);
            return None;
        }
    };
    let json = raw.trim().trim_start_matches("```json").trim_start_matches("```").trim_end_matches("```").trim();
    let v: serde_json::Value = match serde_json::from_str(json) {
        Ok(v) => v,
        Err(_) => {
            println!("[prep-research] {:?}: the answer was not JSON", short(task));
            return None;
        }
    };
    let sources: Vec<(String, String)> = v
        .pointer("/company/sources")
        .and_then(|s| s.as_array())
        .into_iter()
        .flatten()
        .chain(v.pointer("/purpose/sources").and_then(|s| s.as_array()).into_iter().flatten())
        .filter_map(|s| s.as_str())
        .filter(|s| s.starts_with("http"))
        .map(|s| (s.to_string(), s.to_string()))
        .collect();
    let mut v = v;
    let own = storage.get_string_setting("user_name", "").trim().to_lowercase();
    if let Some(people) = v.get_mut("people").and_then(|p| p.as_array_mut()) {
        people.retain(|p| {
            let n = p["name"].as_str().unwrap_or("").trim().to_lowercase();
            own.is_empty() || !(n == own || own.split_whitespace().next().is_some_and(|f| n == f))
        });
    }
    let first = v.pointer("/people/0/name").and_then(|n| n.as_str()).unwrap_or("").to_string();
    storage.save_person_research(&key_for(task), &first, None, &v.to_string(), &sources, now);
    let found = from_json(&v);
    println!(
        "[prep-research] {:?} in {} s: plan of {questions} question(s), {passes} search pass(es), {} people ({}), {} lookups, {} unknowns",
        short(task),
        started.elapsed().as_secs(),
        found.people.len(),
        found.people.iter().map(|(n, _)| n.as_str()).collect::<Vec<_>>().join(", "),
        gathered.len(),
        found.unknowns.len()
    );
    Some(found)
}

/// What the final pass reads: with a review's KEEP list, the kept lookups
/// and every lookup no review has seen yet (40,000 characters at most);
/// without one, the newest 80,000 characters of everything, as before.
/// Returns how many lookups that is, and the text.
fn final_evidence(gathered: &[String], reviewed: usize, keep: Option<&[usize]>) -> (usize, String) {
    match keep {
        Some(kept) if reviewed > 0 => {
            let mut idx: Vec<usize> = kept.iter().copied().filter(|i| *i < reviewed).collect();
            idx.sort_unstable();
            idx.dedup();
            idx.extend(reviewed..gathered.len());
            let text = idx.iter().map(|i| gathered[*i].as_str()).collect::<Vec<_>>().join("\n\n");
            (idx.len(), tail(&text, 40_000))
        }
        _ => (gathered.len(), tail(&gathered.join("\n\n"), 80_000)),
    }
}

/// The last `max` characters (the newest evidence is what a review needs).
fn tail(text: &str, max: usize) -> String {
    let n = text.chars().count();
    if n <= max {
        return text.to_string();
    }
    text.chars().skip(n - max).collect()
}

/// Research ahead of time: every meeting in the next
/// seven days is researched once it is booked, and again when news about
/// its people arrives; one meeting per call (the brief's five-minute tick),
/// nearest first. The meeting's prep is rebuilt when its research changed.
pub fn research_ahead(app: &tauri::AppHandle, storage: &Storage, vectors: &VectorStore, now: i64) {
    let mut meetings: Vec<Task> = storage
        .list_tasks()
        .into_iter()
        .filter(|t| t.status == "open" && t.kind == "meeting" && t.deadline_ts.is_some_and(|d| d > now && d <= now + AHEAD_MS))
        .collect();
    // Calendar meetings in the next two days too (the stand-in tasks the
    // meeting views use).
    for (t, _) in storage.upcoming_meeting_tasks() {
        if t.deadline_ts.is_some_and(|d| d > now) && !meetings.iter().any(|m| m.id == t.id) {
            meetings.push(t);
        }
    }
    meetings.sort_by_key(|t| t.deadline_ts.unwrap_or(i64::MAX));
    let checked = meetings.len();
    let Some(task) = meetings.into_iter().find(|t| !matches!(kept_research(storage, t, now), Some((_, _, true)))) else {
        // Once an hour: "nothing new" and "no meetings reached it" look the
        // same otherwise (jelly-line-46, 2026-10-22).
        static LAST: std::sync::atomic::AtomicI64 = std::sync::atomic::AtomicI64::new(0);
        if now - LAST.load(std::sync::atomic::Ordering::Relaxed) >= 3_600_000 {
            LAST.store(now, std::sync::atomic::Ordering::Relaxed);
            println!("[prep-research] nothing to research ahead ({checked} meeting(s) checked: bookings in the next 7 days, calendar in the next 2, all current)");
        }
        return;
    };
    let had = storage.person_research(&key_for(&task)).is_some();
    if research(storage, vectors, &task, now).is_some() {
        println!("[prep-research] {:?} researched ahead ({})", short(&task), if had { "news since the last research" } else { "newly booked" });
        // The brief about to be written for this meeting rebuilds its prep
        // itself; building it here too built it twice (2026-10-22).
        let brief_next = task.deadline_ts.is_some_and(|d| d <= now + crate::meeting_brief::AHEAD_MS) && storage.meeting_brief_kept(&task.id).is_none();
        if !brief_next {
            crate::meeting_helper::rebuild_prep_after_brief(app, &task.id);
        }
    }
}

fn short(task: &Task) -> String {
    task.description.chars().take(48).collect()
}

/// What the research starts from: the meeting, the booking it came from,
/// who is already known, and who the reader is (briefly: the research
/// decides what of it matters).
fn material(storage: &Storage, task: &Task) -> String {
    let when = task.deadline_label.clone().unwrap_or_default();
    let mut m = format!("MEETING: {}\nWHEN: {when}\n", task.description);
    if let Some(c) = task.contact.as_deref().filter(|c| !c.trim().is_empty()) {
        m.push_str(&format!("NAMED ON THE BOOKING: {c}\n"));
    }
    if !task.source_snippet.trim().is_empty() {
        m.push_str(&format!("\nTHE BOOKING OR MESSAGE IT CAME FROM:\n{}\n", task.source_snippet.chars().take(1_200).collect::<String>()));
    }
    let reader = crate::meeting_brief::reader_context(storage, crate::jobs::now_ms());
    if !reader.trim().is_empty() {
        m.push_str(&format!("\nABOUT THE USER (for step 3 only; never a reason to bring their work up):\n{}\n", reader.chars().take(3_000).collect::<String>()));
    }
    m
}

fn tool_schemas() -> Vec<serde_json::Value> {
    let mut tools: Vec<serde_json::Value> = crate::memory_tools::schemas()
        .iter()
        .filter(|s| s.pointer("/function/name").and_then(|n| n.as_str()).is_some_and(|n| MEMORY_TOOLS.contains(&n)))
        .cloned()
        .collect();
    tools.push(serde_json::json!({
        "type": "function",
        "function": {
            "name": "read_thread",
            "description": "The conversation or email thread whose title contains these words, newest first: messages Jelly kept and what it read off the screen. Use the meeting's title or the subject of the booking.",
            "parameters": {"type": "object", "properties": {"title": {"type": "string", "description": "Words from the thread's title or subject, e.g. the meeting title."}}, "required": ["title"]}
        }
    }));
    tools.push(serde_json::json!({
        "type": "function",
        "function": {
            "name": "search_web",
            "description": "Search the public web and read the pages found. Use it for who a person is (their name with the company), what a company does (its own site), and anything notable lately (press, LinkedIn, accelerator or startup database pages).",
            "parameters": {"type": "object", "properties": {"query": {"type": "string", "description": "What to find, e.g. 'acme-labs.dev founder' or 'Mara Quist Acme Labs'."}}, "required": ["query"]}
        }
    }));
    tools
}

/// The research tools, for the test that writes the tool descriptions out.
#[cfg(test)]
pub(crate) fn tool_schemas_for_tests() -> Vec<serde_json::Value> {
    tool_schemas()
}

fn handle(storage: &Storage, vectors: &VectorStore, task: &Task, name: &str, args: &serde_json::Value, now: i64) -> String {
    match name {
        "read_thread" => {
            let title = args["title"].as_str().unwrap_or(&task.description).trim_start_matches("Meeting:").trim();
            let fragment: String = title.chars().take(60).collect();
            let messages = storage.thread_messages_titled(&fragment, 30);
            let screens = storage.captures_titled(&fragment, 5);
            if messages.is_empty() && screens.is_empty() {
                return "Nothing with that title in memory.".to_string();
            }
            let mut out = String::new();
            for (title, sender, direction, text, ts) in messages {
                out.push_str(&format!("[{}] {} ({direction}) in \"{}\": {}\n", date(ts), sender.unwrap_or_else(|| "the user".into()), title.chars().take(80).collect::<String>(), text.chars().take(600).collect::<String>()));
            }
            for (title, content, ts) in screens {
                out.push_str(&format!("[{}] on screen, \"{}\":\n{}\n", date(ts), title.chars().take(100).collect::<String>(), content.chars().take(2_500).collect::<String>()));
            }
            out
        }
        "search_web" => {
            let query = args["query"].as_str().unwrap_or("").trim();
            if query.is_empty() {
                return "Give a query.".to_string();
            }
            match crate::meeting_assist::web_search_for("meeting_research", "medium", WEB_INSTRUCTIONS, query) {
                Ok((text, sources)) => {
                    let links = sources.iter().map(|(t, u)| format!("- {t}: {u}")).collect::<Vec<_>>().join("\n");
                    format!("{}\n\nSources:\n{links}", text.trim().chars().take(3_000).collect::<String>())
                }
                Err(e) => format!("The web search failed: {e}"),
            }
        }
        other => crate::memory_tools::handle(storage, vectors, other, args, now),
    }
}

fn date(ts: i64) -> String {
    use chrono::TimeZone;
    chrono::Local.timestamp_millis_opt(ts).single().map(|d| d.format("%-d %b").to_string()).unwrap_or_default()
}

/// The research as the brief and the prep read it.
pub fn from_json(v: &serde_json::Value) -> MeetingResearch {
    let s = |p: &str| v.pointer(p).and_then(|x| x.as_str()).map(str::trim).filter(|x| !x.is_empty() && !x.eq_ignore_ascii_case("unknown")).map(str::to_string);
    let list = |p: &str| -> Vec<String> { v.pointer(p).and_then(|x| x.as_array()).into_iter().flatten().filter_map(|x| x.as_str()).map(str::to_string).collect() };
    let mut text = String::new();
    let people: Vec<(String, Option<String>)> = v["people"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|p| {
            let name = p["name"].as_str()?.trim().to_string();
            if name.is_empty() || name.eq_ignore_ascii_case("unknown") {
                return None;
            }
            let email = p["email"].as_str().map(str::trim).filter(|e| e.contains('@')).map(str::to_lowercase);
            text.push_str(&format!(
                "- {name}{}{}{} [source: {}]\n",
                p["role"].as_str().filter(|r| !r.is_empty()).map(|r| format!(", {r}")).unwrap_or_default(),
                p["company"].as_str().filter(|c| !c.is_empty()).map(|c| format!(" at {c}")).unwrap_or_default(),
                email.as_deref().map(|e| format!(" <{e}>")).unwrap_or_default(),
                p["source"].as_str().unwrap_or("")
            ));
            Some((name, email))
        })
        .collect();
    if !text.is_empty() {
        text.insert_str(0, "WHO:\n");
    }
    if let Some(c) = s("/company/name") {
        text.push_str(&format!("\nTHEIR COMPANY: {c}: {}\n", s("/company/what_it_does").unwrap_or_default()));
        for n in list("/company/notable") {
            text.push_str(&format!("- {n}\n"));
        }
        let src = list("/company/sources");
        if !src.is_empty() {
            text.push_str(&format!("[sources: {}]\n", src.join(", ")));
        }
    }
    if let Some(why) = s("/purpose/why") {
        text.push_str(&format!(
            "\nWHY THIS MEETING: {why}\nWho asked: {}\nWhat they want: {}\n[sources: {}]\n",
            s("/purpose/who_asked").unwrap_or_else(|| "unknown".into()),
            s("/purpose/what_they_want").unwrap_or_else(|| "unknown".into()),
            list("/purpose/sources").join(", ")
        ));
    }
    let history: Vec<String> = v["history"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|h| Some(format!("- {} on {}: {} [source: {}]", h["when"].as_str()?, h["where"].as_str().unwrap_or(""), h["what"].as_str()?, h["source"].as_str().unwrap_or(""))))
        .collect();
    if !history.is_empty() {
        text.push_str(&format!("\nHISTORY WITH THE USER:\n{}\n", history.join("\n")));
    }
    let relevant: Vec<String> = v["relevant_to_user"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|r| Some(format!("- {} (why: {}) [source: {}]", r["point"].as_str()?, r["why"].as_str().unwrap_or(""), r["source"].as_str().unwrap_or(""))))
        .collect();
    if !relevant.is_empty() {
        text.push_str(&format!("\nWHAT OF THE USER'S WORK MATTERS HERE, AND WHY:\n{}\n", relevant.join("\n")));
    }
    let unknowns = list("/unknowns");
    if !unknowns.is_empty() {
        text.push_str(&format!("\nSTILL UNKNOWN AFTER SEARCHING:\n{}\n", unknowns.iter().map(|u| format!("- {u}")).collect::<Vec<_>>().join("\n")));
    }
    MeetingResearch { text, people, unknowns }
}

const TRIM_SYSTEM: &str = crate::named_prompt!("prep_research.trim_system", "You edit a short meeting SUMMARY against the RESEARCH for that MEETING. Remove each sentence or clause that is not about THIS meeting with THESE people for THIS purpose as the research shows it. A point about the user's own work is kept only when (a) the research shows the other side raised it or that this meeting's purpose is about it, or (b) you can tie what their product actually does (from the research) to one specific feature or need in the user's work (from memory) that it would directly serve, naming that feature and why. Reason it through: list the user's features or needs their product could touch, and keep only the one or two it serves most directly (for a company that sells a payments service, the checkout in the user's own app is direct; the user's blog, a hiring plan or their pitch are not). Never a link to fundraising, the pitch or generic buzzwords. Remove those too (the user's unrelated work, fundraising, pitch, other products or projects that nothing in the research links). Keep every other word exactly as written; never add anything. Respond with JSON only: {\"text\": \"...\", \"removed\": [\"...\"]}.");

/// A prose summary with what does not belong to this meeting taken out
/// (the user's unrelated work, fundraising, pitch, other products), its
/// other sentences unchanged. The summary as it was on any failure.
pub fn trim_to_relevant(research: &MeetingResearch, task: &Task, text: &str) -> String {
    if text.trim().is_empty() || research.text.trim().is_empty() {
        return text.to_string();
    }
    let system = TRIM_SYSTEM;
    let prompt = format!("MEETING: {}\n\nRESEARCH:\n{}\n\nSUMMARY:\n{text}", task.description, research.text.chars().take(8_000).collect::<String>());
    let Ok(raw) = crate::openai::generate_json(&format!("{system}\n\n{}", crate::deliberation::NO_DASHES), &prompt, "prep_relevance") else { return text.to_string() };
    let v: serde_json::Value = serde_json::from_str(&raw).unwrap_or_default();
    for r in v["removed"].as_array().into_iter().flatten().filter_map(|r| r.as_str()) {
        println!("[prep-research] removed from the summary as not relevant: {:?}", r.chars().take(80).collect::<String>());
    }
    v["text"].as_str().map(str::trim).filter(|t| !t.is_empty()).map(str::to_string).unwrap_or_else(|| text.to_string())
}

/// The predicted points worth keeping, judged against the research: the
/// indexes to keep. On any failure, all are kept.
pub fn keep_relevant(research: &MeetingResearch, task: &Task, points: &[(String, String)]) -> Vec<usize> {
    let all: Vec<usize> = (0..points.len()).collect();
    if points.is_empty() || research.text.trim().is_empty() {
        return all;
    }
    let list = points.iter().enumerate().map(|(i, (p, why))| format!("{i}. {p} (why given: {why})")).collect::<Vec<_>>().join("\n");
    let prompt = format!("MEETING: {}\n\nWHAT RESEARCH FOUND:\n{}\n\nPOINTS:\n{list}", task.description, research.text.chars().take(8_000).collect::<String>());
    let Ok(raw) = crate::openai::generate_json(&format!("{RELEVANCE_SYSTEM}\n\n{}", crate::deliberation::NO_DASHES), &prompt, "prep_relevance") else { return all };
    let v: serde_json::Value = serde_json::from_str(&raw).unwrap_or_default();
    let keep: Vec<usize> = v["keep"].as_array().map(|a| a.iter().filter_map(|x| x.as_u64()).map(|x| x as usize).filter(|i| *i < points.len()).collect()).unwrap_or(all.clone());
    for d in v["dropped"].as_array().into_iter().flatten() {
        if let (Some(i), Some(why)) = (d["index"].as_u64(), d["why"].as_str()) {
            if let Some((p, _)) = points.get(i as usize) {
                println!("[prep-research] dropped as not relevant: {:?} ({why})", p.chars().take(60).collect::<String>());
            }
        }
    }
    keep
}

/// Every named prompt in this file, for the registry test.
#[cfg(test)]
pub(crate) fn named_prompts() -> Vec<String> {
    vec![SYSTEM.to_string(), FINAL_SYSTEM.to_string(), PLAN_SYSTEM.to_string(), REVIEW_SYSTEM.to_string(), SEARCH_SYSTEM.to_string(), WEB_INSTRUCTIONS.to_string(), RELEVANCE_SYSTEM.to_string(), TRIM_SYSTEM.to_string()]
}

#[cfg(test)]
mod tests {
    /// Context distraction (2026-10-22): the final pass reads the lookups
    /// the reviews kept and those no review saw, not every result; without
    /// a KEEP list it reads everything, as before.
    #[test]
    fn the_final_pass_reads_what_the_reviews_kept_and_what_they_never_saw() {
        let g: Vec<String> = (1..=6).map(|n| format!("### [{n}] search_memory\nresult {n}")).collect();
        let (n, text) = final_evidence(&g, 4, Some(&[1, 1, 3]));
        assert_eq!(n, 4, "kept [2] and [4], plus unreviewed [5] and [6]");
        assert!(text.contains("result 2") && text.contains("result 4") && text.contains("result 5") && text.contains("result 6"));
        assert!(!text.contains("result 1") && !text.contains("result 3"));
        assert_eq!(final_evidence(&g, 4, None).0, 6);
        assert_eq!(final_evidence(&g, 0, Some(&[])).0, 6, "no review ran: everything");
    }

    use super::*;

    #[test]
    fn the_research_reads_into_who_why_and_what_is_still_unknown() {
        let v = serde_json::json!({
            "people": [{"name": "Yannick Bergstrom", "email": "Yannick@Northfield.dev", "role": "Founder and CEO", "company": "Northfield.dev", "source": "https://www.northfield.dev/blog"}, {"name": "unknown"}],
            "company": {"name": "Northfield.dev", "what_it_does": "an API that gives AI agents live web data", "notable": ["founded in 2024", "renamed in March 2026"], "sources": ["https://www.northfield.dev/about"]},
            "purpose": {"why": "a founder chat booked on Cal.com", "who_asked": "Yannick Bergstrom", "what_they_want": "unknown", "sources": ["memory: Gmail, 21 Oct"]},
            "history": [{"when": "21 Oct", "where": "Gmail", "what": "Yannick asked to move the chat", "source": "memory: Gmail, 21 Oct"}],
            "relevant_to_user": [{"point": "Smart Jelly's agents need live web data", "why": "Northfield.dev sells exactly that", "source": "memory: agents work"}],
            "unknowns": ["What Yannick wants from the call"],
            "looked_up": ["web: northfield.dev founder"]
        });
        let r = from_json(&v);
        assert_eq!(r.people, vec![("Yannick Bergstrom".to_string(), Some("yannick@northfield.dev".to_string()))], "an 'unknown' person is left out; the email is lowercased");
        assert!(r.text.contains("Yannick Bergstrom, Founder and CEO at Northfield.dev"));
        assert!(r.text.contains("THEIR COMPANY: Northfield.dev"));
        assert!(r.text.contains("WHY THIS MEETING"));
        assert!(r.text.contains("Northfield.dev sells exactly that"));
        assert_eq!(r.unknowns, vec!["What Yannick wants from the call".to_string()]);
    }

    /// Kept research stands until news about its people arrives (and
    /// never re-runs within two hours); a repeat meeting finds the earlier
    /// meeting's research by person or company.
    #[test]
    fn research_is_kept_until_news_and_a_repeat_meeting_starts_from_the_last_one() {
        let storage = Storage::in_memory_for_tests();
        storage.conn_for_tests().execute_batch("PRAGMA foreign_keys = OFF").unwrap();
        let now = crate::jobs::now_ms();
        let task = storage.insert_task_at("Call with Yannick Bergstrom", None, None, "Gmail", None, "booking", Some(now + 86_400_000), None, "high", None, None, None);
        let v = serde_json::json!({"people": [{"name": "Yannick Bergstrom"}], "company": {"name": "Northfield.dev"}});
        let researched = now - 3 * 3_600_000;
        storage.save_person_research(&key_for(&task), "Yannick Bergstrom", None, &v.to_string(), &[], researched);
        assert!(matches!(kept_research(&storage, &task, now), Some((_, _, true))), "nothing new: it stands");
        storage.insert_event("Google Chrome", None, Some("Inbox - Gmail"), "screen", "Yannick Bergstrom: sending the SDK notes now", "news1", 40, 0, 0, 0.5);
        assert!(matches!(kept_research(&storage, &task, now + 60_000), Some((_, _, false))), "a new mail naming him: research again");
        // A later meeting with the same company starts from this research.
        let next = storage.insert_task_at("Meeting: Follow-up with Northfield.dev", None, None, "Gmail", None, "booking", Some(now + 7 * 86_400_000), None, "high", None, None, None);
        assert!(earlier_research(&storage, &next).is_some());
    }

    #[test]
    fn the_research_tools_are_memory_plus_thread_and_web() {
        let names: Vec<String> = tool_schemas().iter().filter_map(|s| s.pointer("/function/name").and_then(|n| n.as_str()).map(str::to_string)).collect();
        for want in ["search_memory", "lookup_person", "related_memories", "read_thread", "search_web"] {
            assert!(names.iter().any(|n| n == want), "{want} missing from {names:?}");
        }
        assert!(!names.iter().any(|n| n == "draft_email" || n == "create_calendar_event"), "research only reads");
    }
}
