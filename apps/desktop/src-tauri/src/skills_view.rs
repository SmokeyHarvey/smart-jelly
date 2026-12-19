//! The Skills views.
//!
//! Memory › Skills shows every agent's skills and the person's
//! Studio writing skills. The Skills tab in an agent's side
//! panel shows that agent's only. Agents' skills live on their server
//! (`agents::agent_skills`); they are fetched together, bounded, and kept
//! for a minute. A screen always gets the kept copy at once and a fresh
//! one is fetched behind it, announced as "skills-changed" when it differs
//! (every click instant). Writing skills are folders on this Mac
//! (`skills.rs`). Export reuses the chat's export (`agent_context.rs`).

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager};

use crate::agents::{Agent, AgentSkill};
use crate::storage::Storage;

/// A kept copy younger than this is used as is; older, it is shown and a
/// fresh one fetched behind it.
const FRESH: Duration = Duration::from_secs(60);
/// The most a screen waits on agents' servers when nothing is kept yet.
const WAIT_SECS: u64 = 8;

/// Each agent's skills as last fetched, with when, by agent id.
static KEPT: Mutex<Option<HashMap<String, (Instant, Vec<AgentSkill>)>>> = Mutex::new(None);
static REFRESHING: AtomicBool = AtomicBool::new(false);

/// One skill as both views show it.
#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct SkillCard {
    pub id: String,
    /// The agent that learned it; None for a Studio writing skill.
    pub agent_id: Option<String>,
    pub agent_name: String,
    pub agent_mark: String,
    /// "agent", or a writing skill's kind: taste, voice, pattern, style.
    pub kind: String,
    pub title: String,
    /// What it is for, in the agent's words ("Use it for").
    pub when: String,
    pub sites: Vec<String>,
    pub version: u32,
    pub runs: u32,
    /// Milliseconds; 0 when the server did not say.
    pub updated_ms: i64,
    /// The whole skill, Markdown.
    pub text: String,
    /// Other agents that used it, newest first (skill sharing); the
    /// views show "Used by" only when someone is here.
    pub used_by: Vec<UsedBy>,
    /// The other agent's skill this one was adapted from: "Based on X
    /// from Y".
    pub derived_from: Option<crate::agents::SkillOrigin>,
    /// Where it sits in Memory › Skills: "agent", "writing" (Studio's and
    /// how you write), or one of the person's other ways (`WAYS`).
    pub group: String,
    /// "Your writing", "Your video style": the group as the page names it.
    pub group_label: String,
    /// How many lines a way of the person's holds; 0 for any other skill.
    pub lines: usize,
    /// The apps a skill brought in from another AI app was found in
    /// ("Claude Code", "Codex and Cursor"); empty for any other skill.
    pub from: String,
}

#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct UsedBy {
    pub agent_id: String,
    pub name: String,
    /// Its colour, when this Mac knows the agent.
    pub mark: String,
}

/// An agent with at least one skill, for the filter chips.
#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct AgentCount {
    pub id: String,
    pub name: String,
    pub mark: String,
    pub count: usize,
}

/// Memory › Skills: "Jelly has learned N skills across M agents".
#[derive(Clone, Debug, Serialize, PartialEq, Default)]
pub struct SkillsAll {
    /// Agents' skills newest first, then the writing skills newest first.
    pub skills: Vec<SkillCard>,
    /// Agents with at least one skill, most first.
    pub agents: Vec<AgentCount>,
    /// N: the agents' skills.
    pub agent_skills: usize,
    /// M: agents with at least one.
    pub agents_with_skills: usize,
    pub writing: usize,
    /// The person's ways from How you work other than writing ("Your video
    /// style" and the rest), one each.
    pub yours: usize,
    /// The tab's count: the agents' skills, the writing skills and the ways.
    pub total: usize,
    /// Some agent's skills could not be read just now.
    pub partial: bool,
}

// ---------------------------------------------------------------- shaping

