//! An agent's own skills on this computer, for the build with no account:
//! one short document per kind of task it does for the person, written by
//! the person's own AI from a finished run, and read again at the next
//! run's start. The server keeps them the same way for the main app
//! (task_skills.ts); this is its writer, ported (owner, 2026-12-10: yes to
//! "agents save a skill after a job ... it would show in the existing
//! Skills tab and get used next time").
//!
//! Kept in the encrypted database, per agent. The Skills tab reads them
//! through skills_view.rs.

use crate::agents::AgentSkill;
use crate::storage::Storage;
use serde_json::Value;
use tauri::{AppHandle, Emitter, Manager};

/// A run is looked at for a skill only when it used the browser this
/// many times; the writer still says when it taught nothing.
const MIN_STEPS: usize = 3;
const SKILLS_MAX: usize = 30;
const TEXT_MAX: usize = 4_000;
/// The skills in full at a run's start, newest first, up to this much.
const PROMPT_MAX: usize = 16_000;
const PURPOSE: &str = "agent_skill_write";

const WRITE_SYSTEM: &str = crate::named_prompt!("local_skills.write", "You keep an agent's own skills: one short document per kind of task it does for one person, so the next run goes straight to the result instead of working it out again.\nBelow is one run the agent has just finished: what was asked, how it ended, and every browser step with the page it was on and whether the page changed.\nFirst decide whether it taught something worth keeping for next time: a route that worked, a dead end, a sign-in or choice the person made, a change they asked for. A run that only opened a page or two and read them, or was stopped before it began, is not that: then answer exactly {\"done\": false}.\nOtherwise write the skill for this kind of task. When one of YOUR SKILLS is the same kind of task, rewrite that one (give its id) with what this run adds; otherwise write a new one (id null).\nWrite it as markdown with these parts, each short and concrete:\n## Where it lives: the site(s), the account to use, the exact pages by their full addresses.\n## The route: numbered steps that worked, with the exact buttons, menus and links by their visible names, and what each step should show.\n## What does not work: each dead end this run hit (a click that changed nothing, a page with no data, a wrong menu, a sign-in the browser could not do) and what to do instead.\n## Done when: how to tell the task is complete, and what to hand back.\nFacts from this run only; never the person's private data (no codes, passwords, card numbers, message bodies, other people's addresses). The account the person chose for a site may be named. No guesses. Plain words, no filler.\nAnswer JSON only: {\"id\": \"existing id or null\", \"title\": \"a few words naming the task\", \"when\": \"one line: the requests this skill is for\", \"sites\": [\"host\"], \"text\": \"the markdown\"}");

fn key(agent_id: &str) -> String {
    format!("agent_skills_{agent_id}")
}

/// The agent's skills, newest first.
pub(crate) fn of(storage: &Storage, agent_id: &str) -> Vec<AgentSkill> {
    serde_json::from_str(&storage.get_string_setting(&key(agent_id), "[]")).unwrap_or_default()
}

fn put(storage: &Storage, agent_id: &str, skills: &[AgentSkill]) {
    storage.set_string_setting(&key(agent_id), &serde_json::to_string(skills).unwrap_or_else(|_| "[]".into()));
}

/// Skills that came in a chat as cards (carried from an account,
/// carry_from_pro.rs `add_skills`) and are not kept here yet: they count as
/// the agent's own, so a run starts from them too.
fn from_chat(storage: &Storage, agent_id: &str, have: &[AgentSkill]) -> Vec<AgentSkill> {
    crate::agent_context::skills_from_turns(&crate::agents::kept_turns(storage, agent_id))
        .into_iter()
        .filter_map(|c| {
            let text = c.text?.trim().to_string();
            (!text.is_empty() && !have.iter().any(|h| h.title.eq_ignore_ascii_case(c.title.trim()))).then(|| AgentSkill {
                id: chat_id(agent_id, &c.title),
                title: c.title.trim().to_string(),
                when: c.title.trim().to_string(),
                sites: Vec::new(),
                version: c.version.unwrap_or(1),
                runs: 1,
                updated_at: c.at.clone(),
                text: text.chars().take(TEXT_MAX).collect(),
                used_by: Vec::new(),
                derived_from: None,
            })
        })
        .collect()
}

/// A chat skill's id: the same every time for the same title.
fn chat_id(agent_id: &str, title: &str) -> String {
    use sha2::{Digest, Sha256};
    let h = Sha256::digest(format!("{agent_id}:{}", title.trim().to_lowercase()).as_bytes());
    format!("c{}", h.iter().take(4).map(|b| format!("{b:02x}")).collect::<String>())
}

