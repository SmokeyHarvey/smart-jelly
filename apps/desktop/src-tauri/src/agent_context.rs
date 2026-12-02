//! Ask Jelly knows the person's agents: their history, skills and memory,
//! so a chat is not limited to memory alone.
//!
//! Two parts. `roster_block`: every answer's prompt names the agents, one
//! short line each, from the list the app last fetched (never a network
//! wait on the way to an answer). `tool_agent_history`: what one agent (or
//! all) did, delivered, learned and kept, read from this Mac's copy of its
//! chat, the jobs memory kept (`agents::keep_events`), its Library and its
//! skills. Neither merges the agents into the memory store; the model asks
//! each. `tool_export_agent_skills` saves what an agent learned as a file.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use crate::agents::{Agent, AgentSkill, AgentTurn, LibraryItem};
use crate::storage::{Event, Storage};

// ---------------------------------------------------------------------
// The roster, in every answer's prompt

/// The agents as the app last fetched them (the sidebar and the notch ask
/// often), with when.
static LAST_LIST: Mutex<Option<(Instant, Vec<Agent>)>> = Mutex::new(None);
static REFRESHING: AtomicBool = AtomicBool::new(false);

const ROSTER_MAX: usize = 12;
const ROSTER_LINE: usize = 120;
/// Older than this, the roster says when it is from and a fresh list is
/// fetched in the background for the next answer.
const ROSTER_FRESH: Duration = Duration::from_secs(120);

/// Kept whenever the agents are fetched (`agents::agents_list`,
/// `agents::agents_recent`).
pub fn remember(list: &[Agent]) {
    *LAST_LIST.lock().unwrap() = Some((Instant::now(), list.to_vec()));
}

fn cached() -> Option<(Instant, Vec<Agent>)> {
    LAST_LIST.lock().unwrap().clone()
}

/// Fetches the list off the answer's path, once at a time; `remember`
/// keeps it for the next answer.
fn refresh_in_background() {
    let Some(app) = crate::agents::app() else { return };
    if REFRESHING.swap(true, Ordering::SeqCst) {
        return;
    }
    let app = app.clone();
    std::thread::spawn(move || {
        let _ = crate::rt::block_on(crate::agents::agents_list(app));
        REFRESHING.store(false, Ordering::SeqCst);
    });
}

/// The block every Ask Jelly answer reads, beside OPEN LOOPS. Per turn,
/// never in the system prompt: that must stay byte-identical for the
/// prompt cache. Empty when agents are off or no list has been fetched
/// yet (then one is fetched for the next answer: skipped, never waited on).
pub fn roster_block(storage: &Storage) -> String {
    if !crate::features::enabled(storage, "agents") {
        return String::new();
    }
    match cached() {
        Some((at, list)) => {
            let age = at.elapsed();
            if age > ROSTER_FRESH {
                refresh_in_background();
            }
            format_roster(&list, (age > ROSTER_FRESH).then(|| (age.as_secs() / 60).max(1)))
        }
        None => {
            refresh_in_background();
            String::new()
        }
    }
}

fn state_word(state: &str) -> &'static str {
    match state {
        "working" => "working",
        "waiting" => "waiting for the user",
        "paused" => "paused",
        _ => "idle",
    }
}

/// One line of text, whitespace folded.
fn one_line(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// At most `max` characters, with "…" when cut.
fn cut(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_string();
    }
    let mut out: String = s.chars().take(max.saturating_sub(1)).collect();
    out.push('…');
    out
}

/// "- Scout (working): finds leads on LinkedIn… Last: opened the list",
/// at most `ROSTER_LINE` characters: the last line gets up to 50, the brief
/// what is left.
fn roster_line(a: &Agent) -> String {
    let head = format!("- {} ({})", one_line(&a.name), state_word(&a.state));
    let last = a.last_line.as_deref().map(one_line).filter(|l| !l.is_empty()).map(|l| format!(" Last: {}", cut(&l, 50))).unwrap_or_default();
    let brief = one_line(&a.brief);
    let room = ROSTER_LINE.saturating_sub(head.chars().count() + last.chars().count() + 2);
    let brief = if brief.is_empty() || room < 12 { String::new() } else { format!(": {}", cut(&brief, room)) };
    cut(&format!("{head}{brief}{last}"), ROSTER_LINE)
}

/// The roster as the prompt shows it. `minutes_old`: the list is that old.
pub(crate) fn format_roster(agents: &[Agent], minutes_old: Option<u64>) -> String {
    if agents.is_empty() {
        return String::new();
    }
    let when = minutes_old.map(|m| format!(", as seen {m} min ago")).unwrap_or_default();
    let lines: Vec<String> = agents.iter().take(ROSTER_MAX).map(roster_line).collect();
    let more = if agents.len() > ROSTER_MAX { format!("\n(and {} more; list_agents has them all)", agents.len() - ROSTER_MAX) } else { String::new() };
    format!(
        "THEIR AGENTS (helpers with their own browser, chat, past jobs, skills and Library{when}). For work an agent did, a past result, how it does something or what it kept, call agent_history; for what it is doing now, agent_status:\n{}{more}\n\n",
        lines.join("\n")
    )
}

// ---------------------------------------------------------------------
// agent_history

/// Agents read in one call when no name is given, most recently active first.
const HISTORY_AGENTS: usize = 6;
const JOBS_MAX: usize = 6;
const REPORTS_MAX: usize = 3;
const SKILLS_MAX: usize = 8;
const LIBRARY_MAX: usize = 8;
/// Up to this many chat lines are shown as they are; more go to the model
/// to pick from.
const CHAT_DIRECT: usize = 12;
const CHAT_PICKED: usize = 10;
const HISTORY_MAX_CHARS: usize = 6_000;
/// The longest skill an agent writes (the Worker's SKILL_TEXT_MAX).
const SKILL_TEXT_MAX: usize = 4_000;
const LIST_FRESH: Duration = Duration::from_secs(60);
const LIBRARY_FRESH: Duration = Duration::from_secs(300);
/// Skills change after a job; a minute old is fresh enough for an answer.
const SKILLS_FRESH: Duration = Duration::from_secs(60);

/// A finished job, as memory kept it.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Job {
    pub at: i64,
    pub goal: String,
    pub site: String,
    pub outcome: String,
    pub facts: Vec<String>,
}

/// A skill the agent wrote for itself. `text` only when its chat holds the
/// document (a skill saved on request comes as a report card).
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Skill {
    pub title: String,
    pub version: Option<u32>,
    pub at: String,
    pub text: Option<String>,
}

/// One agent's part of the answer, before rendering.
pub(crate) struct AgentPart {
    pub line: String,
    pub jobs: Vec<Job>,
    pub reports: Vec<String>,
    pub skills: Vec<Skill>,
    pub library: Result<Vec<LibraryItem>, String>,
}

/// "20 Nov" from an RFC 3339 time, as the rest of Ask Jelly writes dates.
fn day_of(at: &str) -> String {
    chrono::DateTime::parse_from_rfc3339(at).map(|t| crate::episodes::clock_date(t.timestamp_millis())).unwrap_or_default()
}

