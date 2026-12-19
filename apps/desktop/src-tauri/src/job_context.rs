//! What a coding job starts with: everything done through Smart Jelly has
//! the shared memory. A job used to start from the agent's brief, the
//! project's guide and the same twelve preferences every time: no words of
//! the person, nothing of earlier work on the same task, and nothing one job
//! learned reached the next (each runs in its own folder, so the tool's own
//! memory is per job).
//!
//! Now every job, on this Mac or in the cloud, is handed:
//! 1. the person's own words that asked for it (what they said or typed when
//!    it was handed to the agent, the agent chat, and the task as it came);
//! 2. earlier jobs on the same task: what each did, Jelly's check, and
//!    whether the person pushed it, discarded it or it waits for them;
//! 3. memory the model picks for THIS change: their preferences, lessons and
//!    rules, and the agent's own skill for this kind of job;
//! 4. the shared memory of the project: what every earlier job in that
//!    project learned, kept by Smart Jelly beside its data, one per project.
//!
//! The code gathers; the model chooses what bears on the change
//! (understanding over matching). Bounded, most relevant first, and
//! read through the secret scrubber. Read from storage first, then the
//! model is asked with nothing held.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::storage::Storage;

/// The most the context adds to a job on this Mac, and to a cloud job (a
/// cloud service takes the prompt in a request body; kept smaller).
pub const CAP_LOCAL: usize = 9_000;
pub const CAP_CLOUD: usize = 6_000;
/// Hand-offs to an agent kept for the job that follows them.
const HANDOFFS_KEY: &str = "coding_handoffs";
const HANDOFFS_KEEP: usize = 30;
/// A hand-off this recent belongs to a job starting now.
const HANDOFF_WINDOW_MS: i64 = 3 * 60 * 60_000;
/// Entries kept in one project's shared memory.
const SHARED_KEEP: usize = 60;
/// How a finished job leaves a lesson for the next one (asked in the job's
/// prompt, read from its summary).
pub const LESSON_MARK: &str = "For next time:";

// ---- the person's words when they handed work to an agent ---------------

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Handoff {
    pub agent_id: String,
    pub at: i64,
    /// What was sent to the agent.
    pub text: String,
    /// The conversation it came from, as the person said it (Talk, the
    /// phone, a chat), when there was one.
    pub said: String,
}

/// Kept when a request is handed to an agent from Ask Jelly, Talk or the
/// phone, so the job it starts reads the person's own words.
pub fn note_handoff(storage: &Storage, agent_id: &str, text: &str, said: &str) {
    if agent_id.is_empty() || text.trim().is_empty() {
        return;
    }
    let mut list: Vec<Handoff> = serde_json::from_str(&storage.get_string_setting(HANDOFFS_KEY, "[]")).unwrap_or_default();
    list.push(Handoff {
        agent_id: agent_id.into(),
        at: crate::jobs::now_ms() as i64,
        text: clip(text, 1_500),
        said: clip(said, 2_500),
    });
    let over = list.len().saturating_sub(HANDOFFS_KEEP);
    list.drain(..over);
    storage.set_string_setting(HANDOFFS_KEY, &serde_json::to_string(&list).unwrap_or_default());
}

fn handoffs(storage: &Storage, agent_id: &str, now: i64) -> Vec<Handoff> {
    let list: Vec<Handoff> = serde_json::from_str(&storage.get_string_setting(HANDOFFS_KEY, "[]")).unwrap_or_default();
    list.into_iter().filter(|h| h.agent_id == agent_id && now - h.at < HANDOFF_WINDOW_MS).collect()
}

// ---- the project's shared memory -----------------------------------------

/// One finished job, as the next jobs in the same project read it.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Default)]
pub struct Learned {
    pub job_id: String,
    pub at: i64,
    /// What was asked, short.
    pub asked: String,
    /// What it did, in the tool's or the card's words.
    pub did: String,
    /// Jelly's check of it, when there was one.
    #[serde(default)]
    pub check: Vec<String>,
    /// "waiting for review", "pushed", "discarded", "failed", "changed nothing".
    pub outcome: String,
    /// The lesson the job left for the next one ("For next time: ...").
    #[serde(default)]
    pub lesson: String,
    /// The task it was for, when known.
    #[serde(default)]
    pub task_id: Option<String>,
}