/// Every skill the agent has: kept here, then any from its chat.
pub(crate) fn all_of(storage: &Storage, agent_id: &str) -> Vec<AgentSkill> {
    let mut out = of(storage, agent_id);
    let more = from_chat(storage, agent_id, &out);
    out.extend(more);
    out
}

/// A skill a run may read in full by its id: any agent's on this computer,
/// or one brought in from the person's other AI apps (bring_in.rs). With
/// whose it is, for the run's words and its job log: (agent id, words).
pub(crate) fn find_to_read(storage: &Storage, id: &str) -> Option<(Option<String>, String, AgentSkill)> {
    let id = id.trim();
    if id.is_empty() {
        return None;
    }
    if let Some(found) = crate::local_agents::kept(storage).into_iter().find_map(|a| all_of(storage, &a.id).into_iter().find(|s| s.id == id).map(|s| (Some(a.id.clone()), format!("{}'s skill", a.name), s))) {
        return Some(found);
    }
    crate::bring_in::kept_skills(storage).into_iter().find(|b| b.id == id).map(|b| {
        let from = b.from.first().cloned().unwrap_or_default();
        let words = if from.is_empty() { "your own skill".to_string() } else { format!("your own skill from {from}") };
        (None, words, brought_skill(&b))
    })
}

/// A skill brought in from another AI app, as an agent's skill reads.
fn brought_skill(b: &crate::bring_in::BroughtSkill) -> AgentSkill {
    AgentSkill {
        id: b.id.clone(),
        title: b.title.clone(),
        when: b.when.clone(),
        sites: Vec::new(),
        version: 1,
        runs: 1,
        updated_at: chrono::DateTime::from_timestamp_millis(b.updated_ms.max(0)).map(|t| t.to_rfc3339()).unwrap_or_default(),
        text: b.text.chars().take(TEXT_MAX).collect(),
        used_by: Vec::new(),
        derived_from: None,
    }
}

/// The skills the person brought in from their other AI apps (Settings,
/// Bring in), by title, for every run on this computer: the server hands
/// them to an account's agents the same way. One already the agent's own,
/// or another agent's, by the same title is left out, so none is listed
/// twice. Empty when there are none.
/// `can_read`: the run has read_skill to read one in full.
pub(crate) fn brought_for_prompt(storage: &Storage, can_read: bool) -> String {
    let have: std::collections::HashSet<String> = crate::local_agents::kept(storage).into_iter().flat_map(|a| all_of(storage, &a.id)).map(|s| s.title.trim().to_lowercase()).collect();
    brought_lines(&crate::bring_in::kept_skills(storage), &have, can_read)
}

fn brought_lines(brought: &[crate::bring_in::BroughtSkill], have: &std::collections::HashSet<String>, can_read: bool) -> String {
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    let lines: Vec<String> = brought
        .iter()
        .filter(|b| !have.contains(&b.title.trim().to_lowercase()) && seen.insert(b.title.trim().to_lowercase()))
        .take(60)
        .map(|b| format!("- id {}: {} (for: {})", b.id, b.title, b.when))
        .collect();
    if lines.is_empty() {
        return String::new();
    }
    let how = if can_read { "read_skill reads one in full; when one is this kind of task, read it first and follow it" } else { "how they like these kinds of tasks done" };
    format!("YOUR OWN SKILLS FROM THEIR OTHER AI APPS ({how}):\n{}", lines.join("\n"))
}

/// The other agents' skills by title, for a run to read one it needs
/// (the server's YOUR OTHER AGENTS' SKILLS, job_runner.ts).
pub(crate) fn others_for_prompt(storage: &Storage, agent_id: &str) -> String {
    let lines: Vec<String> = crate::local_agents::kept(storage)
        .into_iter()
        .filter(|a| a.id != agent_id)
        .flat_map(|a| all_of(storage, &a.id).into_iter().map(move |s| format!("- id {}: {} ({}; for: {})", s.id, s.title, a.name, s.when)))
        .take(60)
        .collect();
    if lines.is_empty() {
        return String::new();
    }
    format!("OTHER AGENTS' SKILLS (read_skill reads one in full):\n{}", lines.join("\n"))
}

