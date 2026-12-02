//! Jelly's library: what it has learned about the person, as files it
//! writes itself (skills and others) and picks from later.
//!
//! One folder per account (`<data dir>/library`), plain Markdown, each file
//! with a small header in the Agent Skills shape (a coding tool reads it as
//! a skill as is):
//!
//! - `how-you-work/<group>/SKILL.md`: how the person does a kind of work
//!   (writing, videos, preferences, steps, routines, corrections, how Jelly
//!   should help), from procedural memory. Confirmed ways are written as
//!   rules; a hunch says it is one.
//! - `skills/<name>/SKILL.md`: every other skill Jelly has: what each
//!   agent learned doing jobs, Studio's writing skills, skills brought in
//!   from the person's other AI apps.
//! - `briefs/<name>.md`: each ongoing piece of work: what it is, the people
//!   in it, its open to-dos and meetings, how long it has run.
//! - `agents-learned.md`: what the person's agents learned on their own.
//! - `README.md` and `index.json`: everything in it, with when to use it.
//!
//! **One store, no drift.** The memories stay where they are kept and
//! checked (procedures with their evidence, agents' skills on their server,
//! writing skills in Studio). The files are written from them, again
//! whenever they change, so a file is never a second truth that drifts.
//! Every earlier text of a file is kept under `.versions/`.
//!
//! **Editable.** A person may edit any file. A line of How you work carries
//! its procedure's mark (`<!-- p:… -->`): changing the line changes that
//! way, deleting it retires it, a new line is a way they taught. Any other
//! file they edit is kept as they left it, and is what Jelly reads, until
//! what it was written from changes (their text goes into `.versions/`).

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};

use crate::storage::Storage;

/// Earlier texts kept per file.
const VERSIONS_KEPT: usize = 10;
/// A brief's open to-dos and meetings, most recent first.
const BRIEF_ITEMS: usize = 12;
/// How often the library is written again without a change telling it to.
pub const REFRESH_EVERY_MS: i64 = 6 * 3_600_000;
/// A burst of changes is one write.
const SOON_S: u64 = 90;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Default)]
pub struct Entry {
    /// Path inside the library, `/`-separated.
    pub path: String,
    /// skill | how-you-work | brief | agents-learned
    pub kind: String,
    pub title: String,
    /// When to use it, one line.
    pub when: String,
    /// Where it was learned: "your own work", an agent's name, "Studio", ...
    pub source: String,
    /// confirmed | tentative | mixed
    pub confidence: String,
    pub updated_ms: i64,
    pub version: u32,
    /// What Jelly last wrote, hashed; another hash on disk means the person
    /// edited the file.
    pub written_hash: String,
    /// The source's own fingerprint: when it changes the file is written
    /// again even over the person's edit (theirs goes into `.versions/`).
    pub source_hash: String,
    /// They edited it and Jelly kept their text.
    pub edited: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct Index {
    pub entries: Vec<Entry>,
    pub refreshed_ms: i64,
}

/// One file as Jelly would write it now.
#[derive(Clone, Debug, PartialEq)]
pub struct Draft {
    pub path: String,
    pub kind: String,
    pub title: String,
    pub when: String,
    pub source: String,
    pub confidence: String,
    pub updated_ms: i64,
    /// Ids it was written from (procedures, skills, to-dos).
    pub sources: Vec<String>,
    pub body: String,
}

pub fn dir() -> PathBuf {
    crate::accounts::data_dir().join("library")
}

pub fn sha(s: &str) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(s.as_bytes()).iter().take(12).map(|b| format!("{b:02x}")).collect()
}

/// A file name from a title: lowercase words joined by hyphens.
pub fn slug(s: &str) -> String {
    let mut out = String::new();
    for c in s.to_lowercase().chars() {
        if c.is_alphanumeric() {
            out.push(c);
        } else if !out.ends_with('-') && !out.is_empty() {
            out.push('-');
        }
    }
    let out: String = out.trim_matches('-').chars().take(60).collect();
    if out.is_empty() { "untitled".into() } else { out.trim_end_matches('-').to_string() }
}

fn iso(ms: i64) -> String {
    chrono::DateTime::from_timestamp_millis(ms).map(|d| d.to_rfc3339_opts(chrono::SecondsFormat::Secs, true)).unwrap_or_default()
}

fn one_line(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ").replace('"', "'")
}

/// The file's text: header, then body.
pub fn render(d: &Draft, version: u32) -> String {
    let sources = d.sources.iter().take(40).map(|s| one_line(s)).collect::<Vec<_>>().join(", ");
    format!(
        "---\nname: {}\ndescription: \"{}\"\ntitle: \"{}\"\nkind: {}\nsource: \"{}\"\nsources: [{}]\nupdated: {}\nconfidence: {}\nversion: {}\n---\n\n{}\n",
        slug(&d.title),
        one_line(&d.when),
        one_line(&d.title),
        d.kind,
        one_line(&d.source),
        sources,
        iso(d.updated_ms),
        d.confidence,
        version,
        d.body.trim()
    )
}