fn shared_dir() -> PathBuf {
    crate::app_paths::db_dir().join("coding-memory")
}

/// One file per project, named by the project (its folder's or its
/// repository's name), so local and cloud jobs on it share one memory.
fn shared_path_in(dir: &Path, project: &str) -> PathBuf {
    let key: String = project
        .rsplit('/')
        .next()
        .unwrap_or(project)
        .to_lowercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '-' })
        .collect();
    dir.join(format!("{}.json", if key.is_empty() { "project".into() } else { key }))
}

fn read_shared(path: &Path) -> Vec<Learned> {
    std::fs::read_to_string(path).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
}

fn write_shared(path: &Path, list: &[Learned]) {
    if let Some(d) = path.parent() {
        let _ = std::fs::create_dir_all(d);
    }
    let start = list.len().saturating_sub(SHARED_KEEP);
    let _ = std::fs::write(path, serde_json::to_string(&list[start..]).unwrap_or_default());
}

/// A finished job goes into its project's shared memory (or its entry is
/// updated, when the same job ends again after a follow-up).
/// Every project's shared memory, for the procedural learner: what came
/// of coding jobs teaches how they work.
pub fn all_learned() -> Vec<Learned> {
    let mut out = Vec::new();
    if let Ok(rd) = std::fs::read_dir(shared_dir()) {
        for e in rd.flatten() {
            out.extend(read_shared(&e.path()));
        }
    }
    out.sort_by_key(|l| l.at);
    out
}

pub fn remember_job(project: &str, entry: Learned) {
    remember_job_in(&shared_dir(), project, entry)
}

fn remember_job_in(dir: &Path, project: &str, mut entry: Learned) {
    let path = shared_path_in(dir, project);
    let mut list = read_shared(&path);
    entry.did = clip(&crate::scrub::for_model(&entry.did), 700);
    entry.asked = clip(&crate::scrub::for_model(&entry.asked), 300);
    entry.lesson = clip(&crate::scrub::for_model(&entry.lesson), 400);
    match list.iter_mut().find(|l| l.job_id == entry.job_id) {
        Some(have) => {
            let task_id = entry.task_id.clone().or(have.task_id.clone());
            let lesson = if entry.lesson.is_empty() { have.lesson.clone() } else { entry.lesson.clone() };
            *have = Learned { task_id, lesson, ..entry };
        }
        None => list.push(entry),
    }
    write_shared(&path, &list);
}

/// What the person did with a finished job (pushed it, discarded it).
pub fn job_outcome(project: &str, job_id: &str, outcome: &str) {
    job_outcome_in(&shared_dir(), project, job_id, outcome)
}

fn job_outcome_in(dir: &Path, project: &str, job_id: &str, outcome: &str) {
    let path = shared_path_in(dir, project);
    let mut list = read_shared(&path);
    if let Some(l) = list.iter_mut().find(|l| l.job_id == job_id) {
        l.outcome = outcome.to_string();
        write_shared(&path, &list);
    }
}

/// The lesson a job left at the end of its summary, if any.
pub fn lesson_in(summary: &str) -> String {
    summary
        .lines()
        .rev()
        .find_map(|l| {
            let t = l.trim().trim_start_matches(['-', '*', ' ']);
            t.strip_prefix(LESSON_MARK).map(|r| r.trim().to_string())
        })
        .filter(|l| !l.is_empty() && !l.eq_ignore_ascii_case("nothing") && !l.eq_ignore_ascii_case("none"))
        .unwrap_or_default()
}

// ---- gathering and choosing ------------------------------------------------

/// Everything a job could be handed, before the model chooses.
#[derive(Default, Debug)]
pub struct Gathered {
    /// The person's words, newest last, each with where it came from.
    pub words: Vec<String>,
    /// Their lines in the agent's chat today, for the model to pick from
    /// (the chat holds other jobs too).
    pub chat: Vec<String>,
    /// Earlier work on the same task.
    pub history: Vec<String>,
    /// Memory candidates: (title, body).
    pub memory: Vec<(String, String)>,
    /// The agent's own skills: (title, text).
    pub skills: Vec<(String, String)>,
    /// The project's shared memory, newest last.
    pub shared: Vec<Learned>,
    /// Recent commit subjects in the project.
    pub commits: Vec<String>,
}