/// A skill the agent wrote itself with save_skill: the one with this id
/// (or the same title) rewritten, else a new one. Said in its chat and
/// shown in the Skills tab.
pub(crate) fn save_written(app: &AppHandle, agent_id: &str, id: String, title: String, when: String, sites: Vec<String>, text: String) -> AgentSkill {
    let storage = app.state::<Storage>();
    let mut have = of(&storage, agent_id);
    // A skill from the chat that is rewritten now is kept here from now on.
    if let Some(c) = from_chat(&storage, agent_id, &have).into_iter().find(|c| c.id == id || c.title.eq_ignore_ascii_case(&title)) {
        have.push(c);
    }
    let id = if id.is_empty() || id == "null" { have.iter().find(|s| s.title.eq_ignore_ascii_case(&title)).map(|s| s.id.clone()) } else { Some(id) };
    let w = Written { id, when: if when.is_empty() { title.clone() } else { when }, title, sites, text };
    let (next, skill) = merge(have, w, &chrono::Utc::now().to_rfc3339());
    put(&storage, agent_id, &next);
    println!("[local-skills] {} \"{}\" v{} saved by the agent", if skill.version == 1 { "new" } else { "updated" }, skill.title, skill.version);
    said(app, agent_id, &skill);
    skill
}

fn said(app: &AppHandle, agent_id: &str, skill: &AgentSkill) {
    let storage = app.state::<Storage>();
    // The words the server's agents say (agent_do.ts), which the Skills
    // tab also reads from a chat.
    let said = format!("{}: {} (v{}). Next time I start from it.", if skill.version == 1 { "Saved what I learned as a skill" } else { "Updated my skill" }, skill.title, skill.version);
    let turn = crate::agents::AgentTurn {
        id: uuid::Uuid::new_v4().to_string(),
        role: "agent".into(),
        text: said.chars().take(160).collect(),
        chips: None,
        card: None,
        image: None,
        step: Some(true),
        mark: None,
        ack: None,
        at: chrono::Utc::now().to_rfc3339(),
    };
    crate::agents::merge_turns(&storage, agent_id, vec![turn]);
    let _ = app.emit("agent-turns-changed", agent_id);
    crate::skills_view::changed(app, agent_id);
}

/// The skills, in full, for a run's start: what it learned before, for it
/// to pick by meaning. Empty when it has none.
pub(crate) fn for_prompt(storage: &Storage, agent_id: &str) -> String {
    let mut out = String::new();
    for s in all_of(storage, agent_id) {
        let one = format!("## Your skill: {} (id {}, v{}, from {} run{})\nFor: {}\n{}\n\n", s.title, s.id, s.version, s.runs, if s.runs == 1 { "" } else { "s" }, s.when, s.text.trim());
        if out.len() + one.len() > PROMPT_MAX {
            break;
        }
        out.push_str(&one);
    }
    if out.is_empty() {
        return out;
    }
    format!("YOUR SKILLS (what you worked out doing these tasks for them before; when one is this kind of task, follow it):\n\n{}", out.trim_end())
}

/// The run, as the writer reads it.
fn record(asked: &str, answer: &str, ran: &crate::local_browser::Ran, skills: &[AgentSkill]) -> String {
    let yours = skills.iter().map(|s| format!("- id {}: {} (for: {})", s.id, s.title, s.when)).collect::<Vec<_>>().join("\n");
    [
        format!("ASKED: {}", asked.chars().take(1_500).collect::<String>()),
        format!("ENDED: {} after {} steps: {}", ran.state, ran.trace.len(), answer.chars().take(1_500).collect::<String>()),
        format!("YOUR SKILLS:\n{}", if yours.is_empty() { "(none yet)".to_string() } else { yours }),
        format!("STEPS:\n{}", ran.trace.join("\n")),
    ]
    .join("\n\n")
}

struct Written {
    id: Option<String>,
    title: String,
    when: String,
    sites: Vec<String>,
    text: String,
}

/// What the writer answered, or None when it kept nothing.
fn parse(raw: &str) -> Option<Written> {
    let body = raw.trim().trim_start_matches("```json").trim_start_matches("```").trim_end_matches("```").trim();
    let v: Value = serde_json::from_str(body).ok()?;
    if v.get("done").and_then(|d| d.as_bool()) == Some(false) {
        return None;
    }
    let s = |k: &str, n: usize| v.get(k).and_then(|x| x.as_str()).map(|x| x.trim().chars().take(n).collect::<String>()).unwrap_or_default();
    let (title, text) = (s("title", 80), s("text", TEXT_MAX));
    if title.is_empty() || text.chars().count() < 40 {
        return None;
    }
    let sites = v
        .get("sites")
        .and_then(|x| x.as_array())
        .into_iter()
        .flatten()
        .filter_map(|x| x.as_str())
        .map(|x| {
            let x = x.to_lowercase();
            let host = x.rsplit("://").next().unwrap_or("").trim_start_matches("www.").split('/').next().unwrap_or("").to_string();
            host.chars().take(80).collect::<String>()
        })
        .filter(|x| !x.is_empty())
        .take(6)
        .collect();
    let id = s("id", 40);
    let when = s("when", 200);
    Some(Written { id: (!id.is_empty() && id != "null").then_some(id), when: if when.is_empty() { title.clone() } else { when }, title, sites, text })
}