fn one_line(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn ms_of(at: &str) -> i64 {
    chrono::DateTime::parse_from_rfc3339(at.trim()).map(|t| t.timestamp_millis()).unwrap_or(0)
}

fn agent_card(a: &Agent, s: &AgentSkill, all: &[Agent]) -> SkillCard {
    let used_by = s
        .used_by
        .iter()
        .filter(|u| !u.agent_id.is_empty() && u.agent_id != a.id)
        .map(|u| {
            let known = all.iter().find(|x| x.id == u.agent_id);
            UsedBy { agent_id: u.agent_id.clone(), name: known.map(|x| x.name.clone()).unwrap_or_else(|| one_line(&u.agent_name)), mark: known.map(|x| x.mark.clone()).unwrap_or_default() }
        })
        .collect();
    SkillCard {
        id: s.id.clone(),
        agent_id: Some(a.id.clone()),
        agent_name: a.name.clone(),
        agent_mark: a.mark.clone(),
        kind: "agent".into(),
        title: one_line(&s.title),
        when: one_line(&s.when),
        sites: s.sites.clone(),
        version: s.version.max(1),
        runs: s.runs,
        updated_ms: ms_of(&s.updated_at),
        text: s.text.trim().to_string(),
        used_by,
        derived_from: s.derived_from.clone().filter(|d| !d.title.trim().is_empty()),
        group: "agent".into(),
        group_label: String::new(),
        lines: 0,
        from: String::new(),
    }
}

/// Every agent's skills and the writing skills, counted as the screen
/// counts them. Pure, for the tests.
pub(crate) fn shape(agents: &[Agent], have: &HashMap<String, Vec<AgentSkill>>, mut writing: Vec<SkillCard>, ways: Vec<SkillCard>, partial: bool) -> SkillsAll {
    let mut cards: Vec<SkillCard> = Vec::new();
    let mut counts: Vec<(AgentCount, i64)> = Vec::new();
    for a in agents {
        let Some(list) = have.get(&a.id).filter(|l| !l.is_empty()) else { continue };
        let mine: Vec<SkillCard> = list.iter().map(|s| agent_card(a, s, agents)).collect();
        let newest = mine.iter().map(|c| c.updated_ms).max().unwrap_or(0);
        counts.push((AgentCount { id: a.id.clone(), name: a.name.clone(), mark: a.mark.clone(), count: mine.len() }, newest));
        cards.extend(mine);
    }
    cards.sort_by(|x, y| y.updated_ms.cmp(&x.updated_ms));
    // Most skills first; between equals, the one that learned most lately.
    counts.sort_by(|(x, xn), (y, yn)| y.count.cmp(&x.count).then(yn.cmp(xn)).then(x.name.cmp(&y.name)));
    // How you write sits with Studio's writing skills; the other ways
    // follow in WAYS order.
    let (mut written, others): (Vec<SkillCard>, Vec<SkillCard>) = ways.into_iter().partition(|c| c.group == "writing");
    writing.append(&mut written);
    writing.sort_by(|x, y| y.updated_ms.cmp(&x.updated_ms));
    let (n, m, w, o) = (cards.len(), counts.len(), writing.len(), others.len());
    cards.extend(writing);
    cards.extend(others);
    SkillsAll { skills: cards, agents: counts.into_iter().map(|(c, _)| c).collect(), agent_skills: n, agents_with_skills: m, writing: w, yours: o, total: n + w + o, partial }
}

// ---------------------------------------------------------------- the person's ways

const WRITING_LABEL: &str = "Your writing";

/// The person's ways from Memory › How you work, each kind shown as one
/// skill group. Grouped the way How you work tags them
/// (HowYouWork.tsx procedureTag): (group, group label, title, use it for).
pub(crate) const WAYS: [(&str, &str, &str, &str); 7] = [
    ("writing", WRITING_LABEL, "How you write", "Anything Jelly writes as you"),
    ("videos", "Your video style", "How you make videos", "Any video Jelly cuts for you"),
    ("jelly", "Your way with Jelly", "How Jelly helps", "How Jelly answers and helps you"),
    ("preference", "Your preferences", "How you like things done", "Any work Jelly does for you"),
    ("workflow", "Your steps", "How you do recurring work", "Recurring work Jelly does with you"),
    ("routine", "Your routines", "When you do things", "Planning work around your day"),
    ("lesson", "Your corrections", "What Jelly got wrong before", "Not making the same mistake twice"),
];

/// A procedure's group, as How you work tags it.
pub(crate) fn way_group(p: &crate::procedural::Procedure) -> &'static str {
    let scope = p.scope.trim().to_lowercase();
    if scope == crate::procedural::SCOPE_JELLY {
        "jelly"
    } else if scope.starts_with("videos") {
        "videos"
    } else {
        match p.kind.as_str() {
            "style" => "writing",
            "lesson" => "lesson",
            "routine" => "routine",
            "workflow" => "workflow",
            _ => "preference",
        }
    }
}

/// One line of a way: its title, where and with whom, and its detail short.
fn way_line(p: &crate::procedural::Procedure, group: &str) -> String {
    let scope = p.scope.trim();
    let scope = if group == "videos" { scope.get(6..).unwrap_or("").trim_start_matches(|c: char| c == ' ' || c == '·' || c == ':').trim() } else if group == "jelly" { "" } else { scope };
    let mut tags: Vec<String> = Vec::new();
    if !scope.is_empty() {
        tags.push(scope.to_string());
    }
    if let Some(person) = p.person.as_deref().filter(|x| !x.trim().is_empty()) {
        tags.push(format!("with {person}"));
    }
    let mut line = format!("- **{}**", one_line(&p.title).trim_end_matches('.'));
    if !tags.is_empty() {
        line.push_str(&format!(" ({})", tags.join(", ")));
    }
    let body = one_line(&p.body);
    if !body.is_empty() {
        let short: String = body.chars().take(220).collect();
        line.push_str(&format!(": {}{}", short.trim_end(), if body.chars().count() > 220 { "…" } else { "" }));
    }
    line
}

/// The person's active ways, one card per kind that has any. Pure, for the tests.
pub(crate) fn way_cards(procedures: &[crate::procedural::Procedure]) -> Vec<SkillCard> {
    WAYS.iter()
        .filter_map(|(group, label, title, when)| {
            let mine: Vec<&crate::procedural::Procedure> = procedures.iter().filter(|p| p.status == "active" && way_group(p) == *group).collect();
            if mine.is_empty() {
                return None;
            }
            Some(SkillCard {
                id: format!("way-{group}"),
                agent_id: None,
                agent_name: String::new(),
                agent_mark: String::new(),
                kind: "way".into(),
                title: (*title).into(),
                when: (*when).into(),
                sites: Vec::new(),
                version: 1,
                runs: 0,
                updated_ms: mine.iter().map(|p| p.updated_at.max(p.last_seen_at)).max().unwrap_or(0),
                text: mine.iter().map(|p| way_line(p, group)).collect::<Vec<_>>().join("\n"),
                used_by: Vec::new(),
                derived_from: None,
                group: (*group).into(),
                group_label: (*label).into(),
                lines: mine.len(),
                from: String::new(),
            })
        })
        .collect()
}