/// The jobs in the captures `agents::render_event` wrote: "Job:", "Site:",
/// "Outcome: done -- text", then the facts. Chat exchanges are skipped
/// (the chat itself is read from this Mac's copy). Newest first.
pub(crate) fn jobs_from_events(events: &[Event], max: usize) -> Vec<Job> {
    let mut out: Vec<Job> = Vec::new();
    let mut sorted: Vec<&Event> = events.iter().collect();
    sorted.sort_by(|a, b| b.ts_utc.cmp(&a.ts_utc));
    for e in sorted {
        let mut job = Job { at: e.ts_utc, goal: String::new(), site: String::new(), outcome: String::new(), facts: Vec::new() };
        for line in e.content.lines() {
            if let Some(v) = line.strip_prefix("Job: ") {
                job.goal = v.trim().to_string();
            } else if let Some(v) = line.strip_prefix("Site: ") {
                job.site = v.trim().to_string();
            } else if let Some(v) = line.strip_prefix("Outcome: ") {
                job.outcome = match v.split_once(" -- ") {
                    Some((state, text)) if !text.trim().is_empty() => format!("{}. {}", state.trim(), text.trim()),
                    Some((state, _)) => state.trim().to_string(),
                    None => v.trim().to_string(),
                };
            } else if !line.starts_with("Agent: ") && line.contains(": ") {
                job.facts.push(line.trim().to_string());
            }
        }
        if job.goal.is_empty() {
            continue;
        }
        out.push(job);
        if out.len() == max {
            break;
        }
    }
    out
}

fn card_kind(t: &AgentTurn) -> &str {
    t.card.as_ref().and_then(|c| c.get("kind")).and_then(|k| k.as_str()).unwrap_or("")
}

fn card_str<'a>(t: &'a AgentTurn, key: &str) -> &'a str {
    t.card.as_ref().and_then(|c| c.get(key)).and_then(|k| k.as_str()).unwrap_or("")
}

/// The skills an agent's chat shows it wrote, newest first. The Worker
/// says each one in fixed words (agent_do.ts): a step line "Saved what I
/// learned as a skill: X (vN). …" or "Updated my skill: X (vN). …", and a
/// skill saved on request as a report card titled "Skill: X" holding the
/// document.
pub(crate) fn skills_from_turns(turns: &[AgentTurn]) -> Vec<Skill> {
    let mut out: Vec<Skill> = Vec::new();
    for t in turns.iter().rev().filter(|t| t.role == "agent") {
        let found = if card_kind(t) == "report" && card_str(t, "title").starts_with("Skill: ") {
            let text = card_str(t, "text").trim();
            Some(Skill { title: card_str(t, "title")["Skill: ".len()..].trim().to_string(), version: None, at: t.at.clone(), text: (!text.is_empty()).then(|| text.to_string()) })
        } else {
            let said = t.text.trim();
            ["Saved what I learned as a skill: ", "Updated my skill: "].iter().find_map(|p| said.strip_prefix(p)).map(|rest| {
                let (title, version) = match rest.rsplit_once(" (v") {
                    Some((title, v)) => (title.trim().to_string(), v.split(')').next().and_then(|n| n.parse::<u32>().ok())),
                    None => (rest.split(". ").next().unwrap_or(rest).trim().to_string(), None),
                };
                Skill { title, version, at: t.at.clone(), text: None }
            })
        };
        let Some(skill) = found.filter(|s| !s.title.is_empty()) else { continue };
        // Newest first: an older mention of the same skill only adds the
        // document when the newer one had none.
        match out.iter_mut().find(|s| s.title.eq_ignore_ascii_case(&skill.title)) {
            Some(have) => {
                if have.text.is_none() {
                    have.text = skill.text;
                }
                if have.version.is_none() {
                    have.version = skill.version;
                }
            }
            None => out.push(skill),
        }
    }
    out.truncate(SKILLS_MAX);
    out
}

/// What it delivered (its report cards, skills aside), newest first.
pub(crate) fn reports_from_turns(turns: &[AgentTurn], max: usize) -> Vec<String> {
    turns
        .iter()
        .rev()
        .filter(|t| card_kind(t) == "report" && !card_str(t, "title").starts_with("Skill: "))
        .take(max)
        .map(|t| format!("- {}, {}: {}", day_of(&t.at), one_line(card_str(t, "title")), cut(&one_line(card_str(t, "text")), 400)))
        .collect()
}

/// The lines of its chat worth reading back: what the user said and what
/// the agent answered, not its progress lines or first acknowledgements.
fn chat_lines(turns: &[AgentTurn]) -> impl Iterator<Item = &AgentTurn> {
    turns.iter().filter(|t| (t.role == "user" || t.role == "agent") && t.step != Some(true) && t.ack != Some(true) && !t.text.trim().is_empty())
}

fn chat_line(agent: &str, t: &AgentTurn, max: usize) -> String {
    let who = if t.role == "user" { "the user".to_string() } else { agent.to_string() };
    format!("- {}, {who}: {}", day_of(&t.at), cut(&one_line(&t.text), max))
}

fn library_line(item: &LibraryItem) -> String {
    let about = item.about.as_ref().and_then(|a| a.get("purpose").or_else(|| a.get("source"))).and_then(|v| v.as_str()).map(one_line).filter(|s| !s.is_empty());
    let kind = match item.mime.as_deref() {
        Some(m) if item.kind == "file" => format!("file, {m}"),
        _ => item.kind.clone(),
    };
    cut(&format!("- {} ({kind}, {}){}", one_line(&item.name), day_of(&item.at), about.map(|a| format!(": {a}")).unwrap_or_default()), 160)
}

fn job_line(j: &Job) -> String {
    let site = if j.site.is_empty() { String::new() } else { format!(" on {}", j.site) };
    let outcome = if j.outcome.is_empty() { String::new() } else { format!(". Outcome: {}", j.outcome) };
    let facts = if j.facts.is_empty() { String::new() } else { format!(". {}", j.facts.join("; ")) };
    cut(&format!("- {}: {}{site}{outcome}{facts}", crate::episodes::clock_date(j.at), j.goal), 320)
}