/// The skills with this run's written in: the named one rewritten (version
/// up), else a new one; newest first. The skill it became.
fn merge(skills: Vec<AgentSkill>, w: Written, now: &str) -> (Vec<AgentSkill>, AgentSkill) {
    let old = w.id.as_deref().and_then(|id| skills.iter().find(|s| s.id == id)).cloned();
    let skill = match old {
        Some(o) => {
            let mut sites = o.sites.clone();
            for s in w.sites {
                if !sites.contains(&s) {
                    sites.push(s);
                }
            }
            sites.truncate(6);
            AgentSkill { title: w.title, when: w.when, sites, text: w.text, version: o.version + 1, runs: o.runs + 1, updated_at: now.to_string(), ..o }
        }
        None => AgentSkill { id: uuid::Uuid::new_v4().simple().to_string()[..8].to_string(), title: w.title, when: w.when, sites: w.sites, version: 1, runs: 1, updated_at: now.to_string(), text: w.text, used_by: Vec::new(), derived_from: None },
    };
    let mut next = vec![skill.clone()];
    next.extend(skills.into_iter().filter(|s| s.id != skill.id));
    next.truncate(SKILLS_MAX);
    (next, skill)
}

/// After a run with the browser: the writer looks at it, off the run's
/// path, and a skill it writes is kept, said in the chat and shown in the
/// Skills tab. Nothing of the database is held while it thinks.
pub(crate) fn after_run(app: &AppHandle, agent_id: &str, key: &str, asked: &str, answer: &str) {
    let Some(ran) = crate::local_browser::ran(agent_id, key) else { return };
    if ran.trace.len() < MIN_STEPS {
        return;
    }
    let (app, agent_id, asked, answer) = (app.clone(), agent_id.to_string(), asked.to_string(), answer.to_string());
    let _ = std::thread::Builder::new().name("local-skill".into()).spawn(move || {
        let skills = all_of(&app.state::<Storage>(), &agent_id);
        let raw = match crate::openai::generate_json(WRITE_SYSTEM, &record(&asked, &answer, &ran, &skills), PURPOSE) {
            Ok(r) => r,
            Err(e) => {
                println!("[local-skills] not written: {}", e.0.chars().take(200).collect::<String>());
                return;
            }
        };
        let Some(w) = parse(&raw) else {
            println!("[local-skills] the writer kept nothing ({} steps)", ran.trace.len());
            return;
        };
        let storage = app.state::<Storage>();
        // Read again: another run may have saved one meanwhile.
        let had = all_of(&storage, &agent_id);
        // The writer matched this run to a skill it had: that skill is
        // the one the run followed (its job log, for the Dream page).
        if let Some(followed) = w.id.as_deref().and_then(|id| had.iter().find(|s| s.id == id)) {
            crate::local_job_log::note_skill_read(&storage, &agent_id, followed, None);
        }
        let (next, skill) = merge(had, w, &chrono::Utc::now().to_rfc3339());
        put(&storage, &agent_id, &next);
        println!("[local-skills] {} \"{}\" v{} from {} steps", if skill.version == 1 { "new" } else { "updated" }, skill.title, skill.version, ran.trace.len());
        said(&app, &agent_id, &skill);
    });
}