/// A file's body, without its header.
pub fn body_of(text: &str) -> String {
    let t = text.trim_start();
    if let Some(rest) = t.strip_prefix("---\n") {
        if let Some(end) = rest.find("\n---") {
            return rest[end + 4..].trim().to_string();
        }
    }
    t.trim().to_string()
}

// ---- what is written ----------------------------------------------------

const MARK_OPEN: &str = "<!-- p:";

/// A procedure's line in How you work, with its mark at the end.
fn way_line(p: &crate::procedural::Procedure) -> String {
    let mut s = format!("- {}", p.title.trim().trim_end_matches('.'));
    if !p.body.trim().is_empty() {
        s.push_str(&format!(". {}", one_line(&p.body)));
    }
    if !p.trigger.is_empty() {
        s.push_str(&format!(" When: {}.", p.trigger.trim_end_matches('.')));
    }
    if let Some(n) = &p.person {
        s.push_str(&format!(" With {n}."));
    }
    if !p.steps.is_empty() {
        let steps: Vec<String> = p.steps.iter().enumerate().map(|(i, st)| format!("{}) {st}", i + 1)).collect();
        s.push_str(&format!(" Steps: {}", steps.join(" ")));
    }
    if p.confidence == "tentative" {
        s.push_str(&format!(" (a hunch, seen on {} day{})", p.days_seen, if p.days_seen == 1 { "" } else { "s" }));
    }
    s.push_str(&format!(" {MARK_OPEN}{} -->", p.id));
    s
}

/// How you work, one file per kind of work (the groups Memory › Skills
/// shows): confirmed ways first, then hunches, each line marked.
pub fn how_you_work(procedures: &[crate::procedural::Procedure]) -> Vec<Draft> {
    let mut out = Vec::new();
    for (group, _label, title, when) in crate::skills_view::WAYS.iter() {
        let mut mine: Vec<&crate::procedural::Procedure> =
            procedures.iter().filter(|p| p.status == "active" && crate::skills_view::way_group(p) == *group).collect();
        if mine.is_empty() {
            continue;
        }
        mine.sort_by_key(|p| (p.confidence == "tentative", std::cmp::Reverse(p.last_seen_at)));
        let firm: Vec<String> = mine.iter().filter(|p| p.confidence != "tentative").map(|p| way_line(p)).collect();
        let hunches: Vec<String> = mine.iter().filter(|p| p.confidence == "tentative").map(|p| way_line(p)).collect();
        let mut body = format!("# {title}\n\nUse it for: {when}.\n");
        if !firm.is_empty() {
            body.push_str(&format!("\n## Confirmed\n\n{}\n", firm.join("\n")));
        }
        if !hunches.is_empty() {
            body.push_str(&format!("\n## Hunches (seen only a few times: follow them quietly, never state them as fact)\n\n{}\n", hunches.join("\n")));
        }
        body.push_str("\nEdit a line to change that way, delete it to drop it, or add a line to teach a new one.\n");
        let confidence = match (firm.is_empty(), hunches.is_empty()) {
            (false, true) => "confirmed",
            (true, false) => "tentative",
            _ => "mixed",
        };
        out.push(Draft {
            path: format!("how-you-work/{group}/SKILL.md"),
            kind: "how-you-work".into(),
            title: (*title).into(),
            when: (*when).into(),
            source: "your own work and words".into(),
            confidence: confidence.into(),
            updated_ms: mine.iter().map(|p| p.updated_at.max(p.last_seen_at)).max().unwrap_or(0),
            sources: mine.iter().map(|p| p.id.clone()).collect(),
            body,
        });
    }
    out
}

/// Every other skill: agents', Studio's, brought in. Ways are written from
/// procedures above, so their cards are left out here.
pub fn skills(cards: &[crate::skills_view::SkillCard]) -> Vec<Draft> {
    let mut seen: HashSet<String> = HashSet::new();
    let mut out = Vec::new();
    for c in cards.iter().filter(|c| c.kind != "way" && !c.text.trim().is_empty()) {
        let source = match c.kind.as_str() {
            "agent" => if c.agent_name.is_empty() { "an agent".to_string() } else { c.agent_name.clone() },
            "brought" => if c.from.is_empty() { "your other AI apps".to_string() } else { c.from.clone() },
            _ => "Studio".to_string(),
        };
        let mut name = slug(&c.title);
        if !seen.insert(name.clone()) {
            name = format!("{}-{}", name, slug(&source));
            if !seen.insert(name.clone()) {
                continue;
            }
        }
        // An agent's skill is confirmed once it has been used on a job.
        let confidence = if c.kind == "agent" && c.runs == 0 { "tentative" } else { "confirmed" };
        let mut body = format!("# {}\n\n", c.title.trim());
        let when = c.when.trim().trim_end_matches('.');
        if !when.is_empty() {
            // A skill's own "Use it to…" is said once.
            if when.to_lowercase().starts_with("use ") { body.push_str(&format!("{when}.\n\n")) } else { body.push_str(&format!("Use it for: {when}.\n\n")) }
        }
        if !c.sites.is_empty() {
            body.push_str(&format!("Sites: {}.\n\n", c.sites.join(", ")));
        }
        body.push_str(c.text.trim());
        out.push(Draft {
            path: format!("skills/{name}/SKILL.md"),
            kind: "skill".into(),
            title: c.title.trim().to_string(),
            when: if c.when.trim().is_empty() { c.title.trim().to_string() } else { c.when.trim().to_string() },
            source,
            confidence: confidence.into(),
            updated_ms: c.updated_ms,
            sources: vec![c.id.clone()],
            body,
        });
    }
    out
}