/// The answer, from what was gathered: each agent's jobs, results, skills
/// and Library, then the chat lines and the skill the question picked.
/// Plain text, newest first, at most `HISTORY_MAX_CHARS`.
pub(crate) fn render_history(parts: &[AgentPart], query: &str, chat: &[String], skill: Option<&Skill>) -> String {
    let mut out: Vec<String> = Vec::new();
    for p in parts {
        let mut block = vec![p.line.clone()];
        if !p.jobs.is_empty() {
            block.push(format!("Jobs it finished, newest first:\n{}", p.jobs.iter().map(job_line).collect::<Vec<_>>().join("\n")));
        }
        if !p.reports.is_empty() {
            block.push(format!("What it delivered, newest first:\n{}", p.reports.join("\n")));
        }
        if !p.skills.is_empty() {
            let lines: Vec<String> = p
                .skills
                .iter()
                .map(|s| {
                    let v = s.version.map(|v| format!("v{v}, ")).unwrap_or_default();
                    let first = s.text.as_deref().and_then(|t| t.lines().map(str::trim).find(|l| !l.is_empty() && !l.starts_with('#'))).map(|l| format!(": {}", cut(&one_line(l), 120))).unwrap_or_default();
                    format!("- {} ({v}{}){first}", s.title, day_of(&s.at))
                })
                .collect();
            block.push(format!("Skills it wrote from its own work, newest first:\n{}", lines.join("\n")));
        }
        match &p.library {
            Ok(items) if !items.is_empty() => {
                let mut lines: Vec<String> = items.iter().take(LIBRARY_MAX).map(library_line).collect();
                if items.len() > LIBRARY_MAX {
                    lines.push(format!("(and {} more)", items.len() - LIBRARY_MAX));
                }
                block.push(format!("Its Library (files, links and notes it keeps), newest first:\n{}", lines.join("\n")));
            }
            Ok(_) => {}
            Err(e) => block.push(format!("Its Library could not be read just now ({e}).")),
        }
        if block.len() == 1 {
            block.push(crate::os_words::by_os!("Nothing kept yet: no finished jobs, results, skills or Library items on this Mac.", "Nothing kept yet: no finished jobs, results, skills or Library items on this PC.").into());
        }
        out.push(block.join("\n"));
    }
    if !chat.is_empty() {
        let head = if query.trim().is_empty() { "Its latest chat lines, oldest first:".to_string() } else { format!("Chat lines about \"{}\", oldest first:", query.trim()) };
        out.push(format!("{head}\n{}", chat.join("\n")));
    }
    let all = out.join("\n\n");
    let mut all = if all.chars().count() > HISTORY_MAX_CHARS {
        format!("{}\n[the rest is not shown; ask about one agent or with a query]", all.chars().take(HISTORY_MAX_CHARS).collect::<String>())
    } else {
        all
    };
    // The skill asked about comes whole, after the cap: the overview may be
    // cut, never the document the question is about.
    if let Some(text) = skill.and_then(|s| s.text.as_deref().map(|t| (s, t))).map(|(s, t)| format!("The skill \"{}\" in full:\n{}", s.title, cut(t.trim(), SKILL_TEXT_MAX))) {
        all.push_str("\n\n");
        all.push_str(&text);
    }
    all
}

/// The agent the person means by a name: exact, then a prefix, then a
/// word inside (as `agents::find_agent` matches).
fn by_name<'a>(agents: &'a [Agent], name: &str) -> Option<&'a Agent> {
    let want = name.trim().to_lowercase();
    agents
        .iter()
        .find(|a| a.name.to_lowercase() == want)
        .or_else(|| agents.iter().find(|a| a.name.to_lowercase().starts_with(&want)))
        .or_else(|| agents.iter().find(|a| a.name.to_lowercase().contains(&want)))
}

/// The agents, from the list kept in the last minute, else fetched
/// (bounded), else whatever was kept before.
fn agents_known() -> Result<Vec<Agent>, String> {
    let kept = cached();
    if let Some((at, list)) = &kept {
        if at.elapsed() < LIST_FRESH {
            return Ok(list.clone());
        }
    }
    let fetched = crate::agents::app().and_then(|app| crate::agents::wait(crate::agents::agents_list(app.clone()), 10));
    match (fetched, kept) {
        (Some(Ok(list)), _) => Ok(list),
        (_, Some((_, list))) => Ok(list),
        (Some(Err(e)), None) => Err(e),
        (None, None) => Err("the server took too long".into()),
    }
}

static LIBRARIES: Mutex<Option<HashMap<String, (Instant, Vec<LibraryItem>)>>> = Mutex::new(None);

/// Each agent's Library, from the last five minutes or fetched together
/// (bounded), by agent id.
fn libraries_of(agents: &[Agent]) -> HashMap<String, Result<Vec<LibraryItem>, String>> {
    let mut out: HashMap<String, Result<Vec<LibraryItem>, String>> = HashMap::new();
    let mut missing: Vec<String> = Vec::new();
    {
        let kept = LIBRARIES.lock().unwrap();
        for a in agents {
            match kept.as_ref().and_then(|k| k.get(&a.id)).filter(|(at, _)| at.elapsed() < LIBRARY_FRESH) {
                Some((_, items)) => {
                    out.insert(a.id.clone(), Ok(items.clone()));
                }
                None => missing.push(a.id.clone()),
            }
        }
    }
    if missing.is_empty() {
        return out;
    }
    let ids = missing.clone();
    let fetched = crate::agents::wait(
        async move { futures::future::join_all(ids.into_iter().map(|id| async move { (id.clone(), crate::agents::agent_library(id).await) })).await },
        8,
    );
    match fetched {
        Some(rows) => {
            let mut kept = LIBRARIES.lock().unwrap();
            let map = kept.get_or_insert_with(HashMap::new);
            for (id, got) in rows {
                if let Ok(items) = &got {
                    map.insert(id.clone(), (Instant::now(), items.clone()));
                }
                out.insert(id, got);
            }
        }
        None => {
            for id in missing {
                out.insert(id, Err("the server took too long".into()));
            }
        }
    }
    out
}

static SKILLS: Mutex<Option<HashMap<String, (Instant, Vec<AgentSkill>)>>> = Mutex::new(None);

/// Each agent's skills from its server, whole, fetched together (bounded),
/// by agent id. `fresh_for`: a copy kept that long is used instead. An
/// agent missing from the answer had none to give (an older server, no
/// connection, too slow): its skills are read from its chat instead.
fn skills_of(agents: &[Agent], fresh_for: Duration, secs: u64) -> HashMap<String, Vec<AgentSkill>> {
    let mut out: HashMap<String, Vec<AgentSkill>> = HashMap::new();
    let mut missing: Vec<String> = Vec::new();
    {
        let kept = SKILLS.lock().unwrap();
        for a in agents {
            match kept.as_ref().and_then(|k| k.get(&a.id)).filter(|(at, _)| at.elapsed() < fresh_for) {
                Some((_, list)) => {
                    out.insert(a.id.clone(), list.clone());
                }
                None => missing.push(a.id.clone()),
            }
        }
    }
    if missing.is_empty() {
        return out;
    }
    let fetched = crate::agents::wait(
        async move { futures::future::join_all(missing.into_iter().map(|id| async move { (id.clone(), crate::agents::agent_skills(id).await) })).await },
        secs,
    );
    let mut kept = SKILLS.lock().unwrap();
    let map = kept.get_or_insert_with(HashMap::new);
    for (id, got) in fetched.unwrap_or_default() {
        match got {
            Ok(Some(list)) => {
                map.insert(id.clone(), (Instant::now(), list.clone()));
                out.insert(id, list);
            }
            Ok(None) => {}
            Err(e) => println!("[agent_history] skills of {id}: {e}"),
        }
    }
    out
}

/// A skill from the server, as the history shows it.
fn skill_of(s: &AgentSkill) -> Skill {
    Skill { title: s.title.clone(), version: Some(s.version), at: s.updated_at.clone(), text: (!s.text.trim().is_empty()).then(|| s.text.clone()) }
}

const PICK_SYSTEM: &str = crate::named_prompt!("agent_context.pick_system", "You pick what answers a question about the work of the user's AI agents. QUESTION is what the user asked. SKILLS are documents the agents wrote on how they do a kind of task. CHAT is their numbered chat lines. Choose the one skill that is about what the question asks, or 0 when none is, and up to 10 chat lines that bear on the question, most useful first, or none. Respond with JSON only: {\"skill\": number or 0, \"turns\": [numbers]}");

