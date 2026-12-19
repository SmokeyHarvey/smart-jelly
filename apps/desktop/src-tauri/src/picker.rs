//! One picker for what Jelly knows that bears on the work at hand: the
//! person's ongoing work and how they like it done.
//!
//! Given what is being done (a question, a task, a hand-over, a spoken
//! conversation, a draft), the model reads the whole library (how they
//! work, every skill, every ongoing piece of work) and picks what bears on
//! it. Never a keyword list and never "the newest twelve": understanding
//! over matching. What they said about how Jelly itself
//! should help always comes along.
//!
//! Picks are kept for a while per purpose, so a surface asked again and
//! again (Talk, a live call) does not ask the model each time. Where a
//! moment cannot wait (Talk starting), the kept pick is used and a fresh
//! one is made behind it; until there is one, the ways scored most
//! relevant to the purpose by meaning are used.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use crate::procedural::Procedure;
use crate::storage::Storage;

/// A pick is reused this long for the same purpose.
const KEEP: Duration = Duration::from_secs(20 * 60);
const KEPT_MAX: usize = 64;
/// The most the model is shown of each list.
const MAX_WAYS: usize = 160;
const MAX_FILES: usize = 120;
/// The most it may pick.
const PICK_WAYS: usize = 12;
const PICK_SKILLS: usize = 3;
const PICK_BRIEFS: usize = 3;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Picked {
    /// The block a prompt carries; empty when nothing bears on it.
    pub block: String,
    pub procedure_ids: Vec<String>,
    /// Library files picked, by path.
    pub files: Vec<String>,
    /// The model chose (not the fallback).
    pub chosen: bool,
}

/// Everything the model chooses from.
#[derive(Clone, Debug, Default)]
pub struct Candidates {
    pub ways: Vec<Procedure>,
    /// Skills and the agents' learned file: (entry, body).
    pub skills: Vec<(crate::library::Entry, String)>,
    pub briefs: Vec<(crate::library::Entry, String)>,
}

pub fn candidates(storage: &Storage) -> Candidates {
    let root = crate::library::dir();
    let index = crate::library::read_index(&root);
    let mut c = Candidates { ways: crate::procedural::active(storage), ..Default::default() };
    // Confirmed first, then the newest, so a long list keeps what matters.
    c.ways.sort_by_key(|p| (p.confidence == "tentative", std::cmp::Reverse(p.last_seen_at)));
    c.ways.truncate(MAX_WAYS);
    for e in index.entries.iter() {
        match e.kind.as_str() {
            "skill" | "agents-learned" => c.skills.push((e.clone(), crate::library::read_body(&root, e))),
            "brief" => c.briefs.push((e.clone(), crate::library::read_body(&root, e))),
            _ => {}
        }
    }
    c.skills.truncate(MAX_FILES);
    c.briefs.truncate(MAX_FILES);
    c
}

const SYSTEM: &str = crate::named_prompt!("picker.system", "You choose what an assistant should know before doing one piece of work for a person. You get the WORK (what is being done right now) and three numbered lists from what the assistant has learned about this person: W (how they work: their preferences, steps, routines, style, and the mistakes not to repeat), S (skills: how a kind of job is done, learned by their agents or from their writing), B (their ongoing pieces of work).\n\nPick only what bears on THIS work: a way of working it must follow, a mistake it must not repeat, a skill for this kind of job, the ongoing work it belongs to or touches. Leave out everything about other topics, however true. A hunch may be picked when it clearly applies. When nothing in a list bears on it, pick none from it.\n\nRespond with one JSON object and nothing else: {\"W\": [numbers], \"S\": [numbers], \"B\": [numbers]}, most relevant first, at most 12 W, 3 S and 3 B.");

fn clip(s: &str, n: usize) -> String {
    let s = s.trim();
    if s.chars().count() <= n {
        return s.to_string();
    }
    let mut out: String = s.chars().take(n).collect();
    out.push('…');
    out
}

fn way_label(p: &Procedure) -> String {
    let mut s = format!("[{}{}] {}", p.kind, if p.scope.is_empty() { String::new() } else { format!(" · {}", p.scope) }, p.title.trim());
    if !p.body.trim().is_empty() {
        s.push_str(&format!(": {}", clip(&p.body, 140)));
    }
    if let Some(n) = &p.person {
        s.push_str(&format!(" (with {n})"));
    }
    if p.confidence == "tentative" {
        s.push_str(" (hunch)");
    }
    s
}