/// One ongoing piece of work, as a brief.
#[derive(Clone, Debug, Default)]
pub struct BriefInput {
    pub id: String,
    pub title: String,
    pub summary: String,
    pub status: String,
    pub first_seen_at: i64,
    pub last_seen_at: i64,
    pub minutes: i64,
    pub people: Vec<String>,
    pub meetings: Vec<String>,
    /// (title, state) of its to-dos.
    pub todos: Vec<(String, String)>,
    /// What Jelly wrote about it from its evidence (work_briefs.rs), the
    /// brief itself when there is one.
    pub brief: String,
    /// Other names the same work goes by, merged into this brief.
    pub also: Vec<String>,
}

pub fn briefs(list: &[BriefInput]) -> Vec<Draft> {
    let mut seen: HashSet<String> = HashSet::new();
    let mut out = Vec::new();
    for b in list {
        // A piece of work with nothing known beyond its name has no brief.
        if b.brief.trim().is_empty() && b.summary.trim().is_empty() && b.people.is_empty() && b.todos.is_empty() && b.meetings.is_empty() {
            continue;
        }
        let mut name = slug(&b.title);
        if !seen.insert(name.clone()) {
            name = format!("{name}-{}", slug(&b.id).chars().take(6).collect::<String>());
            seen.insert(name.clone());
        }
        let mut body = format!("# {}\n\n", b.title.trim());
        if !b.brief.trim().is_empty() {
            // Written from the work's own evidence.
            if !b.also.is_empty() {
                body.push_str(&format!("Also called: {}.\n\n", b.also.join(", ")));
            }
            body.push_str(b.brief.trim());
            body.push('\n');
            out.push(Draft {
                path: format!("briefs/{name}.md"),
                kind: "brief".into(),
                title: b.title.trim().to_string(),
                when: format!("Anything about {}: what is true about it now, what was decided and what was replaced", b.title.trim()),
                source: "your work".into(),
                confidence: "confirmed".into(),
                updated_ms: b.last_seen_at,
                sources: vec![b.id.clone()],
                body,
            });
            continue;
        }
        if !b.summary.trim().is_empty() {
            body.push_str(&format!("{}\n\n", b.summary.trim()));
        }
        let hours = (b.minutes as f64 / 60.0).round() as i64;
        body.push_str(&format!(
            "Status: {}. Worked on since {}, last on {}, {}.\n",
            if b.status == "active" { "ongoing" } else { "quiet lately" },
            crate::episodes::clock_date(b.first_seen_at),
            crate::episodes::clock_date(b.last_seen_at),
            if hours < 1 { "under an hour in all".to_string() } else { format!("about {hours} hour{} in all", if hours == 1 { "" } else { "s" }) },
        ));
        if !b.people.is_empty() {
            body.push_str(&format!("\n## People\n\n{}\n", b.people.iter().map(|p| format!("- {p}")).collect::<Vec<_>>().join("\n")));
        }
        if !b.todos.is_empty() {
            body.push_str(&format!(
                "\n## To-dos\n\n{}\n",
                b.todos.iter().take(BRIEF_ITEMS).map(|(t, s)| format!("- {t} ({s})")).collect::<Vec<_>>().join("\n")
            ));
        }
        if !b.meetings.is_empty() {
            body.push_str(&format!("\n## Meetings\n\n{}\n", b.meetings.iter().take(BRIEF_ITEMS).map(|m| format!("- {m}")).collect::<Vec<_>>().join("\n")));
        }
        out.push(Draft {
            path: format!("briefs/{name}.md"),
            kind: "brief".into(),
            title: b.title.trim().to_string(),
            when: format!("Anything about {}", b.title.trim()),
            source: "your work".into(),
            confidence: "confirmed".into(),
            updated_ms: b.last_seen_at,
            sources: vec![b.id.clone()],
            body,
        });
    }
    out
}