/// The ways an agent used: the groups of the procedures its reads were
/// handed (procedural::used_by_agent), and for an agent that cut videos
/// before those records were kept, its Edits job cards. Pure, for the tests.
pub(crate) fn ways_used(used: &[crate::procedural::Procedure], turns: &[crate::agents::AgentTurn]) -> Vec<&'static str> {
    let mut out: Vec<&'static str> = used.iter().map(way_group).collect();
    if turns.iter().any(is_edits_job_card) {
        out.push("videos");
    }
    out.sort();
    out.dedup();
    out
}

/// The card an Edits job starts with in the agent's chat: the Worker's own
/// title for it (agent_do.ts, `started.site === "Edits"`).
fn is_edits_job_card(t: &crate::agents::AgentTurn) -> bool {
    t.card.as_ref().is_some_and(|c| c.get("kind").and_then(|k| k.as_str()) == Some("computer") && c.get("title").and_then(|k| k.as_str()) == Some("Editing in Edits"))
}

/// An agent's own skills, then the person's ways it used, by its label
/// (its own skills and only the shared ones that are relevant to it).
pub(crate) fn agent_tab(own: Vec<SkillCard>, ways: Vec<SkillCard>, used: &[&str]) -> Vec<SkillCard> {
    let mut out = own;
    out.extend(ways.into_iter().filter(|c| used.contains(&c.group.as_str())).map(|mut c| {
        c.title = c.group_label.clone();
        c
    }));
    out
}

fn ways_of(storage: &Storage) -> Vec<SkillCard> {
    way_cards(&crate::procedural::active(storage))
}

/// The person's own skills brought in from their other AI apps, shown
/// after the ways, each naming its apps.
pub(crate) fn brought_cards(list: &[crate::bring_in::BroughtSkill]) -> Vec<SkillCard> {
    let mut out: Vec<SkillCard> = list
        .iter()
        .map(|b| SkillCard {
            id: b.id.clone(),
            agent_id: None,
            agent_name: String::new(),
            agent_mark: String::new(),
            kind: "brought".into(),
            title: one_line(&b.title),
            when: use_for(&b.when),
            sites: Vec::new(),
            version: 1,
            runs: 0,
            updated_ms: b.updated_ms,
            text: b.text.trim().to_string(),
            used_by: Vec::new(),
            derived_from: None,
            group: "brought".into(),
            group_label: "From your AI apps".into(),
            lines: 0,
            from: crate::bring_in::and_list(&b.from),
        })
        .collect();
    out.sort_by(|x, y| x.title.to_lowercase().cmp(&y.title.to_lowercase()));
    out
}

fn brought_of(storage: &Storage) -> Vec<SkillCard> {
    brought_cards(&crate::bring_in::kept_skills(storage))
}

/// The ways as one Markdown file (Export all), each under its name.
fn ways_markdown(cards: &[SkillCard], today: &str) -> String {
    let mut out = format!("# How you work\n\nWhat Smart Jelly learned about how you work. Exported {today}.\n");
    for c in cards {
        out.push_str(&format!("\n## {}\n\nUse it for: {}.\n\n{}\n", c.title, c.when, c.text));
    }
    out
}

/// An agent's skills, newest first. Pure, for the tests.
pub(crate) fn cards_of(agent: &Agent, list: &[AgentSkill], all: &[Agent]) -> Vec<SkillCard> {
    let mut out: Vec<SkillCard> = list.iter().map(|s| agent_card(agent, s, all)).collect();
    out.sort_by(|x, y| y.updated_ms.cmp(&x.updated_ms));
    out
}

/// A field of SKILL.md's frontmatter, as written by `skills.rs` (a YAML
/// double-quoted string or a bare word).
fn front(md: &str, key: &str) -> String {
    let Some(rest) = md.strip_prefix("---\n") else { return String::new() };
    let head = rest.split("\n---").next().unwrap_or("");
    let Some(v) = head.lines().find_map(|l| l.strip_prefix(&format!("{key}:"))) else { return String::new() };
    let v = v.trim();
    match v.strip_prefix('"').and_then(|x| x.strip_suffix('"')) {
        Some(inner) => inner.replace("\\\"", "\"").replace("\\\\", "\\"),
        None => v.to_string(),
    }
}

/// SKILL.md as the view reads it: no frontmatter, and not the title and
/// description again (the page shows those above the text).
fn writing_text(md: &str, title: &str, description: &str) -> String {
    let body = md.strip_prefix("---\n").and_then(|rest| rest.find("\n---\n").map(|i| &rest[i + 5..])).unwrap_or(md).trim_start();
    let mut body = body;
    if let Some((first, rest)) = body.split_once('\n') {
        if first.trim().strip_prefix("# ").is_some_and(|h| h.trim().eq_ignore_ascii_case(title.trim())) {
            body = rest.trim_start();
        }
    }
    if !description.trim().is_empty() {
        if let Some(rest) = body.strip_prefix(description.trim()) {
            body = rest.trim_start();
        }
    }
    body.trim().to_string()
}

/// "Use when drafting a post you would save." read as what it is for:
/// "Drafting a post you would save".
fn use_for(description: &str) -> String {
    let d = one_line(description);
    let d = ["Use this skill when ", "Use when ", "Use it when "].iter().find_map(|p| d.strip_prefix(p)).unwrap_or(&d).trim_end_matches('.').trim();
    let mut c = d.chars();
    match c.next() {
        Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
        None => String::new(),
    }
}

/// A Studio writing skill as a card. Pure, for the tests.
pub(crate) fn writing_card(row: &crate::skills::SkillRow, skill_md: &str) -> SkillCard {
    let description = front(skill_md, "description");
    SkillCard {
        id: row.id.clone(),
        agent_id: None,
        agent_name: String::new(),
        agent_mark: String::new(),
        kind: row.kind.clone(),
        title: one_line(&row.name),
        when: use_for(&description),
        sites: Vec::new(),
        version: row.version.max(1) as u32,
        runs: 0,
        updated_ms: row.updated_at,
        text: writing_text(skill_md, &row.name, &description),
        used_by: Vec::new(),
        derived_from: None,
        group: "writing".into(),
        group_label: WRITING_LABEL.into(),
        lines: 0,
        from: String::new(),
    }
}