/// What the model picked, by position in each list.
#[derive(Default, Debug, PartialEq)]
pub struct Picks {
    pub chat: Vec<usize>,
    pub memory: Vec<usize>,
    pub skills: Vec<usize>,
    pub shared: Vec<usize>,
    pub commits: Vec<usize>,
}

/// Chooses, from what was gathered, the context a job is handed.
const PICK_SYSTEM: &str = crate::named_prompt!("job_context.pick_system", "You prepare a coding job for a person's coding tool by choosing the background it gets. Input: the JOB (what the tool is asked to do), THEIR WORDS (what the person said when they asked), and numbered candidates: A (their lines in the agent's chat today, some about other jobs), M (their preferences, lessons and rules from memory), S (saved ways of doing jobs: this agent's own skills, every other skill Jelly has learned for this person, and briefs of their ongoing work), J (what earlier jobs in this project did and learned), C (recent commits in the project).\n\
\n\
Pick only what bears on THIS change: their lines that ask for or shape this job, a rule the change must follow, a decision it must respect, an earlier job on the same thing or the same part of the product, a lesson about how this project builds or where things live, a skill for this kind of job, a commit that touched the same feature. Leave out everything about other topics, however true. When nothing in a list bears on it, pick none from that list.\n\
\n\
Reply with JSON only: {\"A\": [numbers], \"M\": [numbers], \"S\": [numbers], \"J\": [numbers], \"C\": [numbers]}, most relevant first, at most 4 A, 10 M, 3 S, 8 J and 6 C.");

/// The model's picks; None when it couldn't be asked.
fn pick(job: &str, g: &Gathered) -> Option<Picks> {
    if g.chat.is_empty() && g.memory.is_empty() && g.skills.is_empty() && g.shared.is_empty() && g.commits.is_empty() {
        return Some(Picks::default());
    }
    let list = |tag: &str, items: Vec<String>| items.iter().enumerate().map(|(i, s)| format!("{tag}{}: {s}", i + 1)).collect::<Vec<_>>().join("\n");
    let prompt = format!(
        "JOB:\n{}\n\nTHEIR WORDS:\n{}\n\nA:\n{}\n\nM:\n{}\n\nS:\n{}\n\nJ:\n{}\n\nC:\n{}",
        clip(job, 3_000),
        if g.words.is_empty() { "(none kept)".to_string() } else { clip(&g.words.join("\n"), 3_000) },
        list("A", g.chat.iter().map(|t| clip(t, 400)).collect()),
        list("M", g.memory.iter().map(|(t, b)| format!("{t}: {}", clip(b, 240))).collect()),
        list("S", g.skills.iter().map(|(t, b)| format!("{t}: {}", clip(b, 300))).collect()),
        list("J", g.shared.iter().map(|l| format!("{} -> {} [{}]{}", clip(&l.asked, 120), clip(&l.did, 200), l.outcome, if l.lesson.is_empty() { String::new() } else { format!(" lesson: {}", clip(&l.lesson, 160)) })).collect()),
        list("C", g.commits.clone()),
    );
    let raw = crate::openai::generate_json(&format!("{PICK_SYSTEM}\n\n{}", crate::deliberation::NO_DASHES), &crate::scrub::for_model(&prompt), "code_context").ok()?;
    let v: serde_json::Value = serde_json::from_str(raw.trim()).ok()?;
    Some(picks_from(&v, g))
}