/// What the person's agents learned on their own, newest last.
pub fn agents_learned(items: &[(String, String, String)]) -> Option<Draft> {
    if items.is_empty() {
        return None;
    }
    let lines: Vec<String> = items.iter().map(|(at, agent, text)| format!("- {} {}: {}", at.get(..10).unwrap_or(at), agent, one_line(text))).collect();
    Some(Draft {
        path: "agents-learned.md".into(),
        kind: "agents-learned".into(),
        title: "What your agents learned".into(),
        when: "Any job an agent does: what other agents already found out".into(),
        source: "your agents".into(),
        confidence: "confirmed".into(),
        updated_ms: crate::jobs::now_ms() as i64,
        sources: Vec::new(),
        body: format!("# What your agents learned\n\n{}\n", lines.join("\n")),
    })
}

// ---- writing it ----------------------------------------------------------

pub fn read_index(root: &Path) -> Index {
    std::fs::read_to_string(root.join("index.json")).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
}

fn keep_version(root: &Path, path: &str, text: &str, at: i64) {
    let vdir = root.join(".versions").join(path.trim_end_matches(".md"));
    if std::fs::create_dir_all(&vdir).is_err() {
        return;
    }
    let _ = std::fs::write(vdir.join(format!("{at}.md")), text);
    let mut old: Vec<PathBuf> = std::fs::read_dir(&vdir).map(|r| r.filter_map(|e| e.ok().map(|e| e.path())).collect()).unwrap_or_default();
    old.sort();
    while old.len() > VERSIONS_KEPT {
        let _ = std::fs::remove_file(old.remove(0));
    }
}

#[derive(Debug, Default, PartialEq)]
pub struct WriteReport {
    pub written: usize,
    pub unchanged: usize,
    pub kept_theirs: usize,
    pub removed: usize,
}

/// Writes the drafts: a changed file again (its old text kept), an edited
/// file left as the person made it until its source changes, a file whose
/// source is gone removed (kept in `.versions/`). Then the index and README.
pub fn write_all(root: &Path, drafts: &[Draft], now: i64) -> WriteReport {
    let _ = std::fs::create_dir_all(root);
    let old = read_index(root);
    let old_by: HashMap<&str, &Entry> = old.entries.iter().map(|e| (e.path.as_str(), e)).collect();
    let mut report = WriteReport::default();
    let mut entries = Vec::new();
    for d in drafts {
        let path = root.join(&d.path);
        let source_hash = sha(&format!("{}\n{}", d.body, d.confidence));
        let on_disk = std::fs::read_to_string(&path).ok();
        let prev = old_by.get(d.path.as_str());
        let theirs = match (&on_disk, prev) {
            (Some(text), Some(p)) => sha(text) != p.written_hash,
            _ => false,
        };
        let same_source = prev.is_some_and(|p| p.source_hash == source_hash);
        if same_source && on_disk.is_some() {
            let mut e = (*prev.unwrap()).clone();
            e.edited = theirs;
            if theirs {
                report.kept_theirs += 1;
            } else {
                report.unchanged += 1;
            }
            entries.push(e);
            continue;
        }
        let version = prev.map(|p| p.version + 1).unwrap_or(1);
        if let Some(text) = &on_disk {
            keep_version(root, &d.path, text, now);
        }
        let text = render(d, version);
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if std::fs::write(&path, &text).is_ok() {
            report.written += 1;
        }
        entries.push(Entry {
            path: d.path.clone(),
            kind: d.kind.clone(),
            title: d.title.clone(),
            when: d.when.clone(),
            source: d.source.clone(),
            confidence: d.confidence.clone(),
            updated_ms: d.updated_ms,
            version,
            written_hash: sha(&text),
            source_hash,
            edited: false,
        });
    }
    // What is no longer learned goes, its last text kept.
    let now_paths: HashSet<&str> = drafts.iter().map(|d| d.path.as_str()).collect();
    for e in old.entries.iter().filter(|e| !now_paths.contains(e.path.as_str())) {
        let path = root.join(&e.path);
        if let Ok(text) = std::fs::read_to_string(&path) {
            keep_version(root, &e.path, &text, now);
            let _ = std::fs::remove_file(&path);
            if let Some(parent) = path.parent().filter(|p| *p != root) {
                let _ = std::fs::remove_dir(parent);
            }
            report.removed += 1;
        }
    }
    entries.sort_by(|a, b| (a.kind.as_str(), a.title.to_lowercase()).cmp(&(b.kind.as_str(), b.title.to_lowercase())));
    let index = Index { entries, refreshed_ms: now };
    let _ = std::fs::write(root.join("index.json"), serde_json::to_string_pretty(&index).unwrap_or_default());
    let _ = std::fs::write(root.join("README.md"), readme(&index));
    report
}