fn writing_cards(storage: &Storage) -> Vec<SkillCard> {
    let root = crate::skills::skills_dir();
    crate::skills::list(storage)
        .iter()
        .map(|r| writing_card(r, &crate::skills::read(storage, &root, &r.id).map(|f| f.skill_md).unwrap_or_default()))
        .collect()
}

/// What an older server's agent wrote, read from its chat on this Mac.
fn from_chat(storage: &Storage, agent_id: &str) -> Vec<AgentSkill> {
    crate::agent_context::skills_from_turns(&crate::agents::kept_turns(storage, agent_id))
        .into_iter()
        .map(|s| AgentSkill {
            id: format!("chat-{}", s.title.to_lowercase().split_whitespace().collect::<Vec<_>>().join("-")),
            title: s.title,
            when: String::new(),
            sites: Vec::new(),
            version: s.version.unwrap_or(1),
            runs: 1,
            updated_at: s.at,
            text: s.text.unwrap_or_default(),
            used_by: Vec::new(),
            derived_from: None,
        })
        .collect()
}

// ---------------------------------------------------------------- fetching

/// The agents as last fetched, else fetched now (bounded).
fn known_agents(app: &AppHandle) -> Option<Vec<Agent>> {
    crate::agents::last_agents().or_else(|| crate::agents::wait(crate::agents::agents_list(app.clone()), WAIT_SECS).and_then(Result::ok))
}

/// The agents' skills from their servers, together and bounded. Never
/// called holding a lock. An agent missing from the answer could not be
/// read just now.
fn fetch(app: &AppHandle, ids: Vec<String>) -> HashMap<String, Vec<AgentSkill>> {
    let mut out = HashMap::new();
    if ids.is_empty() {
        return out;
    }
    let got = crate::agents::wait(
        async move { futures::future::join_all(ids.into_iter().map(|id| async move { (id.clone(), crate::agents::agent_skills(id).await) })).await },
        WAIT_SECS,
    );
    for (id, r) in got.unwrap_or_default() {
        match r {
            Ok(Some(list)) => {
                out.insert(id, list);
            }
            Ok(None) => {
                // No account: the skills it wrote on this computer
                // (local_skills.rs), then any its chat holds.
                let storage = app.state::<Storage>();
                let mut list = crate::local_skills::of(&storage, &id);
                for s in from_chat(&storage, &id) {
                    if !list.iter().any(|l| l.title.eq_ignore_ascii_case(&s.title)) {
                        list.push(s);
                    }
                }
                out.insert(id, list);
            }
            Err(e) => println!("[skills_view] skills of {id}: {e}"),
        }
    }
    out
}

/// An agent wrote or rewrote a skill on this computer: its kept copy is
/// dropped and the screens read again.
pub(crate) fn changed(app: &AppHandle, agent_id: &str) {
    if let Some(map) = KEPT.lock().unwrap().as_mut() {
        map.remove(agent_id);
    }
    let _ = app.emit("skills-changed", serde_json::json!({ "id": agent_id, "ok": true }));
}

/// Kept for the next screen; returns whether anything differs from before.
fn keep(got: &HashMap<String, Vec<AgentSkill>>) -> bool {
    let mut kept = KEPT.lock().unwrap();
    let map = kept.get_or_insert_with(HashMap::new);
    let mut changed = false;
    for (id, list) in got {
        changed |= map.get(id).map(|(_, old)| old != list).unwrap_or(true);
        map.insert(id.clone(), (Instant::now(), list.clone()));
    }
    changed
}

/// What is kept for these agents, whether any of it is old, and which
/// agents have nothing kept.
fn kept_for(ids: &[String]) -> (HashMap<String, Vec<AgentSkill>>, bool, Vec<String>) {
    let kept = KEPT.lock().unwrap();
    let mut have = HashMap::new();
    let mut stale = false;
    let mut missing = Vec::new();
    for id in ids {
        match kept.as_ref().and_then(|k| k.get(id)) {
            Some((at, list)) => {
                stale |= at.elapsed() > FRESH;
                have.insert(id.clone(), list.clone());
            }
            None => missing.push(id.clone()),
        }
    }
    (have, stale, missing)
}

/// A fresh copy fetched off the screen's path, once at a time; the screens
/// are told when it differs.
fn refresh_behind(app: &AppHandle) {
    if REFRESHING.swap(true, Ordering::SeqCst) {
        return;
    }
    let app = app.clone();
    std::thread::spawn(move || {
        let agents = crate::agents::wait(crate::agents::agents_list(app.clone()), WAIT_SECS).and_then(Result::ok).or_else(crate::agents::last_agents).unwrap_or_default();
        let got = fetch(&app, agents.iter().map(|a| a.id.clone()).collect());
        if keep(&got) {
            let _ = app.emit("skills-changed", serde_json::json!({ "id": "agents", "ok": true }));
        }
        REFRESHING.store(false, Ordering::SeqCst);
    });
}

/// The skills of these agents: kept, fetched for those with nothing kept,
/// refreshed behind when old. Returns them and whether some are missing.
fn skills_for(app: &AppHandle, agents: &[Agent]) -> (HashMap<String, Vec<AgentSkill>>, bool) {
    let ids: Vec<String> = agents.iter().map(|a| a.id.clone()).collect();
    let (mut have, stale, missing) = kept_for(&ids);
    if !missing.is_empty() {
        let got = fetch(app, missing);
        keep(&got);
        have.extend(got);
    }
    if stale {
        refresh_behind(app);
    }
    let partial = ids.iter().any(|id| !have.contains_key(id));
    (have, partial)
}