/// Picks from the model's answer: numbers in range, each once, in its order.
pub fn picks_from(v: &serde_json::Value, g: &Gathered) -> Picks {
    let get = |k: &str, len: usize, max: usize| -> Vec<usize> {
        let mut out = Vec::new();
        for n in v.get(k).and_then(|a| a.as_array()).cloned().unwrap_or_default() {
            let i = n.as_u64().map(|x| x as usize).or_else(|| n.as_str().and_then(|s| s.trim_start_matches(|c: char| c.is_ascii_alphabetic()).parse().ok()));
            if let Some(i) = i.filter(|i| *i >= 1 && *i <= len) {
                if !out.contains(&(i - 1)) && out.len() < max {
                    out.push(i - 1);
                }
            }
        }
        out
    };
    Picks { chat: get("A", g.chat.len(), 4), memory: get("M", g.memory.len(), 10), skills: get("S", g.skills.len(), 3), shared: get("J", g.shared.len(), 8), commits: get("C", g.commits.len(), 6) }
}

/// Without the model: the newest of each, a few, so a job never starts with
/// less than it had before.
fn fallback_picks(g: &Gathered) -> Picks {
    Picks {
        chat: (g.chat.len().saturating_sub(1)..g.chat.len()).collect(),
        memory: (0..g.memory.len().min(8)).collect(),
        skills: Vec::new(),
        shared: (g.shared.len().saturating_sub(4)..g.shared.len()).rev().collect(),
        commits: Vec::new(),
    }
}

/// The block a job's prompt carries, most relevant first, at most `cap`
/// characters. Pure, for the tests.
pub fn render(project: &str, g: &Gathered, p: &Picks, cap: usize) -> String {
    let mut parts: Vec<String> = Vec::new();
    let mut words = g.words.clone();
    let chat: Vec<String> = p.chat.iter().filter_map(|&i| g.chat.get(i)).map(|t| format!("- {t}")).collect();
    if !chat.is_empty() {
        words.push(format!("In the agent's chat:\n{}", chat.join("\n")));
    }
    if !words.is_empty() {
        parts.push(format!("What the person said when they asked for this (their own words; the brief above is the agent's reading of them):\n{}", words.join("\n")));
    }
    if !g.history.is_empty() {
        parts.push(format!("Earlier work on this same task (build on it; don't redo what was turned down):\n{}", g.history.join("\n")));
    }
    let mem: Vec<String> = p.memory.iter().filter_map(|&i| g.memory.get(i)).map(|(t, b)| format!("- {}: {}", t.trim(), clip(b.trim(), 300))).collect();
    if !mem.is_empty() {
        parts.push(format!("What the person wants that bears on this change, from Jelly's memory:\n{}", mem.join("\n")));
    }
    let skills: Vec<String> = p.skills.iter().filter_map(|&i| g.skills.get(i)).map(|(t, b)| format!("{}:\n{}", t.trim(), clip(b.trim(), 1_500))).collect();
    if !skills.is_empty() {
        parts.push(format!("Saved skills and ongoing work that bear on this job (from Jelly's library):\n{}", skills.join("\n\n")));
    }
    let shared: Vec<String> = p
        .shared
        .iter()
        .filter_map(|&i| g.shared.get(i))
        .map(|l| {
            let check = if l.check.is_empty() { String::new() } else { format!(" Jelly's check: {}.", clip(&l.check.join(" "), 240)) };
            let lesson = if l.lesson.is_empty() { String::new() } else { format!(" Lesson: {}", l.lesson) };
            format!("- {} ({}): {}{}{}", clip(&l.asked, 160), l.outcome, clip(&l.did, 360), check, lesson)
        })
        .collect();
    if !shared.is_empty() {
        parts.push(format!("What earlier jobs in {project} did and learned (the project's shared memory):\n{}", shared.join("\n")));
    }
    let commits: Vec<String> = p.commits.iter().filter_map(|&i| g.commits.get(i)).map(|c| format!("- {c}")).collect();
    if !commits.is_empty() {
        parts.push(format!("Recent commits that touched this:\n{}", commits.join("\n")));
    }
    if parts.is_empty() {
        return String::new();
    }
    // Whole parts in order while they fit; the last that doesn't is cut.
    let head = "\n\nCONTEXT FROM SMART JELLY (what it knows about this job; use what bears on the change):";
    let mut out = String::from(head);
    for part in parts {
        let room = cap.saturating_sub(out.chars().count() + 2);
        if room < 80 {
            break;
        }
        out.push_str("\n\n");
        out.push_str(&clip(&part, room));
    }
    crate::scrub::for_model(&out)
}