fn readme(index: &Index) -> String {
    let mut by: BTreeMap<&str, Vec<&Entry>> = BTreeMap::new();
    for e in &index.entries {
        by.entry(e.kind.as_str()).or_default().push(e);
    }
    let label = |k: &str| match k {
        "how-you-work" => "How you work",
        "skill" => "Skills",
        "brief" => "Your ongoing work",
        _ => "What your agents learned",
    };
    let mut out = String::from("# What Jelly has learned about you\n\nJelly writes these files from what it learns and keeps them up to date. Every agent, coding job and answer reads the ones that fit what it is doing. You can edit any of them.\n");
    for kind in ["how-you-work", "skill", "brief", "agents-learned"] {
        let Some(list) = by.get(kind) else { continue };
        out.push_str(&format!("\n## {}\n\n", label(kind)));
        for e in list {
            out.push_str(&format!("- [{}]({}): {}{}\n", e.title, e.path, e.when, if e.edited { " (edited by you)" } else { "" }));
        }
    }
    out
}

/// A file's body as the person last left it.
pub fn read_body(root: &Path, e: &Entry) -> String {
    std::fs::read_to_string(root.join(&e.path)).map(|t| body_of(&t)).unwrap_or_default()
}

// ---- the person's edits to How you work ----------------------------------

#[derive(Debug, Default, PartialEq)]
pub struct EditPlan {
    /// (procedure id, new line text)
    pub changed: Vec<(String, String)>,
    pub removed: Vec<String>,
    /// New lines they wrote, with the file's group.
    pub added: Vec<(String, String)>,
}

fn marked(line: &str) -> Option<(String, String)> {
    let at = line.find(MARK_OPEN)?;
    let id = line[at + MARK_OPEN.len()..].split("-->").next()?.trim().to_string();
    let text = line[..at].trim().trim_start_matches('-').trim().to_string();
    (!id.is_empty()).then_some((id, text))
}

/// Reads what the person changed in a How you work file against what Jelly
/// wrote: a marked line with other words is changed, a mark that is gone is
/// removed, an unmarked bullet is new.
pub fn edits_in(written: &str, now: &str, group: &str) -> EditPlan {
    let before: HashMap<String, String> = written.lines().filter_map(marked).collect();
    let mut plan = EditPlan::default();
    let mut still: HashSet<String> = HashSet::new();
    for line in now.lines() {
        let l = line.trim();
        if let Some((id, text)) = marked(l) {
            still.insert(id.clone());
            if before.get(&id).is_some_and(|b| b != &text) && !text.is_empty() {
                plan.changed.push((id, text));
            }
        } else if let Some(text) = l.strip_prefix("- ").or_else(|| l.strip_prefix("* ")) {
            let text = text.trim();
            if text.len() > 3 {
                plan.added.push((group.to_string(), text.to_string()));
            }
        }
    }
    for id in before.keys() {
        if !still.contains(id) {
            plan.removed.push(id.clone());
        }
    }
    plan.removed.sort();
    plan
}

/// A line of theirs, without the hunch note Jelly adds.
fn plain(text: &str) -> String {
    match text.find(" (a hunch, seen on") {
        Some(i) => text[..i].trim().to_string(),
        None => text.trim().to_string(),
    }
}

/// The kind a new line in a group's file is taught as.
fn kind_for(group: &str) -> (&'static str, &'static str) {
    match group {
        "writing" => ("style", ""),
        "videos" => ("preference", "videos"),
        "jelly" => ("preference", crate::procedural::SCOPE_JELLY),
        "workflow" => ("workflow", ""),
        "routine" => ("routine", ""),
        "lesson" => ("lesson", ""),
        _ => ("preference", ""),
    }
}

/// Applies the person's edits to How you work to procedural memory: their
/// word beats what was learned. Returns how many ways changed.
pub fn apply_edits(storage: &Storage, root: &Path, written_texts: &HashMap<String, String>) -> usize {
    let mut n = 0;
    for e in read_index(root).entries.iter().filter(|e| e.kind == "how-you-work") {
        let Ok(now) = std::fs::read_to_string(root.join(&e.path)) else { continue };
        if sha(&now) == e.written_hash {
            continue;
        }
        let Some(written) = written_texts.get(&e.path) else { continue };
        let group = e.path.split('/').nth(1).unwrap_or("preference");
        let plan = edits_in(written, &now, group);
        for (id, text) in &plan.changed {
            // What Jelly adds after the way itself (when, with whom, steps)
            // is not part of their wording; the steps it had are kept.
            let mut text = plain(text);
            for cut in [" When: ", " With ", " Steps: "] {
                if let Some(i) = text.find(cut) {
                    text.truncate(i);
                }
            }
            let (title, body) = match text.split_once(". ") {
                Some((t, b)) => (t.to_string(), b.trim_end_matches('.').to_string()),
                None => (text.trim_end_matches('.').to_string(), String::new()),
            };
            let steps = crate::procedural::get(storage, id).map(|p| p.steps).unwrap_or_default();
            if crate::procedural::edit(storage, id, &title, &body, &steps).is_ok() {
                n += 1;
            }
        }
        for id in &plan.removed {
            if crate::procedural::reject(storage, id).is_ok() {
                n += 1;
            }
        }
        for (group, text) in &plan.added {
            let (kind, scope) = kind_for(group);
            let text = plain(text);
            let (title, body) = match text.split_once(". ") {
                Some((t, b)) => (t.to_string(), b.to_string()),
                None => (text.clone(), String::new()),
            };
            if crate::procedural::teach(storage, kind, scope, &title, &body, &[]).is_ok() {
                n += 1;
            }
        }
    }
    n
}