/// The model's pick, as (skill index, turn indexes), both 0-based and in
/// range; anything else in the answer is dropped.
pub(crate) fn parse_pick(raw: &str, skills: usize, turns: usize) -> (Option<usize>, Vec<usize>) {
    let Ok(v) = serde_json::from_str::<serde_json::Value>(raw.trim()) else { return (None, Vec::new()) };
    let skill = v.get("skill").and_then(|s| s.as_u64()).filter(|n| *n >= 1 && (*n as usize) <= skills).map(|n| n as usize - 1);
    let mut picked: Vec<usize> = Vec::new();
    for n in v.get("turns").and_then(|t| t.as_array()).into_iter().flatten().filter_map(|n| n.as_u64()) {
        let i = n as usize;
        if i >= 1 && i <= turns && !picked.contains(&(i - 1)) {
            picked.push(i - 1);
        }
        if picked.len() == CHAT_PICKED {
            break;
        }
    }
    (skill, picked)
}

/// `agent_history {name, query?}`: one agent's (or every agent's) jobs,
/// results, skills and Library, and with a query the chat lines and the
/// skill that answer it. Reads this Mac first; the Library and an old
/// list are fetched, bounded; the model is asked only to pick from many.
pub fn tool_agent_history(storage: &Storage, name: &str, query: &str) -> String {
    let agents = match agents_known() {
        Ok(a) => a,
        Err(e) => return format!("Could not list the agents: {e}"),
    };
    if agents.is_empty() {
        return "The user has no agents yet.".into();
    }
    let picked: Vec<Agent> = if name.trim().is_empty() {
        let mut all = agents.clone();
        all.sort_by(|a, b| b.last_at.cmp(&a.last_at));
        all.into_iter().take(HISTORY_AGENTS).collect()
    } else {
        match by_name(&agents, name) {
            Some(a) => vec![a.clone()],
            None => return format!("No agent called {name:?}. The agents: {}.", agents.iter().map(|a| a.name.as_str()).collect::<Vec<_>>().join(", ")),
        }
    };
    let names: Vec<String> = picked.iter().map(|a| a.name.clone()).collect();
    // Chat exchanges are kept the same way and outnumber jobs: read
    // enough rows that the jobs are among them.
    let events = storage.events_of_apps_with_bundle(crate::agents::AGENT_BUNDLE, &names, (60 * picked.len()) as i64);
    let mut libraries = libraries_of(&picked);
    // Each skill whole from the agent's server; from its chat on this Mac
    // when the server has no such route yet or does not answer in time.
    let mut served = skills_of(&picked, SKILLS_FRESH, 8);
    let mut parts: Vec<AgentPart> = Vec::new();
    let mut chat: Vec<(String, AgentTurn)> = Vec::new();
    let mut skills: Vec<Skill> = Vec::new();
    for a in &picked {
        let turns = crate::agents::kept_turns(storage, &a.id);
        let mine: Vec<Event> = events.iter().filter(|e| e.app_name == a.name).cloned().collect();
        let part = AgentPart {
            line: roster_line(a).trim_start_matches("- ").to_string(),
            jobs: jobs_from_events(&mine, JOBS_MAX),
            reports: reports_from_turns(&turns, REPORTS_MAX),
            skills: match served.remove(&a.id) {
                Some(list) => list.iter().take(SKILLS_MAX).map(skill_of).collect(),
                None => skills_from_turns(&turns),
            },
            library: libraries.remove(&a.id).unwrap_or_else(|| Ok(Vec::new())),
        };
        skills.extend(part.skills.iter().filter(|s| s.text.is_some()).cloned());
        chat.extend(chat_lines(&turns).cloned().map(|t| (a.name.clone(), t)));
        parts.push(part);
    }
    chat.sort_by(|a, b| a.1.at.cmp(&b.1.at));
    let query = query.trim();
    let (lines, skill): (Vec<String>, Option<&Skill>) = if query.is_empty() {
        // No question: the single agent's latest exchange, to place it.
        let latest: Vec<String> = if picked.len() == 1 { chat.iter().rev().take(6).rev().map(|(n, t)| chat_line(n, t, 240)).collect() } else { Vec::new() };
        (latest, None)
    } else if chat.len() <= CHAT_DIRECT && skills.is_empty() {
        (chat.iter().map(|(n, t)| chat_line(n, t, 300)).collect(), None)
    } else {
        // Many lines or a skill document: the model picks what answers the
        // question (meaning, not matching words).
        let window: Vec<&(String, AgentTurn)> = chat.iter().rev().take(160).collect::<Vec<_>>().into_iter().rev().collect();
        let numbered_chat = window.iter().enumerate().map(|(i, (n, t))| format!("{}. {}", i + 1, chat_line(n, t, 200).trim_start_matches("- "))).collect::<Vec<_>>().join("\n");
        let numbered_skills = skills.iter().enumerate().map(|(i, s)| format!("{}. {}", i + 1, s.title)).collect::<Vec<_>>().join("\n");
        let prompt = format!("QUESTION: {query}\n\nSKILLS:\n{}\n\nCHAT:\n{}", if numbered_skills.is_empty() { "(none)" } else { &numbered_skills }, if numbered_chat.is_empty() { "(none)" } else { &numbered_chat });
        match crate::openai::generate_json(PICK_SYSTEM, &prompt, "agent_history") {
            Ok(raw) => {
                let (s, mut turns) = parse_pick(&raw, skills.len(), window.len());
                let lines = if chat.len() <= CHAT_DIRECT {
                    chat.iter().map(|(n, t)| chat_line(n, t, 300)).collect()
                } else {
                    turns.sort();
                    turns.iter().map(|i| chat_line(&window[*i].0, &window[*i].1, 300)).collect()
                };
                (lines, s.map(|i| &skills[i]))
            }
            Err(e) => {
                println!("[agent_history] could not pick: {}", e.0);
                (chat.iter().rev().take(8).rev().map(|(n, t)| chat_line(n, t, 300)).collect(), None)
            }
        }
    };
    render_history(&parts, query, &lines, skill)
}

// ---------------------------------------------------------------------
// export_agent_skills: a person can export what their agents learned, from a chat.

/// Where the files go: beside what an agent's Library saves
/// (`agents::agent_library_save`, ~/Downloads/Smart Jelly).
pub(crate) fn export_dir() -> Option<std::path::PathBuf> {
    dirs::home_dir().map(|h| h.join("Downloads").join("Smart Jelly").join("Agent skills"))
}

/// What the call asked for: an agent's name (empty for all of them) and,
/// when a format other than Markdown was named, that format.
#[derive(Debug, PartialEq)]
pub(crate) struct ExportArgs {
    pub name: String,
    pub other_format: Option<String>,
}

pub(crate) fn export_args(args: &serde_json::Value) -> ExportArgs {
    let s = |k: &str| args.get(k).and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
    let format = s("format").trim_start_matches('.').to_lowercase();
    ExportArgs { name: s("name"), other_format: (!matches!(format.as_str(), "" | "md" | "markdown")).then_some(format) }
}