/// The project a job is in: the local folder's name, or for a cloud
/// repository the local folder it is checked out in, else its own name.
pub fn project_of(folder_or_repo: &str) -> String {
    folder_or_repo.rsplit('/').next().unwrap_or(folder_or_repo).trim().to_string()
}

/// Everything a job starts with, gathered, chosen and rendered. Runs on the
/// job's own thread; the model is asked with no lock held.
pub fn for_job(app: &tauri::AppHandle, agent_id: &str, job_id: &str, task: &str, loop_id: Option<&str>, project: &str, repo_dir: Option<&Path>, cap: usize) -> String {
    use tauri::Manager;
    let started = std::time::Instant::now();
    let storage = app.state::<Storage>();
    let now = crate::jobs::now_ms() as i64;
    let mut g = Gathered::default();

    // 1. Their words: the hand-off, the agent chat, the task as it came.
    for h in handoffs(&storage, agent_id, now) {
        if !h.said.trim().is_empty() {
            g.words.push(format!("The conversation it came from:\n{}", h.said.trim()));
        }
        g.words.push(format!("Sent to the agent: {}", h.text.trim()));
    }
    let turns = crate::rt::block_on(async {
        tokio::time::timeout(std::time::Duration::from_secs(6), crate::agents::agent_turns(app.clone(), agent_id.to_string())).await
    })
    .ok()
    .and_then(Result::ok)
    .unwrap_or_else(|| crate::agents::kept_turns(&storage, agent_id));
    let theirs: Vec<String> = turns
        .iter()
        .filter(|t| t.role == "user" && !t.text.trim().is_empty())
        .filter(|t| chrono::DateTime::parse_from_rfc3339(&t.at).map(|d| now - d.timestamp_millis() < 24 * 60 * 60_000).unwrap_or(true))
        .map(|t| clip(t.text.trim(), 600))
        .collect();
    g.chat = theirs.iter().rev().take(12).rev().cloned().collect();
    if let Some(t) = loop_id.and_then(|id| storage.get_task(id)) {
        let mut line = format!("The task: \"{}\"", t.description.trim());
        if let Some(c) = t.contact.as_deref().filter(|c| !c.trim().is_empty()) {
            line.push_str(&format!(", with {}", c.trim()));
        }
        if !t.source_app_name.trim().is_empty() {
            line.push_str(&format!(", from {}", t.source_app_name.trim()));
        }
        let said = t.source_line.clone().filter(|s| !s.trim().is_empty()).unwrap_or_else(|| t.source_snippet.clone());
        if !said.trim().is_empty() && said.trim() != t.description.trim() {
            line.push_str(&format!(". As it was said: \"{}\"", clip(said.trim(), 600)));
        }
        g.words.push(line);
    }

    // 2. Earlier work on the same task.
    g.history = crate::coding::history_for(loop_id, agent_id, task, job_id);

    // 3. Memory and the agent's skills, for the model to choose from.
    g.memory = crate::procedural::active(&storage)
        .into_iter()
        .filter(|p| p.person_id.is_none() && !matches!(p.kind.as_str(), "style"))
        .take(160)
        .map(|p| (p.title, p.body))
        .collect();
    if let Ok(Ok(Some(skills))) = crate::rt::block_on(async { tokio::time::timeout(std::time::Duration::from_secs(6), crate::agents::agent_skills(agent_id.to_string())).await }) {
        g.skills = skills.into_iter().take(20).map(|s| (s.title, format!("{}{}", if s.when.trim().is_empty() { String::new() } else { format!("When: {}\n", s.when.trim()) }, s.text))).collect();
    }
    // Every other skill and every ongoing piece of work in Jelly's library
    // (one library every path picks from).
    let root = crate::library::dir();
    for e in crate::library::read_index(&root).entries.iter().filter(|e| matches!(e.kind.as_str(), "skill" | "brief" | "agents-learned")) {
        if g.skills.iter().any(|(t, _)| t.eq_ignore_ascii_case(&e.title)) {
            continue;
        }
        let label = if e.kind == "brief" { format!("Ongoing work: {}", e.title) } else { format!("{} ({})", e.title, e.source) };
        g.skills.push((label, format!("When: {}\n{}", e.when, crate::library::read_body(&root, e))));
    }

    // 4. The project's shared memory and its recent commits.
    g.shared = read_shared(&shared_path_in(&shared_dir(), project)).into_iter().filter(|l| l.job_id != job_id).collect();
    if let Some(dir) = repo_dir {
        g.commits = crate::coding::recent_commits(dir, 30).iter().map(|l| clip(l, 200)).collect();
    }

    let picks = pick(task, &g).unwrap_or_else(|| fallback_picks(&g));
    let mut block = render(project, &g, &picks, cap);
    // Who they are and the people in the work, as every hand-over carries
    // them (pack.rs), in what room is left.
    let contact = loop_id.and_then(|id| storage.get_task(id)).and_then(|t| t.contact);
    let room = cap.saturating_sub(block.chars().count());
    if room > 400 {
        let who = crate::pack::render(&crate::pack::Parts { about: crate::profile::about_block(&storage), people: crate::pack::people(&storage, &format!("{task}\n{}", g.words.join("\n")), contact.as_deref()), ..Default::default() }, room.min(2_500));
        if !who.is_empty() {
            block.push_str("\n\n");
            block.push_str(&who);
        }
    }
    println!(
        "[coding] job {}: context {} chars ({} words, {}/{} chat lines, {} earlier jobs, {}/{} memory, {}/{} skills, {}/{} shared, {}/{} commits) in {} ms",
        &job_id[..8.min(job_id.len())],
        block.chars().count(),
        g.words.len(),
        picks.chat.len(),
        g.chat.len(),
        g.history.len(),
        picks.memory.len(),
        g.memory.len(),
        picks.skills.len(),
        g.skills.len(),
        picks.shared.len(),
        g.shared.len(),
        picks.commits.len(),
        g.commits.len(),
        started.elapsed().as_millis()
    );
    block
}