// ---- keeping it up to date -------------------------------------------------

fn brief_inputs(storage: &Storage, now: i64) -> Vec<BriefInput> {
    let tasks: HashMap<String, crate::storage::Task> = storage.list_tasks().into_iter().map(|t| (t.id.clone(), t)).collect();
    // Work merged into another is said in that one's brief.
    let merged = crate::work_briefs::merged_into(storage);
    let all = storage.list_workstreams();
    let mut also: HashMap<String, Vec<String>> = HashMap::new();
    for w in &all {
        if let Some(into) = merged.get(&w.id) {
            also.entry(into.clone()).or_default().push(w.title.clone());
        }
    }
    all
        .into_iter()
        .filter(|w| w.status == "active" && !merged.contains_key(&w.id))
        .filter_map(|w| {
            let d = storage.workstream_detail(&w.id, now)?;
            let todos: Vec<(String, String)> = d
                .tasks
                .iter()
                .filter_map(|n| tasks.get(&n.id))
                .filter(|t| t.status == "open" || t.status == "snoozed" || t.status == "done")
                .map(|t| (t.description.clone(), if t.status == "done" { "done".to_string() } else { "open".to_string() }))
                .collect();
            Some(BriefInput {
                id: w.id.clone(),
                title: w.title.clone(),
                summary: w.summary.clone().unwrap_or_default(),
                status: w.status.clone(),
                first_seen_at: w.first_seen_at,
                last_seen_at: w.last_seen_at,
                minutes: w.minutes,
                people: d.people.iter().map(|p| p.label.clone()).collect(),
                meetings: d.meetings.iter().map(|m| m.label.clone()).collect(),
                todos,
                brief: storage.workstream_brief(&w.id).map(|(b, _, _)| b).unwrap_or_default(),
                also: also.remove(&w.id).unwrap_or_default(),
            })
        })
        .collect()
}

static WRITTEN: std::sync::OnceLock<std::sync::Mutex<HashMap<String, String>>> = std::sync::OnceLock::new();

/// What Jelly last wrote to each How you work file, for reading the
/// person's edits against it (kept on disk too, under `.written/`).
fn written_texts(root: &Path) -> HashMap<String, String> {
    let mut out = WRITTEN.get_or_init(Default::default).lock().unwrap().clone();
    for e in read_index(root).entries.iter().filter(|e| e.kind == "how-you-work") {
        if !out.contains_key(&e.path) {
            if let Ok(t) = std::fs::read_to_string(root.join(".written").join(&e.path)) {
                out.insert(e.path.clone(), t);
            }
        }
    }
    out
}

fn remember_written(root: &Path) {
    let mut map = WRITTEN.get_or_init(Default::default).lock().unwrap();
    for e in read_index(root).entries.iter().filter(|e| e.kind == "how-you-work") {
        if let Ok(t) = std::fs::read_to_string(root.join(&e.path)) {
            if sha(&t) == e.written_hash {
                let p = root.join(".written").join(&e.path);
                if let Some(parent) = p.parent() {
                    let _ = std::fs::create_dir_all(parent);
                }
                let _ = std::fs::write(&p, &t);
                map.insert(e.path.clone(), t);
            }
        }
    }
}

/// The whole library written again from what Jelly knows now. Runs on its
/// own thread: it reads agents' skills from their server.
pub fn refresh(app: &tauri::AppHandle) -> Result<WriteReport, String> {
    use tauri::Manager;
    let root = dir();
    let storage = app.state::<Storage>();
    let now = crate::jobs::now_ms() as i64;
    // Their edits first, so the files written next carry them.
    let changed = apply_edits(&storage, &root, &written_texts(&root));
    if changed > 0 {
        println!("[library] {changed} way(s) changed by your edits");
    }
    // Briefs of their ongoing work first, from its evidence, so the files
    // written next carry them (work_briefs.rs; capped and gated there).
    // What they said, wrote and decided is read by meaning, so each brief
    // opens with what is true now.
    crate::work_briefs::write_due_for(app, now);
    let mut drafts = how_you_work(&crate::procedural::active(&storage));
    if let Ok(all) = crate::skills_view::skills_all(app.clone()) {
        drafts.extend(skills(&all.skills));
    } else {
        // Agents' server not read: keep the skill files as they are.
        let root_index = read_index(&root);
        for e in root_index.entries.iter().filter(|e| e.kind == "skill") {
            drafts.push(Draft { path: e.path.clone(), kind: e.kind.clone(), title: e.title.clone(), when: e.when.clone(), source: e.source.clone(), confidence: e.confidence.clone(), updated_ms: e.updated_ms, sources: Vec::new(), body: read_body(&root, e) });
        }
    }
    drafts.extend(briefs(&brief_inputs(&storage, now)));
    crate::agents::refresh_learned_by_agents(&storage);
    if let Some(d) = agents_learned(&crate::agents::learned_by_agents(&storage)) {
        drafts.push(d);
    }
    let report = write_all(&root, &drafts, now);
    remember_written(&root);
    storage.set_string_setting("library_refreshed_at", &now.to_string());
    if report.written + report.removed > 0 {
        crate::picker::forget_picks();
    }
    println!("[library] written: {} changed, {} the same, {} kept as you edited them, {} removed", report.written, report.unchanged, report.kept_theirs, report.removed);
    Ok(report)
}