/// What the model is asked; pure, for the tests.
pub fn prompt(work: &str, c: &Candidates) -> String {
    let list = |tag: &str, items: Vec<String>| items.iter().enumerate().map(|(i, s)| format!("{tag}{}: {s}", i + 1)).collect::<Vec<_>>().join("\n");
    format!(
        "WORK:\n{}\n\nW:\n{}\n\nS:\n{}\n\nB:\n{}",
        clip(work, 3_000),
        list("W", c.ways.iter().map(way_label).collect()),
        list("S", c.skills.iter().map(|(e, b)| format!("{} ({}): {}. {}", e.title, e.source, e.when, clip(b, 160))).collect()),
        list("B", c.briefs.iter().map(|(e, b)| format!("{}: {}", e.title, clip(b, 200))).collect()),
    )
}

/// Positions the model picked: in range, each once, in its order.
pub fn picks_of(v: &serde_json::Value, key: &str, len: usize, max: usize) -> Vec<usize> {
    let mut out = Vec::new();
    for n in v.get(key).and_then(|a| a.as_array()).cloned().unwrap_or_default() {
        let i = n.as_u64().map(|x| x as usize).or_else(|| n.as_str().and_then(|s| s.trim_start_matches(|c: char| c.is_ascii_alphabetic()).parse().ok()));
        if let Some(i) = i.filter(|i| *i >= 1 && *i <= len) {
            if !out.contains(&(i - 1)) && out.len() < max {
                out.push(i - 1);
            }
        }
    }
    out
}

const HEAD: &str = "WHAT JELLY KNOWS THAT BEARS ON THIS (picked for this work from what Jelly has learned about them; follow it, and never recite it):";

/// The block, most relevant first, at most `cap` characters. Pure.
pub fn render(storage: Option<&Storage>, c: &Candidates, standing: &[Procedure], ways: &[usize], skills: &[usize], briefs: &[usize], cap: usize) -> (String, Vec<String>, Vec<String>) {
    let mut ids: Vec<String> = Vec::new();
    let mut lines: Vec<String> = Vec::new();
    for p in standing.iter().chain(ways.iter().filter_map(|&i| c.ways.get(i))) {
        if ids.contains(&p.id) {
            continue;
        }
        ids.push(p.id.clone());
        lines.push(match storage {
            Some(s) => crate::procedural::line_of(s, p),
            None => format!("- {}", way_label(p)),
        });
    }
    let mut parts: Vec<String> = Vec::new();
    if !lines.is_empty() {
        parts.push(format!("How they work (a hunch is a pattern seen only a few times: follow it quietly, never state it as fact):\n{}", lines.join("\n")));
    }
    let mut files = Vec::new();
    for &i in skills {
        if let Some((e, body)) = c.skills.get(i) {
            files.push(e.path.clone());
            parts.push(format!("Skill \"{}\" ({}{}):\n{}", e.title, e.source, if e.confidence == "tentative" { ", not yet proven on a job" } else { "" }, clip(body, 1_400)));
        }
    }
    for &i in briefs {
        if let Some((e, body)) = c.briefs.get(i) {
            files.push(e.path.clone());
            // What is true now opens the brief: carried whole where it fits,
            // and older memories that disagree with it are out of date.
            parts.push(format!("Their ongoing work, \"{}\" (what is true now comes first; anything older that disagrees with it was replaced):\n{}", e.title, clip(body, 1_600)));
        }
    }
    if parts.is_empty() {
        return (String::new(), ids, files);
    }
    let mut out = String::from(HEAD);
    for part in parts {
        let room = cap.saturating_sub(out.chars().count() + 2);
        if room < 80 {
            break;
        }
        out.push_str("\n\n");
        // The cut mark counts too.
        out.push_str(&clip(&part, room.saturating_sub(1)));
    }
    out.push_str("\n\n");
    (out, ids, files)
}

fn kept() -> &'static Mutex<HashMap<String, (Instant, Picked)>> {
    static K: std::sync::OnceLock<Mutex<HashMap<String, (Instant, Picked)>>> = std::sync::OnceLock::new();
    K.get_or_init(Default::default)
}

fn kept_for(key: &str) -> Option<Picked> {
    kept().lock().unwrap().get(key).filter(|(at, _)| at.elapsed() < KEEP).map(|(_, p)| p.clone())
}