// ---------------------------------------------------------------- commands

const COULD_NOT_READ: &str = "Smart Jelly couldn't read the skills just now. Check your connection and try again.";

/// Memory › Skills: every agent's skills and the writing skills.
#[tauri::command(async)]
pub fn skills_all(app: AppHandle) -> Result<SkillsAll, String> {
    let writing = writing_cards(&app.state::<Storage>());
    let mut ways = ways_of(&app.state::<Storage>());
    ways.extend(brought_of(&app.state::<Storage>()));
    crate::bring_in::share_if_behind(&app);
    let Some(agents) = known_agents(&app) else {
        return Ok(shape(&[], &HashMap::new(), writing, ways, true));
    };
    let (have, partial) = skills_for(&app, &agents);
    Ok(shape(&agents, &have, writing, ways, partial))
}

/// An agent's side panel › Skills: that agent's only.
#[tauri::command(async)]
pub fn skills_of_agent(app: AppHandle, agent_id: String) -> Result<Vec<SkillCard>, String> {
    let all = known_agents(&app).unwrap_or_default();
    let agent = all.iter().find(|a| a.id == agent_id).cloned().ok_or_else(|| COULD_NOT_READ.to_string())?;
    let (have, _) = skills_for(&app, std::slice::from_ref(&agent));
    let list = have.get(&agent.id).ok_or_else(|| COULD_NOT_READ.to_string())?;
    let storage = app.state::<Storage>();
    let used = ways_used(&crate::procedural::used_by_agent(&storage, &agent.id), &crate::agents::kept_turns(&storage, &agent.id));
    Ok(agent_tab(cards_of(&agent, list, &all), ways_of(&storage), &used))
}

fn find_agent_skill(app: &AppHandle, agent_id: &str, skill_id: &str) -> Result<(Agent, AgentSkill), String> {
    let agent = known_agents(app).and_then(|l| l.into_iter().find(|a| a.id == agent_id)).ok_or_else(|| COULD_NOT_READ.to_string())?;
    let (have, _) = skills_for(app, std::slice::from_ref(&agent));
    let skill = have.get(agent_id).and_then(|l| l.iter().find(|s| s.id == skill_id).cloned()).ok_or("This skill is no longer there. It may have been replaced by a newer version.")?;
    Ok((agent, skill))
}

/// One skill's whole text: an agent's (`agent_id`) or a writing skill's.
#[tauri::command(async)]
pub fn skill_text(app: AppHandle, agent_id: Option<String>, skill_id: String) -> Result<String, String> {
    match agent_id {
        Some(a) => find_agent_skill(&app, &a, &skill_id).map(|(_, s)| s.text),
        None if skill_id.starts_with("way-") => ways_of(&app.state::<Storage>()).into_iter().find(|c| c.id == skill_id).map(|c| c.text).ok_or_else(|| GONE.to_string()),
        None if skill_id.starts_with("imp-") => brought_of(&app.state::<Storage>()).into_iter().find(|c| c.id == skill_id).map(|c| c.text).ok_or_else(|| GONE.to_string()),
        None => {
            let storage = app.state::<Storage>();
            let row = crate::skills::list(&storage).into_iter().find(|r| r.id == skill_id).ok_or(GONE)?;
            let md = crate::skills::read(&storage, &crate::skills::skills_dir(), &skill_id).map(|f| f.skill_md).map_err(|_| "Smart Jelly couldn't open this skill. Try again.".to_string())?;
            Ok(writing_card(&row, &md).text)
        }
    }
}

const GONE: &str = "This skill is no longer there.";

fn today() -> String {
    chrono::Local::now().format("%-d %b %Y").to_string()
}

/// "Ship a Windows fix.md", safe as a file name.
fn file_name(title: &str, ext: &str) -> String {
    let clean: String = one_line(title).chars().map(|c| if matches!(c, '/' | ':' | '\\') { '-' } else { c }).collect();
    let clean = clean.trim().trim_start_matches('.').to_string();
    format!("{}{ext}", if clean.is_empty() { "Skill".to_string() } else { clean })
}

/// The writing skills as one file: each SKILL.md under its name.
fn writing_markdown(cards: &[SkillCard], today: &str) -> String {
    let mut out = format!("# Your writing skills\n\nWhat Smart Jelly learned from your writing in Studio. Exported {today}, {} skill{}.\n", cards.len(), if cards.len() == 1 { "" } else { "s" });
    for c in cards {
        out.push_str(&format!("\n## {}\n\n", c.title));
        if !c.when.is_empty() {
            out.push_str(&format!("Use it for: {}.\n\n", c.when));
        }
        out.push_str(&nest(&c.text));
        out.push('\n');
    }
    out
}