static SOON: AtomicU64 = AtomicU64::new(0);

/// Something it is written from changed: written again shortly, once for a
/// burst of changes.
pub fn refresh_soon(app: &tauri::AppHandle) {
    let mine = SOON.fetch_add(1, Ordering::SeqCst) + 1;
    let app = app.clone();
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_secs(SOON_S));
        if SOON.load(Ordering::SeqCst) != mine {
            return;
        }
        if let Err(e) = refresh(&app) {
            println!("[library] not written: {e}");
        }
    });
}

/// At start, and every few hours after.
pub fn start(app: &tauri::AppHandle) {
    let app = app.clone();
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_secs(120));
        loop {
            if let Err(e) = refresh(&app) {
                println!("[library] not written: {e}");
            }
            std::thread::sleep(std::time::Duration::from_millis(REFRESH_EVERY_MS as u64));
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::procedural::Procedure;

    fn proc(id: &str, kind: &str, scope: &str, title: &str, confidence: &str) -> Procedure {
        Procedure {
            id: id.into(),
            kind: kind.into(),
            scope: scope.into(),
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
            days_seen: if confidence == "tentative" { 1 } else { 4 },
            uses: 0,
            last_used_at: None,
            first_seen_at: 1,
            last_seen_at: 2,
            updated_at: 2,
            retired_reason: None,
            embedding: None,
        }
    }

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("jelly-library-{name}-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn how_you_work_marks_hunches_and_every_line_carries_its_way() {
        let ps = vec![proc("a1", "preference", "", "Short answers first", "confirmed"), proc("b2", "preference", "", "Bullets over prose", "tentative"), proc("c3", "lesson", "", "Check the date before booking", "user_confirmed")];
        let d = how_you_work(&ps);
        let pref = d.iter().find(|d| d.path == "how-you-work/preference/SKILL.md").unwrap();
        assert_eq!(pref.confidence, "mixed");
        assert!(pref.body.contains("## Confirmed\n\n- Short answers first <!-- p:a1 -->"), "{}", pref.body);
        assert!(pref.body.contains("Bullets over prose (a hunch, seen on 1 day) <!-- p:b2 -->"));
        let lesson = d.iter().find(|d| d.path == "how-you-work/lesson/SKILL.md").unwrap();
        assert_eq!(lesson.confidence, "confirmed");
        let text = render(pref, 1);
        assert!(text.starts_with("---\nname: how-you-like-things-done\ndescription: \"Any work Jelly does for you\""), "{text}");
        assert_eq!(body_of(&text), pref.body.trim());
    }

    #[test]
    fn a_file_is_written_versioned_kept_as_edited_and_removed_with_its_text_kept() {
        let root = tmp("write");
        let mk = |body: &str| Draft { path: "skills/luma-export/SKILL.md".into(), kind: "skill".into(), title: "Luma export".into(), when: "Exporting guests".into(), source: "Lead finder".into(), confidence: "confirmed".into(), updated_ms: 5, sources: vec!["s1".into()], body: body.into() };
        assert_eq!(write_all(&root, &[mk("Open the event, then Guests.")], 10).written, 1);
        assert_eq!(write_all(&root, &[mk("Open the event, then Guests.")], 11).unchanged, 1);
        // A new way of doing it: written again, the old text kept.
        assert_eq!(write_all(&root, &[mk("Open Guests, then Export CSV.")], 12).written, 1);
        let idx = read_index(&root);
        assert_eq!(idx.entries[0].version, 2);
        assert!(root.join(".versions/skills/luma-export/SKILL/12.md").exists());
        // The person edits it: kept as they left it, and read as theirs.
        let p = root.join("skills/luma-export/SKILL.md");
        let mine = std::fs::read_to_string(&p).unwrap().replace("Export CSV", "Export CSV, never the PDF");
        std::fs::write(&p, &mine).unwrap();
        let r = write_all(&root, &[mk("Open Guests, then Export CSV.")], 13);
        assert_eq!(r.kept_theirs, 1);
        assert!(read_body(&root, &read_index(&root).entries[0]).contains("never the PDF"));
        assert!(read_index(&root).entries[0].edited);
        assert!(std::fs::read_to_string(root.join("README.md")).unwrap().contains("(edited by you)"));
        // Nothing learned any more: the file goes, its text kept.
        assert_eq!(write_all(&root, &[], 14).removed, 1);
        assert!(!p.exists());
        assert!(root.join(".versions/skills/luma-export/SKILL/14.md").exists());
    }

    #[test]
    fn edits_to_how_you_work_change_drop_and_teach_ways() {
        let written = "## Confirmed\n\n- Short answers first <!-- p:a1 -->\n- Bullets over prose (a hunch, seen on 1 day) <!-- p:b2 -->\n- Reply within a day <!-- p:c3 -->\n";
        let now = "## Confirmed\n\n- Short answers first, then one example <!-- p:a1 -->\n- Reply within a day <!-- p:c3 -->\n- Never send on Sundays\n";
        let plan = edits_in(written, now, "preference");
        assert_eq!(plan.changed, vec![("a1".to_string(), "Short answers first, then one example".to_string())]);
        assert_eq!(plan.removed, vec!["b2".to_string()]);
        assert_eq!(plan.added, vec![("preference".to_string(), "Never send on Sundays".to_string())]);
        assert_eq!(plain("Bullets over prose (a hunch, seen on 1 day)"), "Bullets over prose");
    }

    #[test]
    fn edits_reach_procedural_memory() {
        let storage = Storage::in_memory_for_tests();
        let id = crate::procedural::teach(&storage, "preference", "", "Short answers first", "", &[]).unwrap();
        let root = tmp("apply");
        let ps = crate::procedural::active(&storage);
        let drafts = how_you_work(&ps);
        write_all(&root, &drafts, 10);
        let path = "how-you-work/preference/SKILL.md";
        let written = std::fs::read_to_string(root.join(path)).unwrap();
        let mut texts = HashMap::new();
        texts.insert(path.to_string(), written.clone());
        let edited = written.replace("- Short answers first", "- Short answers first, then one example").replace("Edit a line", "- Never send on Sundays\n\nEdit a line");
        std::fs::write(root.join(path), edited).unwrap();
        assert_eq!(apply_edits(&storage, &root, &texts), 2);
        let now = crate::procedural::active(&storage);
        assert!(now.iter().any(|p| p.id == id && p.title == "Short answers first, then one example"));
        assert!(now.iter().any(|p| p.title == "Never send on Sundays" && p.origin == "user"));
    }

    #[test]
    fn briefs_name_the_work_its_people_and_to_dos() {
        let b = BriefInput { id: "w1".into(), title: "Smart Jelly 2.0 launch".into(), summary: "The 2.0 release with the new site.".into(), status: "active".into(), first_seen_at: 1_795_000_000_000, last_seen_at: 1_795_700_000_000, minutes: 600, people: vec!["Sinead".into()], meetings: vec!["Launch review".into()], todos: vec![("Write the release email".into(), "open".into())], ..Default::default() };
        let d = &briefs(&[b])[0];
        assert_eq!(d.path, "briefs/smart-jelly-2-0-launch.md");
        assert!(d.body.contains("## People\n\n- Sinead") && d.body.contains("- Write the release email (open)") && d.body.contains("about 10 hours"));
        // Nothing known beyond a name: no brief.
        let bare = BriefInput { id: "w2".into(), title: "Asking to see the gallery".into(), minutes: 5, ..Default::default() };
        assert!(briefs(&[bare]).is_empty());
        let short = BriefInput { id: "w3".into(), title: "Accelerator form".into(), summary: "The application.".into(), minutes: 20, ..Default::default() };
        assert!(briefs(&[short])[0].body.contains("under an hour in all"));
        // Written from its evidence: the brief itself, with the names merged into it.
        let written = BriefInput { id: "w4".into(), title: "Pricing page".into(), brief: "A new pricing page.\n\nStatus: drafted.\n\n## Waiting\n\n- Numbers, on Sinead [t1]\n".into(), also: vec!["Plans page".into()], ..Default::default() };
        let d = &briefs(&[written])[0];
        assert!(d.body.contains("Also called: Plans page.") && d.body.contains("- Numbers, on Sinead [t1]") && !d.body.contains("Worked on since"), "{}", d.body);
    }

    #[test]
    fn slugs_are_plain_and_bounded() {
        assert_eq!(slug("Update Smart Jelly pitch copy (v2)!"), "update-smart-jelly-pitch-copy-v2");
        assert_eq!(slug("   "), "untitled");
        assert!(slug(&"a b ".repeat(80)).len() <= 60);
    }
}