fn keep(key: &str, p: &Picked) {
    let mut k = kept().lock().unwrap();
    if k.len() >= KEPT_MAX {
        if let Some(oldest) = k.iter().min_by_key(|(_, (at, _))| *at).map(|(key, _)| key.clone()) {
            k.remove(&oldest);
        }
    }
    k.insert(key.to_string(), (Instant::now(), p.clone()));
}

/// A new library or new ways: every pick is made again.
pub fn forget_picks() {
    kept().lock().unwrap().clear();
}

/// Without the model: the ways nearest the work by meaning, no files.
/// `quick` never goes to the network (a moment that cannot wait, possibly
/// on the app's own thread): their standing ways and the confirmed ones
/// most useful lately, as before there was a picker.
fn fallback(storage: &Storage, work: &str, cap: usize) -> Picked {
    fallback_with(storage, work, cap, false)
}

fn fallback_with(storage: &Storage, work: &str, cap: usize, quick: bool) -> Picked {
    let now = crate::jobs::now_ms();
    if quick {
        let block = crate::procedural::standing_block(storage, "picker_quick");
        return Picked { block: block.chars().take(cap).collect(), procedure_ids: Vec::new(), files: Vec::new(), chosen: false };
    }
    let qvec = if work.trim().is_empty() { None } else { crate::openai::embed_query(work).ok() };
    let near = crate::procedural::rank(storage, work, qvec.as_deref(), &crate::procedural::Want::default(), 8, now);
    let c = Candidates { ways: near, ..Default::default() };
    let all: Vec<usize> = (0..c.ways.len()).collect();
    let (block, procedure_ids, files) = render(Some(storage), &c, &crate::procedural::standing(storage, now), &all, &[], &[], cap);
    Picked { block, procedure_ids, files, chosen: false }
}

/// Picks for this work, asking the model (no lock held while it thinks).
/// `surface` names the caller, for credit assignment.
pub fn pick(storage: &Storage, work: &str, cap: usize, surface: &str) -> Picked {
    let key = format!("{surface}:{}:{cap}", crate::library::sha(work));
    if let Some(p) = kept_for(&key) {
        return p;
    }
    let c = candidates(storage);
    let standing = crate::procedural::standing(storage, crate::jobs::now_ms());
    let picked = if c.ways.is_empty() && c.skills.is_empty() && c.briefs.is_empty() {
        Picked::default()
    } else {
        let asked = crate::openai::generate_json(&format!("{SYSTEM}\n\n{}", crate::deliberation::NO_DASHES), &crate::scrub::for_model(&prompt(work, &c)), "jelly_picker")
            .ok()
            .and_then(|raw| serde_json::from_str::<serde_json::Value>(raw.trim()).ok());
        match asked {
            Some(v) => {
                let (ways, skills, briefs) = (picks_of(&v, "W", c.ways.len(), PICK_WAYS), picks_of(&v, "S", c.skills.len(), PICK_SKILLS), picks_of(&v, "B", c.briefs.len(), PICK_BRIEFS));
                let (block, procedure_ids, files) = render(Some(storage), &c, &standing, &ways, &skills, &briefs, cap);
                Picked { block, procedure_ids, files, chosen: true }
            }
            None => fallback(storage, work, cap),
        }
    };
    crate::procedural::note_used(storage, &picked.procedure_ids, surface);
    if picked.chosen {
        keep(&key, &picked);
    }
    picked
}

/// For a moment that cannot wait on the model (Talk starting, a call
/// starting): the kept pick for this surface when there is one, made fresh
/// behind it; else the nearest ways by meaning now, and a real pick made
/// for next time.
pub fn pick_now(storage: &Storage, work: &str, cap: usize, surface: &str) -> Picked {
    let key = format!("{surface}:now:{cap}");
    let have = kept_for(&key);
    if let Some(app) = crate::agents::app() {
        let (app2, work2, surface2) = (app.clone(), work.to_string(), surface.to_string());
        std::thread::spawn(move || {
            use tauri::Manager;
            let p = pick(&app2.state::<Storage>(), &work2, cap, &surface2);
            if p.chosen {
                keep(&format!("{surface2}:now:{cap}"), &p);
            }
        });
    }
    have.unwrap_or_else(|| fallback_with(storage, work, cap, true))
}