/// Every named prompt in this file, for the registry test.
#[cfg(test)]
pub(crate) fn named_prompts() -> Vec<String> {
    vec![WRITE_SYSTEM.to_string()]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn skill(id: &str, title: &str) -> AgentSkill {
        AgentSkill { id: id.into(), title: title.into(), when: "w".into(), sites: vec!["a.com".into()], version: 2, runs: 2, updated_at: "2026-12-01T00:00:00Z".into(), text: "x".repeat(50), used_by: Vec::new(), derived_from: None }
    }

    fn brought(id: &str, title: &str) -> crate::bring_in::BroughtSkill {
        crate::bring_in::BroughtSkill { id: id.into(), title: title.into(), when: format!("when {title}"), text: "## Steps\n1. Do it the way they like.".into(), from: vec!["Claude Code".into()], updated_ms: 1_765_000_000_000 }
    }

    #[test]
    fn skills_brought_from_their_other_ai_apps_reach_every_run_once_and_can_be_read() {
        let have: std::collections::HashSet<String> = ["post on x".to_string()].into_iter().collect();
        let list = vec![brought("imp-1", "Post on X"), brought("imp-2", "Write release notes"), brought("imp-3", "write release notes")];
        let p = brought_lines(&list, &have, true);
        assert!(p.starts_with("YOUR OWN SKILLS FROM THEIR OTHER AI APPS (read_skill") && p.contains("- id imp-2: Write release notes (for: when Write release notes)"), "{p}");
        assert!(!p.contains("imp-1"), "an agent's own skill by that title is not listed again");
        assert!(!p.contains("imp-3"), "the same title twice is listed once");
        assert!(!brought_lines(&list, &have, false).contains("read_skill"), "a run without read_skill is not told to use it");
        assert!(brought_lines(&[], &have, true).is_empty());
        // read_skill finds a brought one, and an agent's own first.
        let s = Storage::in_memory_for_tests();
        s.set_string_setting("brought_skills", &serde_json::to_string(&list).unwrap());
        let (owner, words, sk) = find_to_read(&s, "imp-2").unwrap();
        assert_eq!((owner, words.as_str(), sk.title.as_str(), sk.version), (None, "your own skill from Claude Code", "Write release notes", 1));
        let a = crate::local_agents::create(&s, "Launch", "#36c5f0", "", true);
        put(&s, &a.id, &[skill("s1", "Post on X")]);
        let (owner, words, _) = find_to_read(&s, "s1").unwrap();
        assert_eq!((owner.as_deref(), words.as_str()), (Some(a.id.as_str()), "Launch's skill"));
        assert!(find_to_read(&s, "nope").is_none());
        assert!(!brought_for_prompt(&s, true).contains("Post on X"), "Launch has Post on X already");
    }

    #[test]
    fn a_run_that_taught_nothing_keeps_nothing() {
        assert!(parse(r#"{"done": false}"#).is_none());
        assert!(parse(r#"{"id": null, "title": "T", "text": "too short"}"#).is_none());
        assert!(parse("not json").is_none());
    }

    #[test]
    fn the_same_kind_of_task_is_rewritten_and_a_new_one_goes_first() {
        let w = parse(&format!(r#"```json
{{"id": "s1", "title": "Check Search Console", "when": "check a site in Search Console", "sites": ["https://search.google.com/x"], "text": "{}"}}
```"#, "y".repeat(60))).unwrap();
        let (next, s) = merge(vec![skill("s0", "Other"), skill("s1", "Old name")], w, "2026-12-10T00:00:00Z");
        assert_eq!((s.id.as_str(), s.version, s.runs, s.title.as_str()), ("s1", 3, 3, "Check Search Console"));
        assert_eq!(s.sites, vec!["a.com".to_string(), "search.google.com".to_string()]);
        assert_eq!(next.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(), vec!["s1", "s0"]);
        let fresh = parse(&format!(r#"{{"id": null, "title": "New", "text": "{}"}}"#, "z".repeat(60))).unwrap();
        let (next, s) = merge(next, fresh, "2026-12-10T00:00:00Z");
        assert_eq!((s.version, next.len(), next[0].id == s.id, s.when.as_str()), (1, 3, true, "New"));
    }

    #[test]
    fn a_skill_carried_into_the_chat_reaches_the_run_and_is_not_listed_twice() {
        let s = Storage::in_memory_for_tests();
        let card = crate::agents::AgentTurn { id: "t1".into(), role: "agent".into(), text: "Saved what I learned as a skill: Post on X".into(), chips: None, card: Some(serde_json::json!({ "kind": "report", "title": "Skill: Post on X", "text": "## The route\n1. Open x.com/compose/post and type the post." })), image: None, step: None, mark: None, ack: None, at: "2026-12-01T00:00:00Z".into() };
        crate::agents::merge_turns(&s, "a1", vec![card]);
        let p = for_prompt(&s, "a1");
        assert!(p.contains("## Your skill: Post on X") && p.contains("x.com/compose/post"), "{p}");
        assert_eq!(all_of(&s, "a1")[0].id, all_of(&s, "a1")[0].id, "the same id every time");
        put(&s, "a1", &[skill("s1", "Post on X")]);
        assert_eq!(all_of(&s, "a1").len(), 1);
    }

    #[test]
    fn the_run_shows_its_steps_and_the_skills_it_has() {
        let ran = crate::local_browser::Ran { state: "done".into(), trace: vec!["1. at https://a.com/: Opened https://a.com/".into()] };
        let r = record("Set up Search Console", "It was already set up.", &ran, &[skill("s1", "Check Search Console")]);
        assert!(r.contains("ASKED: Set up Search Console") && r.contains("ENDED: done after 1 steps") && r.contains("- id s1: Check Search Console") && r.contains("1. at https://a.com/"), "{r}");
    }
}