fn clip(s: &str, n: usize) -> String {
    if s.chars().count() <= n {
        s.to_string()
    } else {
        let mut t: String = s.chars().take(n.saturating_sub(1)).collect();
        t.push('…');
        t
    }
}

/// Every named prompt in this file, for the registry test.
#[cfg(test)]
pub(crate) fn named_prompts() -> Vec<String> {
    vec![PICK_SYSTEM.to_string()]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn gathered() -> Gathered {
        Gathered {
            words: vec!["The conversation it came from:\nUser: build the phone notes view, same cards as the Mac".into()],
            chat: vec!["Make the phone notes match the Mac".into(), "Also update the pitch copy".into()],
            history: vec!["- 26 Nov: \"Phone notes\" (discarded by the person). Jelly's check: the list used a new layout.".into()],
            memory: vec![("Keep existing patterns".into(), "Reuse the screen's own cards.".into()), ("Visualize in 3D".into(), "Show abstract ideas in 3D.".into())],
            skills: vec![("Phone screens".into(), "Read phone_app.html first, then add the view.".into())],
            shared: vec![Learned { job_id: "a".into(), at: 1, asked: "Phone tasks tab".into(), did: "Added the Tasks tab".into(), check: vec!["ready".into()], outcome: "pushed".into(), lesson: "The phone page is src/phone_app.html on the server".into(), task_id: None }],
            commits: vec!["Phone chat shows task names (abc1234)".into()],
        }
    }

    #[test]
    fn a_job_with_history_carries_their_words_the_earlier_work_and_only_what_was_picked() {
        let g = gathered();
        let p = Picks { chat: vec![0], memory: vec![0], skills: vec![0], shared: vec![0], commits: vec![0] };
        let out = render("jelly-line", &g, &p, CAP_LOCAL);
        assert!(out.contains("same cards as the Mac"), "their words");
        assert!(out.contains("Make the phone notes match the Mac"), "the chat line picked for this job");
        assert!(!out.contains("pitch copy"), "a chat line about another job stays out");
        assert!(out.contains("discarded by the person"), "earlier work");
        assert!(out.contains("Reuse the screen's own cards"), "picked memory");
        assert!(!out.contains("3D"), "memory not picked stays out");
        assert!(out.contains("Read phone_app.html first"), "the agent's skill");
        assert!(out.contains("The phone page is src/phone_app.html"), "shared lesson");
        assert!(out.contains("Phone chat shows task names"), "commit");
        // Their words come first, then the history.
        assert!(out.find("same cards").unwrap() < out.find("discarded").unwrap());
    }

    #[test]
    fn the_context_stays_under_its_cap_and_cloud_gets_the_same_smaller() {
        let mut g = gathered();
        g.words.push("x ".repeat(20_000));
        let p = Picks { chat: vec![], memory: vec![0, 1], skills: vec![0], shared: vec![0], commits: vec![0] };
        let local = render("jelly-line", &g, &p, CAP_LOCAL);
        let cloud = render("jelly-line", &g, &p, CAP_CLOUD);
        assert!(local.chars().count() <= CAP_LOCAL + 40, "{}", local.chars().count());
        assert!(cloud.chars().count() <= CAP_CLOUD + 40, "{}", cloud.chars().count());
        assert!(cloud.contains("same cards as the Mac"));
    }

    #[test]
    fn nothing_secret_reaches_the_job() {
        let mut g = gathered();
        g.words.push("my key is sk-proj-abcdefghijklmnopqrstuvwxyz0123456789ABCD".into());
        let out = render("jelly-line", &g, &Picks::default(), CAP_LOCAL);
        assert!(!out.contains("sk-proj-abcdefghijklmnopqrstuvwxyz0123456789ABCD"), "{out}");
    }

    #[test]
    fn picks_keep_only_numbers_in_range_once_and_in_order() {
        let g = gathered();
        let v = serde_json::json!({ "A": [1], "M": [2, 2, 9, "M1"], "S": [1], "J": [], "C": [0, 1] });
        assert_eq!(picks_from(&v, &g), Picks { chat: vec![0], memory: vec![1, 0], skills: vec![0], shared: vec![], commits: vec![0] });
    }

    #[test]
    fn the_shared_memory_keeps_each_job_once_with_its_outcome_and_lesson() {
        let dir = std::env::temp_dir().join(format!("jelly_shared_{}", uuid::Uuid::new_v4().simple()));
        let e = |outcome: &str, lesson: &str| Learned { job_id: "j1".into(), at: 5, asked: "Fix notch".into(), did: "Moved the notch".into(), check: vec![], outcome: outcome.into(), lesson: lesson.into(), task_id: Some("t1".into()) };
        remember_job_in(&dir, "example-user/jelly-line", e("waiting for review", "Run tsc in apps/desktop"));
        remember_job_in(&dir, "jelly-line", e("waiting for review", ""));
        job_outcome_in(&dir, "jelly-line", "j1", "pushed");
        let list = read_shared(&shared_path_in(&dir, "jelly-line"));
        assert_eq!(list.len(), 1, "one entry per job, shared by the repository and the folder name");
        assert_eq!(list[0].outcome, "pushed");
        assert_eq!(list[0].lesson, "Run tsc in apps/desktop", "a later end without a lesson keeps the earlier one");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_lesson_is_read_from_the_end_of_a_summary() {
        assert_eq!(lesson_in("Changed the list.\nChecks passed.\nFor next time: the phone page lives in the server repo."), "the phone page lives in the server repo.");
        assert_eq!(lesson_in("Changed the list. Checks passed."), "");
        assert_eq!(lesson_in("Done.\nFor next time: nothing"), "");
    }

    #[test]
    fn hand_offs_are_kept_for_the_agent_and_only_while_recent() {
        let storage = Storage::in_memory_for_tests();
        note_handoff(&storage, "ag1", "Build the phone notes view", "User: show my notes on the phone like the Mac");
        note_handoff(&storage, "ag2", "Other agent", "");
        let now = crate::jobs::now_ms() as i64;
        let mine = handoffs(&storage, "ag1", now);
        assert_eq!(mine.len(), 1);
        assert!(mine[0].said.contains("like the Mac"));
        assert!(handoffs(&storage, "ag1", now + HANDOFF_WINDOW_MS + 1).is_empty());
    }
}