/// What a spoken conversation, or a live call, is likely about: what they
/// were on lately and what is open.
pub fn talk_work(storage: &Storage, what: &str) -> String {
    let open: Vec<String> = storage.list_tasks().into_iter().filter(|t| t.status == "open").take(12).map(|t| format!("- {}", t.description)).collect();
    let lately: Vec<String> = storage.list_chats(6).into_iter().map(|c| format!("- {}", c.title)).collect();
    format!("{what}\nWhat they talked to Jelly about lately:\n{}\nTheir open to-dos:\n{}", if lately.is_empty() { "(nothing)".into() } else { lately.join("\n") }, if open.is_empty() { "(none)".into() } else { open.join("\n") })
}

/// Every named prompt in this file, for the registry test.
#[cfg(test)]
pub(crate) fn named_prompts() -> Vec<String> {
    vec![SYSTEM.to_string()]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library::Entry;

    fn way(id: &str, title: &str, confidence: &str) -> Procedure {
        Procedure {
            id: id.into(),
            kind: "preference".into(),
            scope: String::new(),
            person_id: None,
            person: None,
            title: title.into(),
            body: String::new(),
            steps: Vec::new(),
            trigger: String::new(),
            confidence: confidence.into(),
            status: "active".into(),
            origin: "learned".into(),
            support: 3,
            against: 0,
            days_seen: 3,
            uses: 0,
            last_used_at: None,
            first_seen_at: 1,
            last_seen_at: 2,
            updated_at: 2,
            retired_reason: None,
            embedding: None,
        }
    }

    fn entry(path: &str, title: &str, kind: &str) -> Entry {
        Entry { path: path.into(), kind: kind.into(), title: title.into(), when: format!("for {title}"), source: "Lead finder".into(), confidence: "confirmed".into(), ..Default::default() }
    }

    #[test]
    fn the_model_sees_every_list_numbered_with_hunches_marked() {
        let c = Candidates {
            ways: vec![way("a", "Short answers first", "confirmed"), way("b", "Bullets over prose", "tentative")],
            skills: vec![(entry("skills/luma/SKILL.md", "Luma guest export", "skill"), "Open Guests, Export CSV.".into())],
            briefs: vec![(entry("briefs/launch.md", "Smart Jelly 2.0 launch", "brief"), "The release with the new site.".into())],
        };
        let p = prompt("Export the guests of tonight's event", &c);
        assert!(p.contains("W1: [preference] Short answers first"));
        assert!(p.contains("W2: [preference] Bullets over prose (hunch)"));
        assert!(p.contains("S1: Luma guest export (Lead finder): for Luma guest export. Open Guests"));
        assert!(p.contains("B1: Smart Jelly 2.0 launch: The release"));
    }

    #[test]
    fn picks_are_in_range_once_and_capped() {
        let v = serde_json::json!({ "W": [2, 2, 9, "W1"], "S": [1], "B": [] });
        assert_eq!(picks_of(&v, "W", 3, 12), vec![1, 0]);
        assert_eq!(picks_of(&v, "S", 1, 3), vec![0]);
        assert!(picks_of(&v, "B", 4, 3).is_empty());
    }

    #[test]
    fn the_block_carries_what_was_picked_and_what_they_said_about_jelly_within_its_cap() {
        let c = Candidates {
            ways: vec![way("a", "Short answers first", "confirmed"), way("b", "Bullets over prose", "tentative")],
            skills: vec![(entry("skills/luma/SKILL.md", "Luma guest export", "skill"), "Open Guests, Export CSV.".into())],
            briefs: vec![(entry("briefs/launch.md", "Smart Jelly 2.0 launch", "brief"), "The release with the new site.".into())],
        };
        let standing = vec![way("j", "Call me sir", "user_confirmed")];
        let (block, ids, files) = render(None, &c, &standing, &[1], &[0], &[0], 4_000);
        assert_eq!(ids, vec!["j".to_string(), "b".to_string()]);
        assert_eq!(files, vec!["skills/luma/SKILL.md".to_string(), "briefs/launch.md".to_string()]);
        assert!(block.contains("Bullets over prose (hunch)") && block.contains("Skill \"Luma guest export\"") && block.contains("Their ongoing work, \"Smart Jelly 2.0 launch\""));
        assert!(!block.contains("Short answers first"), "only what was picked");
        let (small, _, _) = render(None, &c, &standing, &[0, 1], &[0], &[0], 300);
        assert!(small.chars().count() <= 302, "{}", small.chars().count());
        let (none, _, _) = render(None, &Candidates::default(), &[], &[], &[], &[], 4_000);
        assert!(none.is_empty());
    }
}