/// A skill's own headings one level down, under its section.
fn nest(text: &str) -> String {
    let mut fenced = false;
    text.lines()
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

const SAVE_FAILED: &str = crate::app_paths::SAVE_TO_DOWNLOADS_FAILED;
const WHERE: &str = "Downloads, Smart Jelly, Agent skills";

fn reveal(path: &std::path::Path) {
    #[cfg(not(windows))]
    let _ = std::process::Command::new("/usr/bin/open").arg("-R").arg(path).spawn();
    #[cfg(windows)]
    crate::win_shell::reveal(path);
}

/// Export all: one Markdown file per agent with skills, and one
/// for the writing skills, in ~/Downloads/Smart Jelly/Agent skills, shown
/// in Finder. Fresh from the servers; a kept copy where one is slow.
#[tauri::command(async)]
pub fn skills_export_all(app: AppHandle) -> Result<String, String> {
    let dir = crate::agent_context::export_dir().ok_or(SAVE_FAILED)?;
    let agents = known_agents(&app).unwrap_or_default();
    let ids: Vec<String> = agents.iter().map(|a| a.id.clone()).collect();
    let got = fetch(&app, ids.clone());
    keep(&got);
    let (have, _, _) = kept_for(&ids);
    let to_export: Vec<crate::agent_context::ToExport> = agents
        .iter()
        .filter_map(|a| have.get(&a.id).filter(|l| !l.is_empty()).map(|l| crate::agent_context::ToExport { name: a.name.clone(), brief: a.brief.clone(), skills: l.clone() }))
        .collect();
    let today = today();
    let (mut files, _) = crate::agent_context::export_to(&dir, dirs::home_dir().as_deref(), &to_export, &today, None);
    let writing = writing_cards(&app.state::<Storage>());
    if !writing.is_empty() {
        match crate::agent_context::write_new(&dir, "Your writing skills.md", &writing_markdown(&writing, &today)) {
            Ok(p) => files.push(p),
            Err(e) => println!("[skills_view] writing skills: {e}"),
        }
    }
    let ways = ways_of(&app.state::<Storage>());
    if !ways.is_empty() {
        match crate::agent_context::write_new(&dir, "How you work.md", &ways_markdown(&ways, &today)) {
            Ok(p) => files.push(p),
            Err(e) => println!("[skills_view] ways: {e}"),
        }
    }
    if files.is_empty() {
        return Err(if to_export.is_empty() && writing.is_empty() && ways.is_empty() { "No skills to export yet.".to_string() } else { SAVE_FAILED.to_string() });
    }
    reveal(&files[0]);
    Ok(format!("Saved {} file{} in {WHERE}.", files.len(), if files.len() == 1 { "" } else { "s" }))
}

/// Export on one skill: it alone, as one Markdown file, shown in Finder.
#[tauri::command(async)]
pub fn skill_export(app: AppHandle, agent_id: Option<String>, skill_id: String) -> Result<String, String> {
    let dir = crate::agent_context::export_dir().ok_or(SAVE_FAILED)?;
    let (name, text) = match agent_id {
        Some(a) => {
            let (agent, skill) = find_agent_skill(&app, &a, &skill_id)?;
            (file_name(&skill.title, ".md"), crate::agent_context::skills_markdown(&agent.name, &agent.brief, std::slice::from_ref(&skill), &today()))
        }
        None if skill_id.starts_with("way-") => {
            let card = ways_of(&app.state::<Storage>()).into_iter().find(|c| c.id == skill_id).ok_or(GONE)?;
            (file_name(&card.title, ".md"), ways_markdown(std::slice::from_ref(&card), &today()))
        }
        None if skill_id.starts_with("imp-") => {
            let card = brought_of(&app.state::<Storage>()).into_iter().find(|c| c.id == skill_id).ok_or(GONE)?;
            (file_name(&card.title, ".md"), format!("# {}\n\nUse it for: {}. From {}.\n\n{}\n", card.title, card.when, card.from, card.text))
        }
        None => {
            let storage = app.state::<Storage>();
            let row = crate::skills::list(&storage).into_iter().find(|r| r.id == skill_id).ok_or(GONE)?;
            let md = crate::skills::read(&storage, &crate::skills::skills_dir(), &skill_id).map(|f| f.skill_md).map_err(|_| "Smart Jelly couldn't open this skill. Try again.".to_string())?;
            (file_name(&row.name, ".md"), md)
        }
    };
    let path = crate::agent_context::write_new(&dir, &name, &text).map_err(|e| {
        println!("[skills_view] export {skill_id}: {e}");
        SAVE_FAILED.to_string()
    })?;
    reveal(&path);
    Ok(format!("Saved as {} in {WHERE}.", path.file_name().map(|f| f.to_string_lossy().to_string()).unwrap_or(name)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn agent(id: &str, name: &str) -> Agent {
        Agent {
            id: id.into(),
            name: name.into(),
            mark: "#36c5f0".into(),
            may_google: false,
            may_inbox: false,
            may_card: false,
            may_memory: false,
            agent_email: None,
            state: "idle".into(),
            last_line: None,
            last_at: None,
            created_at: String::new(),
            updated_at: String::new(),
            brief: String::new(),
        }
    }

    fn skill(id: &str, title: &str, day: u32) -> AgentSkill {
        AgentSkill {
            id: id.into(),
            title: title.into(),
            when: "A bug report about the Windows app".into(),
            sites: vec!["github.com".into()],
            version: 3,
            runs: 7,
            updated_at: format!("2026-11-{day:02}T10:00:00Z"),
            text: "## When to use it\n\nA bug report.".into(),
            used_by: Vec::new(),
            derived_from: None,
        }
    }

    fn row(id: &str, name: &str, updated: i64) -> crate::skills::SkillRow {
        crate::skills::SkillRow {
            id: id.into(),
            kind: "taste".into(),
            name: name.into(),
            folder: id.into(),
            source: Default::default(),
            version: 2,
            posts: 40,
            compiled_at: updated,
            updated_at: updated,
            compiling: false,
        }
    }

    #[test]
    fn all_skills_are_counted_as_the_board_counts_them() {
        let agents = vec![agent("a", "Code Helper"), agent("b", "Reels Editor"), agent("c", "Order food"), agent("d", "Slow one")];
        let mut have = HashMap::new();
        have.insert("a".to_string(), vec![skill("a1", "Ship a Windows fix", 23), skill("a2", "Make a staging build", 24)]);
        have.insert("b".to_string(), vec![skill("b1", "Cut a product reel", 25)]);
        have.insert("c".to_string(), Vec::new());
        let writing = vec![writing_card(&row("taste", "Taste", 5), ""), writing_card(&row("voice", "Voice", 9), "")];
        let all = shape(&agents, &have, writing, Vec::new(), true);
        // "Jelly has learned 3 skills across 2 agents"; the tab counts 5.
        assert_eq!((all.agent_skills, all.agents_with_skills, all.writing, all.total), (3, 2, 2, 5));
        assert!(all.partial);
        // Newest first, agents' before the writing skills.
        let titles: Vec<&str> = all.skills.iter().map(|s| s.title.as_str()).collect();
        assert_eq!(titles, ["Cut a product reel", "Make a staging build", "Ship a Windows fix", "Voice", "Taste"]);
        // Chips: most skills first; an agent with none has no chip.
        let chips: Vec<(&str, usize)> = all.agents.iter().map(|c| (c.name.as_str(), c.count)).collect();
        assert_eq!(chips, [("Code Helper", 2), ("Reels Editor", 1)]);
        let first = &all.skills[0];
        assert_eq!((first.agent_id.as_deref(), first.agent_name.as_str(), first.kind.as_str()), (Some("b"), "Reels Editor", "agent"));
        assert!(first.used_by.is_empty());
        assert_eq!(all.skills[3].agent_id, None);
    }

    #[test]
    fn equal_counts_put_the_agent_that_learned_lately_first() {
        let agents = vec![agent("l", "LinkedIn Outreach"), agent("x", "X Content Research")];
        let mut have = HashMap::new();
        have.insert("l".to_string(), vec![skill("l1", "Write a note", 20)]);
        have.insert("x".to_string(), vec![skill("x1", "Find topics", 25)]);
        let all = shape(&agents, &have, Vec::new(), Vec::new(), false);
        assert_eq!(all.agents.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(), ["X Content Research", "LinkedIn Outreach"]);
        assert!(!all.partial);
    }

    #[test]
    fn shared_skills_name_who_used_them_and_where_they_came_from() {
        let agents = vec![agent("a", "Code Helper"), agent("b", "Reels Editor")];
        let mut s = skill("a1", "Ship a Windows fix", 23);
        s.used_by = vec![
            crate::agents::SkillUse { agent_id: "b".into(), agent_name: "Old name".into(), at: String::new() },
            crate::agents::SkillUse { agent_id: "gone".into(), agent_name: "Morning report".into(), at: String::new() },
            crate::agents::SkillUse { agent_id: "a".into(), agent_name: "Code Helper".into(), at: String::new() },
        ];
        s.derived_from = Some(crate::agents::SkillOrigin { agent_id: "b".into(), agent_name: "Reels Editor".into(), skill_id: "r1".into(), title: "Cut a product reel".into(), version: 4 });
        let card = &cards_of(&agents[0], &[s], &agents)[0];
        // Known agents by their name and colour now; one this Mac does not
        // know by the name the server gave; never the skill's own agent.
        let who: Vec<(&str, &str)> = card.used_by.iter().map(|u| (u.name.as_str(), u.mark.as_str())).collect();
        assert_eq!(who, [("Reels Editor", "#36c5f0"), ("Morning report", "")]);
        assert_eq!(card.derived_from.as_ref().map(|d| d.title.as_str()), Some("Cut a product reel"));
        // An older server says neither.
        let old: AgentSkill = serde_json::from_str(r#"{"id":"x","title":"Old"}"#).unwrap();
        assert!(old.used_by.is_empty() && old.derived_from.is_none());
    }

    #[test]
    fn no_skills_anywhere_is_an_empty_page_not_an_error() {
        let all = shape(&[agent("a", "Code Helper")], &HashMap::new(), Vec::new(), Vec::new(), false);
        assert_eq!((all.total, all.agents.len(), all.skills.len()), (0, 0, 0));
    }

    #[test]
    fn one_agents_skills_are_its_own_newest_first() {
        let a = agent("a", "Code Helper");
        let cards = cards_of(&a, &[skill("old", "Fix a failing test", 2), skill("new", "Make a staging build", 24)], std::slice::from_ref(&a));
        assert_eq!(cards.iter().map(|c| c.id.as_str()).collect::<Vec<_>>(), ["new", "old"]);
        assert_eq!((cards[0].version, cards[0].runs, cards[0].when.as_str()), (3, 7, "A bug report about the Windows app"));
        assert_eq!(cards[0].updated_ms, ms_of("2026-11-24T10:00:00Z"));
        assert!(cards[0].updated_ms > 0);
    }

    #[test]
    fn a_writing_skill_reads_without_its_frontmatter_or_title_again() {
        let md = "---\nname: taste\ndescription: \"Use when drafting a post you would \\\"save\\\".\"\nkind: taste\nversion: 2\n---\n\n# Taste\n\nUse when drafting a post you would \"save\".\n\n## What you like\n\n- Short, plain sentences\n";
        let card = writing_card(&row("taste", "Taste", 1_700_000_000_000), md);
        assert_eq!(card.when, "Drafting a post you would \"save\"");
        assert_eq!(card.text, "## What you like\n\n- Short, plain sentences");
        assert_eq!((card.kind.as_str(), card.version, card.updated_ms), ("taste", 2, 1_700_000_000_000));
    }

    fn way(id: &str, kind: &str, scope: &str, title: &str, body: &str, updated: i64) -> crate::procedural::Procedure {
        crate::procedural::Procedure {
            id: id.into(),
            kind: kind.into(),
            scope: scope.into(),
            person_id: None,
            person: None,
            title: title.into(),
            body: body.into(),
            steps: Vec::new(),
            trigger: String::new(),
            confidence: "confirmed".into(),
            status: "active".into(),
            origin: "learned".into(),
            support: 3,
            against: 0,
            days_seen: 3,
            uses: 0,
            last_used_at: None,
            first_seen_at: 1,
            last_seen_at: updated,
            updated_at: updated,
            retired_reason: None,
            embedding: None,
        }
    }

    fn turn(card: serde_json::Value) -> crate::agents::AgentTurn {
        serde_json::from_value(serde_json::json!({ "id": "t", "role": "agent", "text": "On it.", "card": card, "at": "2026-11-20T10:00:00Z" })).unwrap()
    }

    #[test]
    fn each_kind_of_how_you_work_is_one_skill_in_its_group() {
        let mut retired = way("r", "preference", "", "Old rule", "", 9);
        retired.status = "retired".into();
        let all = vec![
            way("v1", "style", "videos · Instagram", "Reels for Instagram: 20 to 30 seconds", "The strongest line in the first 3 seconds, captions low", 50),
            way("v2", "style", "videos", "One cut per sentence.", "", 40),
            way("w1", "style", "Slack", "Three lowercase lines, no greeting", "", 30),
            way("j1", "preference", "jelly", "Answers in short bullets", "", 20),
            way("p1", "preference", "", "Reviews code in the evening", "", 10),
            retired,
        ];
        let cards = way_cards(&all);
        let groups: Vec<(&str, &str, &str, usize)> = cards.iter().map(|c| (c.group.as_str(), c.group_label.as_str(), c.title.as_str(), c.lines)).collect();
        assert_eq!(
            groups,
            [("writing", "Your writing", "How you write", 1), ("videos", "Your video style", "How you make videos", 2), ("jelly", "Your way with Jelly", "How Jelly helps", 1), ("preference", "Your preferences", "How you like things done", 1)]
        );
        let video = &cards[1];
        assert_eq!(video.id, "way-videos");
        assert_eq!(video.updated_ms, 50);
        assert_eq!(video.agent_id, None);
        assert_eq!(video.text, "- **Reels for Instagram: 20 to 30 seconds** (Instagram): The strongest line in the first 3 seconds, captions low\n- **One cut per sentence**");
        assert_eq!(cards[0].text, "- **Three lowercase lines, no greeting** (Slack)");
        assert_eq!(cards[2].text, "- **Answers in short bullets**");
        // Nothing learned of a kind: no card for it.
        assert!(way_cards(&[]).is_empty());
    }

    #[test]
    fn memory_skills_count_the_ways_and_keep_how_you_write_with_studio() {
        let agents = vec![agent("b", "Reels Editor")];
        let mut have = HashMap::new();
        have.insert("b".to_string(), vec![skill("b1", "Research Instagram reels", 25)]);
        let ways = way_cards(&[way("v1", "style", "videos", "Short reels", "", 5), way("w1", "style", "", "Plain words", "", 7)]);
        let all = shape(&agents, &have, vec![writing_card(&row("taste", "Taste", 9), "")], ways, false);
        assert_eq!((all.agent_skills, all.writing, all.yours, all.total), (1, 2, 1, 4));
        let order: Vec<(&str, &str)> = all.skills.iter().map(|s| (s.group.as_str(), s.title.as_str())).collect();
        assert_eq!(order, [("agent", "Research Instagram reels"), ("writing", "Taste"), ("writing", "How you write"), ("videos", "How you make videos")]);
    }

    #[test]
    fn an_agents_tab_shows_only_the_ways_the_records_show_it_used() {
        let reels = agent("b", "Reels Editor");
        let own = cards_of(&reels, &[skill("b1", "Research Instagram reels", 25)], std::slice::from_ref(&reels));
        let ways = way_cards(&[way("v1", "style", "videos", "Short reels", "", 5), way("w1", "style", "", "Plain words", "", 7), way("p1", "preference", "", "Mornings", "", 3)]);
        // A video way handed to its Edits job, recorded for it.
        let used = ways_used(&[way("v1", "style", "videos · YouTube", "x", "", 1)], &[]);
        assert_eq!(used, ["videos"]);
        let tab = agent_tab(own.clone(), ways.clone(), &used);
        assert_eq!(tab.iter().map(|c| c.title.as_str()).collect::<Vec<_>>(), ["Research Instagram reels", "Your video style"]);
        // Edits work from before those records: its Edits job card.
        let edits = turn(serde_json::json!({ "kind": "computer", "title": "Editing in Edits", "sub": "a reel", "status": "working" }));
        assert_eq!(ways_used(&[], &[edits]), ["videos"]);
        // A browser job's card, or no record at all: only its own skills.
        let browse = turn(serde_json::json!({ "kind": "computer", "title": "instagram.com", "status": "working" }));
        let none = ways_used(&[], &[browse]);
        assert!(none.is_empty());
        assert_eq!(agent_tab(own, ways, &none).len(), 1);
    }

    #[test]
    fn the_writing_file_nests_each_skill_under_its_name() {
        let mut c = writing_card(&row("voice", "Voice", 1), "");
        c.text = "## What you avoid\n\n- Hype words".into();
        c.when = "Anything Jelly writes as you".into();
        let md = writing_markdown(&[c], "25 Nov 2026");
        assert!(md.starts_with("# Your writing skills\n"));
        assert!(md.contains("\n## Voice\n\nUse it for: Anything Jelly writes as you.\n\n### What you avoid\n"));
        assert_eq!(file_name("Ship: a fix/now", ".md"), "Ship- a fix-now.md");
        assert_eq!(file_name("  ", ".md"), "Skill.md");
    }
}