/// "20 Nov 2026" in this Mac's time, from an RFC 3339 time.
fn long_day(at: &str) -> String {
    chrono::DateTime::parse_from_rfc3339(at).map(|t| t.with_timezone(&chrono::Local).format("%-d %b %Y").to_string()).unwrap_or_default()
}

/// A skill's own headings one level down, so they sit under its section.
fn nested(text: &str) -> String {
    let mut fenced = false;
    text.trim()
        .lines()
        .map(|l| {
            if l.trim_start().starts_with("```") {
                fenced = !fenced;
            }
            let hashes = l.chars().take_while(|c| *c == '#').count();
            if !fenced && hashes > 0 && hashes < 6 && l[hashes..].starts_with(' ') {
                format!("#{l}")
            } else {
                l.to_string()
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// One agent's file: a title, its brief, then each skill as a section with
/// its version and date. `today`: the day it is exported.
pub(crate) fn skills_markdown(agent: &str, brief: &str, skills: &[AgentSkill], today: &str) -> String {
    let mut out = format!("# What {} learned\n\n", one_line(agent));
    out.push_str(&format!("Skills this agent wrote from its own work in Smart Jelly. Exported {today}, {} skill{}.\n\n", skills.len(), if skills.len() == 1 { "" } else { "s" }));
    out.push_str("## Brief\n\n");
    out.push_str(if brief.trim().is_empty() { "No brief." } else { brief.trim() });
    out.push('\n');
    for s in skills {
        out.push_str(&format!("\n## {}\n\n", one_line(&s.title)));
        let day = long_day(&s.updated_at);
        let mut about = vec![format!("Version {}", s.version)];
        if !day.is_empty() {
            about.push(format!("updated {day}"));
        }
        about.push(format!("from {} run{}", s.runs, if s.runs == 1 { "" } else { "s" }));
        out.push_str(&format!("{}.", about.join(", ")));
        if !s.when.trim().is_empty() {
            out.push_str(&format!(" Use it for: {}.", one_line(&s.when).trim_end_matches('.')));
        }
        if !s.sites.is_empty() {
            out.push_str(&format!(" Sites: {}.", s.sites.join(", ")));
        }
        out.push_str("\n\n");
        out.push_str(&if s.text.trim().is_empty() { crate::os_words::by_os!("Only the name of this skill is on this Mac; its full text was not available when this was exported.", "Only the name of this skill is on this PC; its full text was not available when this was exported.").to_string() } else { nested(&s.text) });
        out.push('\n');
    }
    out
}

/// "<name> skills.md", safe as a file name.
fn file_name(agent: &str) -> String {
    let clean: String = one_line(agent).chars().map(|c| if matches!(c, '/' | ':' | '\\') { '-' } else { c }).collect();
    let clean = clean.trim().trim_start_matches('.').to_string();
    format!("{} skills.md", if clean.is_empty() { "Agent".to_string() } else { clean })
}

/// Writes `contents` as `name` in `dir`, adding " 2", " 3" when a file of
/// that name is already there (an earlier export is never written over).
pub(crate) fn write_new(dir: &std::path::Path, name: &str, contents: &str) -> Result<std::path::PathBuf, String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("could not make the folder: {e}"))?;
    let (stem, ext) = name.rsplit_once('.').map(|(s, e)| (s.to_string(), format!(".{e}"))).unwrap_or((name.to_string(), String::new()));
    let mut path = dir.join(name);
    let mut n = 2;
    while path.exists() {
        path = dir.join(format!("{stem} {n}{ext}"));
        n += 1;
    }
    std::fs::write(&path, contents).map_err(|e| format!("could not save it: {e}"))?;
    Ok(path)
}

/// One agent's skills to export: its name, brief and skills.
pub(crate) struct ToExport {
    pub name: String,
    pub brief: String,
    pub skills: Vec<AgentSkill>,
}

/// Writes one file per agent that has skills into `dir`, and says what was
/// done. `home`: written as ~ in what the person reads. Returns the files
/// written and the line for the chat.
pub(crate) fn export_to(dir: &std::path::Path, home: Option<&std::path::Path>, agents: &[ToExport], today: &str, other_format: Option<&str>) -> (Vec<std::path::PathBuf>, String) {
    let shown = |p: &std::path::Path| match home.and_then(|h| p.strip_prefix(h).ok()) {
        Some(rest) => format!("~/{}", rest.display()),
        None => p.display().to_string(),
    };
    let mut written: Vec<(std::path::PathBuf, usize)> = Vec::new();
    let mut none: Vec<String> = Vec::new();
    let mut failed: Option<String> = None;
    for a in agents {
        if a.skills.is_empty() {
            none.push(a.name.clone());
            continue;
        }
        match write_new(dir, &file_name(&a.name), &skills_markdown(&a.name, &a.brief, &a.skills, today)) {
            Ok(p) => written.push((p, a.skills.len())),
            Err(e) => {
                println!("[export_agent_skills] {}: {e}", a.name);
                failed = Some(a.name.clone());
            }
        }
    }
    let count = |n: usize| format!("{n} skill{}", if n == 1 { "" } else { "s" });
    let mut said = match written.as_slice() {
        [] if failed.is_some() => "Could not save the file: Smart Jelly could not write to the Downloads folder. Check that it may use Downloads in System Settings, Privacy & Security, Files and Folders, then try again.".to_string(),
        [] if agents.len() == 1 => format!("{} has not written any skills yet. An agent writes one after a longer job, or when the user asks it to save what it did as a skill.", agents[0].name),
        [] => "None of the agents has written a skill yet. An agent writes one after a longer job, or when the user asks it to save what it did as a skill.".to_string(),
        [(p, n)] => format!("DONE: saved what {} learned ({}) as {}.", agents.iter().find(|a| !a.skills.is_empty()).map(|a| a.name.as_str()).unwrap_or("the agent"), count(*n), shown(p)),
        many => format!(
            "DONE: saved {} files in {}: {}.",
            many.len(),
            shown(dir),
            many.iter().map(|(p, n)| format!("{} ({})", p.file_name().map(|f| f.to_string_lossy().to_string()).unwrap_or_default(), count(*n))).collect::<Vec<_>>().join(", ")
        ),
    };
    if !written.is_empty() {
        said.push_str(" Each is a Markdown file: the agent's brief, then each skill with its version and date. Nothing was sent anywhere.");
        if !none.is_empty() {
            said.push_str(&format!(" No skills yet: {}.", none.join(", ")));
        }
        if let Some(name) = &failed {
            said.push_str(&format!(" {name}'s file could not be saved."));
        }
        if let Some(f) = other_format {
            said.push_str(&format!(" Skills are saved as Markdown only, not {f}; any text editor opens them."));
        }
    }
    (written.into_iter().map(|(p, _)| p).collect(), said)
}

/// `export_agent_skills {name?, format?}`: what one agent (or every agent)
/// learned, as one Markdown file per agent in ~/Downloads/Smart Jelly/Agent
/// skills, shown in Finder. Only writes on this Mac; nothing is sent.
pub fn tool_export_agent_skills(storage: &Storage, args: &serde_json::Value) -> String {
    let asked = export_args(args);
    let agents = match agents_known() {
        Ok(a) => a,
        Err(e) => return format!("Could not list the agents: {e}"),
    };
    if agents.is_empty() {
        return "The user has no agents yet.".into();
    }
    let picked: Vec<Agent> = if asked.name.is_empty() {
        agents.clone()
    } else {
        match by_name(&agents, &asked.name) {
            Some(a) => vec![a.clone()],
            None => return format!("No agent called {:?}. The agents: {}.", asked.name, agents.iter().map(|a| a.name.as_str()).collect::<Vec<_>>().join(", ")),
        }
    };
    let Some(dir) = export_dir() else { return crate::os_words::by_os!("Could not find the home folder on this Mac.", "Could not find the home folder on this PC.").into() };
    // Fresh from the server: an export is what the agent knows now.
    let mut served = skills_of(&picked, Duration::ZERO, 15);
    let to_export: Vec<ToExport> = picked
        .iter()
        .map(|a| ToExport {
            name: a.name.clone(),
            brief: a.brief.clone(),
            skills: served.remove(&a.id).unwrap_or_else(|| {
                // An older server: what this Mac's copy of the chat holds.
                skills_from_turns(&crate::agents::kept_turns(storage, &a.id))
                    .into_iter()
                    .map(|s| AgentSkill { id: String::new(), title: s.title, when: String::new(), sites: Vec::new(), version: s.version.unwrap_or(1), runs: 1, updated_at: s.at, used_by: Vec::new(), derived_from: None, text: s.text.unwrap_or_default() })
                    .collect()
            }),
        })
        .collect();
    let today = chrono::Local::now().format("%-d %b %Y").to_string();
    let (files, said) = export_to(&dir, dirs::home_dir().as_deref(), &to_export, &today, asked.other_format.as_deref());
    // Shown in Finder, as the Library's Download does.
    #[cfg(not(windows))]
    match files.first().map(|f| std::process::Command::new("/usr/bin/open").arg("-R").arg(f).spawn()) {
        Some(Ok(_)) => format!("{said} Finder is showing it."),
        _ => said,
    }
    // Shown in File Explorer, selected.
    #[cfg(windows)]
    match files.first() {
        Some(f) => {
            crate::win_shell::reveal(f);
            format!("{said} File Explorer is showing it.")
        }
        None => said,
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

    fn agent(name: &str, state: &str, brief: &str, last: Option<&str>) -> Agent {
        Agent {
            id: format!("id-{name}"),
            name: name.into(),
            mark: String::new(),
            may_google: false,
            may_inbox: false,
            may_card: false,
            may_memory: true,
            agent_email: None,
            state: state.into(),
            last_line: last.map(str::to_string),
            last_at: None,
            created_at: "2026-11-01T12:00:00Z".into(),
            updated_at: "2026-11-01T12:00:00Z".into(),
            brief: brief.into(),
        }
    }

    fn turn(role: &str, text: &str, at: &str) -> AgentTurn {
        AgentTurn { id: format!("{role}-{at}"), role: role.into(), text: text.into(), chips: None, card: None, image: None, step: None, mark: None, ack: None, at: at.into() }
    }

    #[test]
    fn the_roster_is_capped_and_each_line_is_short() {
        let long = "Finds founders on LinkedIn who launched this month, reads their posts, and drafts a short note for each one in the user's voice ".repeat(3);
        let agents: Vec<Agent> = (0..15).map(|i| agent(&format!("Scout {i}"), if i == 0 { "waiting" } else { "working" }, &long, Some("Opened the search page and sorted the results by date, now reading each profile"))).collect();
        let block = format_roster(&agents, None);
        assert!(block.starts_with("THEIR AGENTS"), "{block}");
        let lines: Vec<&str> = block.lines().filter(|l| l.starts_with("- ")).collect();
        assert_eq!(lines.len(), ROSTER_MAX);
        for l in &lines {
            assert!(l.chars().count() <= ROSTER_LINE, "{} chars: {l}", l.chars().count());
            assert!(l.contains(" Last: "), "{l}");
        }
        assert!(lines[0].starts_with("- Scout 0 (waiting for the user): Finds founders"), "{}", lines[0]);
        assert!(block.contains("(and 3 more; list_agents has them all)"));
        assert!(block.ends_with("\n\n"));
        // No dashes a person could read as em or en dashes.
        assert!(!block.contains('—') && !block.contains('–'));
        // Old lists say so; no agents, no block.
        assert!(format_roster(&agents[..1], Some(5)).contains("as seen 5 min ago"));
        assert_eq!(format_roster(&[], None), "");
        let bare = format_roster(&[agent("Bowl", "idle", "", None)], None);
        assert!(bare.contains("\n- Bowl (idle)\n"), "{bare}");
    }

    #[test]
    fn the_roster_is_empty_while_agents_are_off() {
        let s = Storage::in_memory_for_tests();
        s.set_string_setting("admin_features", r#"{"agents":false}"#);
        remember(&[agent("Scout", "idle", "Finds leads", None)]);
        assert_eq!(roster_block(&s), "");
        s.set_string_setting("admin_features", r#"{"agents":true}"#);
        assert!(roster_block(&s).contains("- Scout (idle): Finds leads"));
    }

    fn event(ts: i64, name: &str, content: &str) -> Event {
        Event {
            id: ts,
            ts_utc: ts,
            app_name: name.into(),
            bundle_id: Some(crate::agents::AGENT_BUNDLE.into()),
            window_title: None,
            source_type: "agent".into(),
            content: content.into(),
            char_count: content.len() as i64,
            redaction_count: 0,
            salience_score: None,
            recapture_count: 0,
            site: None,
        }
    }

    #[test]
    fn jobs_are_read_from_what_memory_kept_newest_first() {
        let events = vec![
            event(1_000, "Scout", "Agent: Scout\nJob: Export the Luma guest list\nSite: lu.ma\nOutcome: done -- 212 guests exported to the Library\nGuests: 212"),
            event(3_000, "Scout", "You told Scout: hi\nScout said: hello"),
            event(2_000, "Scout", "Agent: Scout\nJob: Reorder the Green Bowl\nOutcome: could not finish -- the shop was closed"),
        ];
        let jobs = jobs_from_events(&events, 6);
        assert_eq!(jobs.len(), 2, "the chat exchange is not a job");
        assert_eq!(jobs[0].goal, "Reorder the Green Bowl");
        assert_eq!(jobs[0].outcome, "could not finish. the shop was closed");
        assert_eq!(jobs[1].site, "lu.ma");
        assert_eq!(jobs[1].facts, vec!["Guests: 212".to_string()]);
        assert_eq!(jobs_from_events(&events, 1).len(), 1);
    }

    #[test]
    fn skills_and_results_are_read_from_its_chat() {
        let mut step = turn("agent", "Saved what I learned as a skill: Luma guest export (v1). Next time I start from it.", "2026-11-18T12:00:00Z");
        step.step = Some(true);
        let mut update = turn("agent", "Updated my skill: Luma guest export (v2). Next time I start from it.", "2026-11-20T12:00:00Z");
        update.step = Some(true);
        let mut asked = turn("agent", "Saved as a skill: Product Hunt launch. Next time I start from it.", "2026-11-21T12:00:00Z");
        asked.card = Some(serde_json::json!({"kind": "report", "title": "Skill: Product Hunt launch", "text": "## When to use\nLaunching a product on Product Hunt.\n## The route\n1. Open the launch page."}));
        let mut report = turn("agent", "Here is the list.", "2026-11-19T12:00:00Z");
        report.card = Some(serde_json::json!({"kind": "report", "title": "Founders who launched", "text": "1. Asha, Pixel\n2. Ravi, Loom"}));
        let turns = vec![step, report, update, asked, turn("user", "make a skill of this", "2026-11-21T11:00:00Z")];

        let skills = skills_from_turns(&turns);
        assert_eq!(skills.len(), 2, "{skills:?}");
        assert_eq!(skills[0].title, "Product Hunt launch");
        assert!(skills[0].text.as_deref().unwrap().contains("The route"));
        assert_eq!(skills[1].title, "Luma guest export");
        assert_eq!(skills[1].version, Some(2), "the newest version wins");

        let reports = reports_from_turns(&turns, 3);
        assert_eq!(reports.len(), 1, "a skill card is not a delivered result");
        assert!(reports[0].contains("Founders who launched: 1. Asha, Pixel 2. Ravi, Loom"), "{}", reports[0]);
    }

    #[test]
    fn the_history_is_plain_compact_and_capped() {
        let a = agent("Scout", "idle", "Finds founders", Some("Done."));
        let skill = Skill { title: "Luma guest export".into(), version: Some(2), at: "2026-11-20T12:00:00Z".into(), text: Some("## Where it lives\nlu.ma, the event's Guests tab.\n## The route\n1. Open Guests.".into()) };
        let part = AgentPart {
            line: roster_line(&a).trim_start_matches("- ").to_string(),
            jobs: vec![Job { at: 1_763_640_000_000, goal: "Export the Luma guest list".into(), site: "lu.ma".into(), outcome: "done. 212 guests".into(), facts: vec!["Guests: 212".into()] }],
            reports: vec!["- 19 Nov, Founders who launched: 1. Asha".into()],
            skills: vec![skill.clone()],
            library: Ok(vec![LibraryItem { id: "l1".into(), kind: "file".into(), name: "guests.csv".into(), mime: Some("text/csv".into()), bytes: Some(2048), text: None, url: None, at: "2026-11-20T12:00:00Z".into(), about: Some(serde_json::json!({"source": "job", "purpose": "the Luma export"})) }]),
        };
        let chat = vec!["- 20 Nov, the user: export the luma guests".to_string()];
        let out = render_history(&[part], "luma export", &chat, Some(&skill));
        assert!(out.starts_with("Scout (idle): Finds founders Last: Done."), "{out}");
        assert!(out.contains("Jobs it finished, newest first:\n- "), "{out}");
        assert!(out.contains("Export the Luma guest list on lu.ma. Outcome: done. 212 guests. Guests: 212"), "{out}");
        assert!(out.contains("- Luma guest export (v2, "), "{out}");
        assert!(out.contains("): lu.ma, the event's Guests tab."), "the skill's first line, not its heading: {out}");
        assert!(out.contains("- guests.csv (file, text/csv, "), "{out}");
        assert!(out.contains(": the Luma export"), "{out}");
        assert!(out.contains("Chat lines about \"luma export\", oldest first:\n- 20 Nov, the user: export the luma guests"));
        assert!(out.contains("The skill \"Luma guest export\" in full:\n## Where it lives"));
        assert!(!out.contains('—') && !out.contains('–'));

        // An agent with nothing kept says so; a Library that failed says so.
        let empty = AgentPart { line: "Bowl (idle)".into(), jobs: vec![], reports: vec![], skills: vec![], library: Ok(vec![]) };
        assert!(render_history(&[empty], "", &[], None).contains("Nothing kept yet"));
        let failed = AgentPart { line: "Bowl (idle)".into(), jobs: vec![], reports: vec![], skills: vec![], library: Err("the server took too long".into()) };
        assert!(render_history(&[failed], "", &[], None).contains("Its Library could not be read just now"));

        // Long histories are cut.
        let many: Vec<AgentPart> = (0..20)
            .map(|i| AgentPart { line: format!("Agent {i} (idle)"), jobs: (0..6).map(|j| Job { at: j, goal: "x".repeat(200), site: String::new(), outcome: "done".into(), facts: vec![] }).collect(), reports: vec![], skills: vec![], library: Ok(vec![]) })
            .collect();
        let cut_out = render_history(&many, "", &[], None);
        assert!(cut_out.chars().count() <= HISTORY_MAX_CHARS + 100);
        assert!(cut_out.ends_with("ask about one agent or with a query]"));
    }

    #[test]
    fn the_models_pick_is_kept_in_range() {
        assert_eq!(parse_pick(r#"{"skill": 2, "turns": [3, 1, 3, 99, 0]}"#, 2, 5), (Some(1), vec![2, 0]));
        assert_eq!(parse_pick(r#"{"skill": 0, "turns": []}"#, 2, 5), (None, vec![]));
        assert_eq!(parse_pick(r#"{"skill": 7}"#, 2, 5), (None, vec![]));
        assert_eq!(parse_pick("not json", 2, 5), (None, vec![]));
    }

    fn skill(title: &str, version: u32, at: &str, text: &str) -> AgentSkill {
        AgentSkill { id: format!("id-{title}"), title: title.into(), when: format!("{} for the user.", title.to_lowercase()), sites: vec!["lu.ma".into()], version, runs: version, updated_at: at.into(), used_by: Vec::new(), derived_from: None, text: text.into() }
    }

    #[test]
    fn the_servers_skills_are_read_whole_and_shown_whole_when_asked() {
        // The Worker's answer (agents.ts GET /v1/agents/:id/skills); a field
        // it leaves out takes its default.
        let wire = r###"{"skills":[{"id":"s1","title":"Luma guest export","when":"export guests","sites":["lu.ma"],"version":3,"runs":4,"updated_at":"2026-11-20T12:00:00Z","text":"## The route\n1. Open Guests."},{"id":"s2","title":"Bare"}]}"###;
        #[derive(serde::Deserialize)]
        struct Body {
            skills: Vec<AgentSkill>,
        }
        let got: Body = serde_json::from_str(wire).unwrap();
        assert_eq!(got.skills[0].version, 3);
        assert_eq!(got.skills[1], AgentSkill { id: "s2".into(), title: "Bare".into(), when: String::new(), sites: vec![], version: 1, runs: 1, updated_at: String::new(), used_by: Vec::new(), derived_from: None, text: String::new() });
        let s = skill_of(&got.skills[0]);
        assert_eq!((s.version, s.text.as_deref()), (Some(3), Some("## The route\n1. Open Guests.")));
        assert_eq!(skill_of(&got.skills[1]).text, None);

        // A long skill asked about comes whole, even past the history's cap.
        let long = format!("## The route\n{}", "Open the event, then Guests, then Export. ".repeat(90));
        assert!(long.chars().count() > 2_500 && long.chars().count() < SKILL_TEXT_MAX);
        let asked = Skill { title: "Luma guest export".into(), version: Some(3), at: "2026-11-20T12:00:00Z".into(), text: Some(long.clone()) };
        let many: Vec<AgentPart> = (0..20)
            .map(|i| AgentPart { line: format!("Agent {i} (idle)"), jobs: (0..6).map(|j| Job { at: j, goal: "x".repeat(200), site: String::new(), outcome: "done".into(), facts: vec![] }).collect(), reports: vec![], skills: vec![], library: Ok(vec![]) })
            .collect();
        let out = render_history(&many, "the luma export", &[], Some(&asked));
        assert!(out.contains("ask about one agent or with a query]"), "the overview is cut");
        assert!(out.ends_with(&format!("The skill \"Luma guest export\" in full:\n{}", long.trim())), "the skill is not");
    }

    #[test]
    fn export_arguments_are_read_plainly() {
        assert_eq!(export_args(&serde_json::json!({})), ExportArgs { name: String::new(), other_format: None });
        assert_eq!(export_args(&serde_json::json!({"name": "  Scout ", "format": "Markdown"})), ExportArgs { name: "Scout".into(), other_format: None });
        assert_eq!(export_args(&serde_json::json!({"format": ".md"})).other_format, None);
        assert_eq!(export_args(&serde_json::json!({"format": "PDF"})).other_format.as_deref(), Some("pdf"));
        // Wrong types are ignored, not an error.
        assert_eq!(export_args(&serde_json::json!({"name": 7, "format": true})), ExportArgs { name: String::new(), other_format: None });
    }

    #[test]
    fn an_agents_skills_are_one_markdown_file_with_its_brief_then_each_skill() {
        let skills = vec![
            skill("Post a launch thread", 1, "2026-11-24T12:00:00Z", "Write it short."),
            skill("Luma guest export", 3, "2026-11-20T12:00:00Z", "## Where it lives\nlu.ma, the Guests tab.\n```\n# not a heading\n```\n###### deepest"),
            skill("Old one", 2, "", ""),
        ];
        let md = skills_markdown("Scout", "Finds founders on LinkedIn.\nNever posts.", &skills, "25 Nov 2026");
        assert!(md.starts_with("# What Scout learned\n\nSkills this agent wrote from its own work in Smart Jelly. Exported 25 Nov 2026, 3 skills.\n\n## Brief\n\nFinds founders on LinkedIn.\nNever posts.\n"), "{md}");
        let thread = md.find("\n## Post a launch thread\n\nVersion 1, updated 24 Nov 2026, from 1 run. Use it for: post a launch thread for the user. Sites: lu.ma.\n\nWrite it short.\n").expect(&md);
        let luma = md.find("\n## Luma guest export\n\nVersion 3, updated 20 Nov 2026, from 3 runs.").expect(&md);
        assert!(thread < luma, "in the order given (newest first from the server)");
        // The skill's own headings sit under its section; code is left alone.
        assert!(md.contains("\n### Where it lives\nlu.ma, the Guests tab.\n```\n# not a heading\n```\n###### deepest\n"), "{md}");
        // No date, no text: said plainly.
        assert!(md.contains("\n## Old one\n\nVersion 2, from 2 runs."), "{md}");
        assert!(md.contains(&format!("Only the name of this skill is on {}", crate::os_words::here())), "{md}");
        assert!(!md.contains('—') && !md.contains('–'));
        // No brief, one skill.
        let one = skills_markdown("Bowl", " ", &skills[..1], "25 Nov 2026");
        assert!(one.contains("Exported 25 Nov 2026, 1 skill.\n\n## Brief\n\nNo brief.\n"), "{one}");
    }

    fn scratch(tag: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("jelly-skills-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    #[test]
    fn exporting_writes_one_file_per_agent_and_never_over_an_earlier_one() {
        let home = scratch("home");
        let dir = home.join("Downloads").join("Smart Jelly").join("Agent skills");
        let scout = ToExport { name: "Scout".into(), brief: "Finds founders.".into(), skills: vec![skill("Luma guest export", 2, "2026-11-20T12:00:00Z", "Open Guests.")] };
        let (files, said) = export_to(&dir, Some(&home), std::slice::from_ref(&scout), "25 Nov 2026", None);
        assert_eq!(files, vec![dir.join("Scout skills.md")]);
        assert_eq!(said, "DONE: saved what Scout learned (1 skill) as ~/Downloads/Smart Jelly/Agent skills/Scout skills.md. Each is a Markdown file: the agent's brief, then each skill with its version and date. Nothing was sent anywhere.");
        assert!(std::fs::read_to_string(&files[0]).unwrap().contains("## Luma guest export"));
        // Again: a second file beside the first, which is kept.
        let (again, _) = export_to(&dir, Some(&home), std::slice::from_ref(&scout), "25 Nov 2026", Some("pdf"));
        assert_eq!(again, vec![dir.join("Scout skills 2.md")]);
        assert!(dir.join("Scout skills.md").exists());

        // Every agent: one file each with skills; the rest are named.
        let bowl = ToExport { name: "Power/Bowl".into(), brief: String::new(), skills: vec![skill("Reorder", 1, "2026-11-21T12:00:00Z", "x"), skill("Track", 1, "2026-11-22T12:00:00Z", "y")] };
        let idle = ToExport { name: "Writer".into(), brief: String::new(), skills: vec![] };
        let (all, said) = export_to(&dir, Some(&home), &[scout, bowl, idle], "25 Nov 2026", Some("pdf"));
        assert_eq!(all, vec![dir.join("Scout skills 3.md"), dir.join("Power-Bowl skills.md")]);
        assert!(said.starts_with("DONE: saved 2 files in ~/Downloads/Smart Jelly/Agent skills: Scout skills 3.md (1 skill), Power-Bowl skills.md (2 skills)."), "{said}");
        assert!(said.contains(" No skills yet: Writer."), "{said}");
        assert!(said.contains("Markdown only, not pdf"), "{said}");
        assert!(!said.contains('—') && !said.contains('–'));

        // Nothing to export: nothing written, said plainly.
        let empty = scratch("empty");
        let (none, said) = export_to(&empty, None, &[ToExport { name: "Writer".into(), brief: String::new(), skills: vec![] }], "25 Nov 2026", None);
        assert!(none.is_empty() && !empty.exists());
        assert!(said.starts_with("Writer has not written any skills yet."), "{said}");
        let (_, said) = export_to(&empty, None, &[ToExport { name: "A".into(), brief: String::new(), skills: vec![] }, ToExport { name: "B".into(), brief: String::new(), skills: vec![] }], "25 Nov 2026", None);
        assert!(said.starts_with("None of the agents has written a skill yet."), "{said}");
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn an_agent_is_found_by_the_name_the_user_said() {
        let agents = vec![agent("Green Bowl", "idle", "", None), agent("Scout", "idle", "", None)];
        assert_eq!(by_name(&agents, "scout").map(|a| a.name.as_str()), Some("Scout"));
        assert_eq!(by_name(&agents, "green").map(|a| a.name.as_str()), Some("Green Bowl"));
        assert_eq!(by_name(&agents, "bowl").map(|a| a.name.as_str()), Some("Green Bowl"));
        assert!(by_name(&agents, "nobody").is_none());
    }
}
