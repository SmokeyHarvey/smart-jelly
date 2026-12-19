//! What keeps a coding job on this Mac from wasting itself (after a review
//! of 20 jobs, 2026-11-27). A third of all job time went on cold builds in fresh copies,
//! no job could run the project's TypeScript check, three night jobs died
//! when the Mac slept, a finished change was thrown away at the time limit,
//! jobs were asked for work living in another of the person's projects, and
//! a public picture carried the person's own email address.
//!
//! Each piece here is generic: any project, any person.

use std::path::{Path, PathBuf};
use std::process::Command;

// ---- warm builds -------------------------------------------------------------------------------

/// Folders a walk never goes into: build output, packages, history.
const SKIP_DIRS: [&str; 8] = [".git", "target", "node_modules", "dist", "build", ".next", ".venv", "vendor"];

/// The project's folders up to `depth` below `root`, relative to it, root
/// included ("").
pub fn project_dirs(root: &Path, depth: usize) -> Vec<PathBuf> {
    let mut out = vec![PathBuf::new()];
    let mut frontier = vec![PathBuf::new()];
    for _ in 0..depth {
        let mut next = Vec::new();
        for rel in &frontier {
            let Ok(rd) = std::fs::read_dir(root.join(rel)) else { continue };
            for e in rd.flatten() {
                let name = e.file_name().to_string_lossy().to_string();
                if name.starts_with('.') || SKIP_DIRS.contains(&name.as_str()) {
                    continue;
                }
                if e.file_type().map(|t| t.is_dir()).unwrap_or(false) {
                    next.push(rel.join(&name));
                }
            }
        }
        out.extend(next.iter().cloned());
        frontier = next;
        if frontier.is_empty() {
            break;
        }
    }
    out
}

/// The lockfiles a JavaScript project keeps its exact packages in.
const LOCKFILES: [&str; 5] = ["package-lock.json", "pnpm-lock.yaml", "yarn.lock", "bun.lockb", "bun.lock"];

/// Whether two folders pin exactly the same packages: a lockfile that is in
/// both, byte for byte the same, and none in only one of them.
pub fn same_packages(a: &Path, b: &Path) -> bool {
    let mut any = false;
    for name in LOCKFILES {
        match (std::fs::read(a.join(name)).ok(), std::fs::read(b.join(name)).ok()) {
            (Some(x), Some(y)) if x == y => any = true,
            (None, None) => {}
            _ => return false,
        }
    }
    any
}

/// A copy of a folder that costs no disk until either side changes
/// (macOS APFS clones). False where that isn't possible.
fn clone_dir(from: &Path, to: &Path) -> bool {
    if !cfg!(target_os = "macos") {
        return false;
    }
    if let Some(parent) = to.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    Command::new("/bin/cp").arg("-c").arg("-R").arg(from).arg(to).status().map(|s| s.success()).unwrap_or(false)
}

/// The build cache every job on one project shares, outside the job's copy
/// so cleaning a finished copy keeps it warm for the next job.
pub fn build_cache(jobs_dir: &Path, project: &str) -> PathBuf {
    let safe: String = project.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' }).collect();
    jobs_dir.join("build-cache").join(if safe.is_empty() { "project".to_string() } else { safe })
}

/// What a job starts with so the project's checks run: a shared Rust build
/// cache (seeded once from the person's own build, when they have one) and,
/// for each JavaScript package whose lockfile matches the person's copy,
/// their installed packages. Returns the environment to run the tool with
/// and one plain line for the job's instructions; nothing when the project
/// needs neither.
pub fn warm(repo: &Path, wt: &Path, cache: &Path) -> (Vec<(String, String)>, Option<String>) {
    let dirs = project_dirs(wt, 4);
    let mut env = Vec::new();
    let mut said = Vec::new();
    // Rust: one target folder for every job on this project.
    if let Some(rel) = dirs.iter().find(|rel| wt.join(rel).join("Cargo.lock").is_file()) {
        let target = cache.join("target");
        if !target.is_dir() {
            let theirs = repo.join(rel).join("target").join("debug");
            if theirs.is_dir() {
                let seeded = clone_dir(&theirs, &target.join("debug"));
                println!("[coding] build cache {} from the person's own build", if seeded { "seeded" } else { "not seeded" });
            }
            let _ = std::fs::create_dir_all(&target);
        }
        env.push(("CARGO_TARGET_DIR".to_string(), target.display().to_string()));
        said.push("the Rust build cache");
    }
    // JavaScript: their installed packages, only where they match exactly.
    let mut packages = 0;
    for rel in &dirs {
        let (ours, theirs) = (wt.join(rel), repo.join(rel));
        if ours.join("package.json").is_file() && !ours.join("node_modules").exists() && theirs.join("node_modules").is_dir() && same_packages(&theirs, &ours) && clone_dir(&theirs.join("node_modules"), &ours.join("node_modules")) {
            packages += 1;
        }
    }
    if packages > 0 {
        said.push("the installed packages");
    }
    if said.is_empty() {
        return (env, None);
    }
    (env, Some(format!("This copy already has {} from the person's own work, so the project's checks run here: run them as the project's guide says (for example the type check and the tests). Never install, update or remove packages; if a check needs something not installed, say so in your summary.", said.join(" and "))))
}

// ---- staying awake -----------------------------------------------------------------------------

/// Keeps the Mac from sleeping while the job's tool runs, for as long as
/// that process lives and no longer (three night jobs died when the Mac
/// slept, 2026-11-17 to 19). A closed lid on battery can still sleep it;
/// `slept` then notices. Nothing on other systems.
pub fn stay_awake_while(pid: u32) {
    if !cfg!(target_os = "macos") {
        return;
    }
    let _ = Command::new("/usr/bin/caffeinate").args(["-i", "-s", "-w", &pid.to_string()]).spawn();
}

/// Whether the computer slept during a run: the wall clock moved on while
/// the monotonic clock, which stops in sleep on macOS, did not.
pub fn slept(wall: std::time::SystemTime, mono: std::time::Instant) -> bool {
    let wall_s = wall.elapsed().map(|d| d.as_secs()).unwrap_or(0);
    let mono_s = mono.elapsed().as_secs();
    wall_s > mono_s + 60
}

/// How a run that did not finish by itself is told when it still changed
/// files: kept for review, in plain words, never "failed".
pub fn unfinished_words(timed_out: bool, slept: bool) -> &'static str {
    if timed_out {
        "It ran out of time before its checks finished. What it changed is kept for you to review; the checks still need to run."
    } else if slept {
        "The computer went to sleep before its checks finished. What it changed is kept for you to review; the checks still need to run."
    } else {
        "It stopped before its checks finished. What it changed is kept for you to review; the checks still need to run."
    }
}

// ---- the right project ---------------------------------------------------------------------------

/// The start of a project's README, for telling projects apart.
pub fn readme_head(dir: &Path) -> String {
    for name in ["README.md", "README", "readme.md", "Readme.md"] {
        if let Ok(t) = std::fs::read_to_string(dir.join(name)) {
            return t.lines().filter(|l| !l.trim().is_empty()).take(6).collect::<Vec<_>>().join(" ").chars().take(400).collect();
        }
    }
    String::new()
}

/// A project, for the reach check: its name, what its README says, and its
/// top folders.
pub fn describe(name: &str, dir: &Path) -> String {
    let tops: Vec<String> = project_dirs(dir, 1).into_iter().filter(|p| !p.as_os_str().is_empty()).map(|p| p.display().to_string()).take(14).collect();
    format!("{name}: {} (folders: {})", readme_head(dir), tops.join(", "))
}

/// Whether a job also needs another of the person's projects.
const REACH_SYSTEM: &str = crate::named_prompt!("job_care.reach_system", "A coding job is about to run in ONE project folder. Say whether the job also needs changes in one of the person's OTHER projects to be done in full (for example the phone pages or the server live in another project). Input: THE JOB, THIS PROJECT and THEIR OTHER PROJECTS, each with a short description. Judge from what each project is, by its description and folders, and from what the job asks. Most jobs need only their own project: say none unless a part of the job plainly lives elsewhere. Reply with JSON only: {\"others\": [the names of the other projects it needs, from the list, or empty], \"why\": \"one short plain sentence naming the part that lives there, or empty\"}");

/// The other projects a job needs, by name, with why. The model decides;
/// none when it couldn't be asked. No lock is held: called on the job's thread.
pub fn other_projects_needed(task: &str, here: &str, others: &[String]) -> Option<(Vec<String>, String)> {
    if others.is_empty() {
        return None;
    }
    let prompt = format!("THE JOB: {}\n\nTHIS PROJECT: {here}\n\nTHEIR OTHER PROJECTS:\n{}", task.chars().take(1_500).collect::<String>(), others.join("\n"));
    let raw = crate::openai::generate_json(REACH_SYSTEM, &prompt, "coding_reach").ok()?;
    parse_reach(&raw)
}

pub fn parse_reach(raw: &str) -> Option<(Vec<String>, String)> {
    let v: serde_json::Value = serde_json::from_str(raw.get(raw.find('{')?..=raw.rfind('}')?)?).ok()?;
    let names: Vec<String> = v.get("others")?.as_array()?.iter().filter_map(|n| n.as_str()).map(|n| n.trim().to_string()).filter(|n| !n.is_empty()).collect();
    let why = v.get("why").and_then(|w| w.as_str()).unwrap_or("").trim().to_string();
    Some((names, why))
}

/// What Jelly says up front when part of a job lives in a project it cannot
/// change from here.
pub fn reach_words(needed: &[String], why: &str, can_start: &[String]) -> String {
    let names = needed.join(" and ");
    let mut s = format!("Part of this lives in {names}, which this job can't change from here{}", if why.is_empty() { ".".to_string() } else { format!(": {}", why.trim_end_matches('.')) + "." });
    s.push_str(" I'll do the part in this project.");
    let unreachable: Vec<&String> = needed.iter().filter(|n| !can_start.iter().any(|c| c.eq_ignore_ascii_case(n))).collect();
    if !can_start.is_empty() {
        s.push_str(&format!(" Ask me for a job in {} for the rest.", can_start.join(" and ")));
    }
    if !unreachable.is_empty() {
        let list: Vec<&str> = unreachable.iter().map(|n| n.as_str()).collect();
        s.push_str(&format!(" To let me work in {} too, add it under Coding in Settings, Connected apps.", list.join(" and ")));
    }
    s
}

// ---- pictures for the public -------------------------------------------------------------------

/// The rule every picture job follows, for pictures that may be published.
pub const PUBLIC_PICTURES: &str = "Pictures meant for publishing must not show real private details of anyone (such as an email address, phone number, address, account number or message), or real people or companies from the person's data unless the job asks for them: invent plausible ones. They must also look finished, with no working labels such as \"mockup\" or \"draft\" and no placeholder content.";

/// Reads the words on pictures that may be published, before they are shown.
const PICTURE_CHECK_SYSTEM: &str = crate::named_prompt!("job_care.picture_check_system", "You check the words on pictures a coding job made for a person, before they see them, when the pictures may be published. Input: THE JOB and THE PICTURES, each as its name followed by the words it shows. Find only these problems: a real-looking private detail (an email address, a phone number, a street address, an account or order number, a private message) that the job did not ask to be shown, and working labels or placeholders (\"mockup\", \"draft\", \"for review\", \"placeholder\", \"lorem ipsum\", \"TODO\", \"text here\"). A feature honestly marked as coming soon is fine. Reply with JSON only: {\"problems\": [\"picture name: what is wrong, in one short plain sentence\"], \"fix\": \"one instruction to remake them without these problems\" or null}");

/// The words a picture's page shows, without its markup.
pub fn page_words(html: &str) -> String {
    let mut out = String::new();
    let mut in_tag = false;
    // ASCII only, so every byte stays where it was in `html`.
    let lower = html.to_ascii_lowercase();
    // Styles and scripts are not words on the picture.
    let mut skip_to: Option<usize> = None;
    for (i, c) in html.char_indices() {
        if let Some(end) = skip_to {
            if i < end {
                continue;
            }
            skip_to = None;
        }
        if c == '<' {
            for (open, close) in [("<style", "</style>"), ("<script", "</script>")] {
                if lower[i..].starts_with(open) {
                    skip_to = lower[i..].find(close).map(|e| i + e + close.len());
                }
            }
            if skip_to.is_some() {
                continue;
            }
            in_tag = true;
            out.push(' ');
            continue;
        }
        if c == '>' && in_tag {
            in_tag = false;
            continue;
        }
        if !in_tag {
            out.push(c);
        }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(3_000).collect()
}

/// Problems on pictures that may be published, and how to fix them, as the
/// model reads them. None when it couldn't be asked or there was nothing.
pub fn check_pictures(task: &str, pages: &[(String, String)]) -> Option<(Vec<String>, Option<String>)> {
    let shown: Vec<String> = pages.iter().filter(|(_, w)| !w.trim().is_empty()).map(|(n, w)| format!("{n}: {w}")).collect();
    if shown.is_empty() {
        return None;
    }
    let prompt = format!("THE JOB: {}\n\nTHE PICTURES:\n{}", task.chars().take(1_200).collect::<String>(), shown.join("\n\n"));
    let raw = crate::openai::generate_json(PICTURE_CHECK_SYSTEM, &prompt, "coding_picture_check").ok()?;
    parse_picture_check(&raw)
}

pub fn parse_picture_check(raw: &str) -> Option<(Vec<String>, Option<String>)> {
    let v: serde_json::Value = serde_json::from_str(raw.get(raw.find('{')?..=raw.rfind('}')?)?).ok()?;
    let problems: Vec<String> = v.get("problems")?.as_array()?.iter().filter_map(|p| p.as_str()).map(|p| p.trim().to_string()).filter(|p| !p.is_empty()).take(6).collect();
    let fix = v.get("fix").and_then(|f| f.as_str()).map(|f| f.trim().to_string()).filter(|f| !f.is_empty() && f != "null");
    Some((problems, fix))
}

/// The check, in the shape the card already shows for a code change.
pub fn picture_check_value(problems: &[String], fix: Option<&str>) -> serde_json::Value {
    if problems.is_empty() {
        serde_json::json!({ "verdict": "ready", "notes": [], "fix": null })
    } else {
        serde_json::json!({ "verdict": "fix", "notes": problems, "fix": fix })
    }
}

// ---- work already waiting --------------------------------------------------------------------

/// What Jelly says instead of starting a second job on a loop that already
/// has a change waiting for review or a job at work (2026-11-02 to 27: one
/// loop was coded four times, the first change waiting unseen all along).
pub fn already_words(state: &str, when: &str) -> String {
    match state {
        "working" => "A job is already working on this. I left it to finish instead of starting a second one; it shows here when it's done.".to_string(),
        _ => format!("This already has a change waiting for your approval{}. Review it on its card first, or tell me to redo it.", if when.is_empty() { String::new() } else { format!(", from {when}") }),
    }
}

/// Every named prompt in this file, for the registry test.
#[cfg(test)]
pub(crate) fn named_prompts() -> Vec<String> {
    vec![REACH_SYSTEM.to_string(), PICTURE_CHECK_SYSTEM.to_string()]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("jelly_job_care_{name}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn packages_are_shared_only_when_the_lockfile_matches_exactly() {
        let (a, b) = (tmp("lock_a"), tmp("lock_b"));
        assert!(!same_packages(&a, &b), "no lockfile, nothing to match");
        std::fs::write(a.join("package-lock.json"), "{\"v\":1}").unwrap();
        assert!(!same_packages(&a, &b), "a lockfile in one only");
        std::fs::write(b.join("package-lock.json"), "{\"v\":1}").unwrap();
        assert!(same_packages(&a, &b));
        std::fs::write(b.join("package-lock.json"), "{\"v\":2}").unwrap();
        assert!(!same_packages(&a, &b), "changed packages are not shared");
    }

    #[test]
    fn the_walk_skips_build_output_and_packages() {
        let root = tmp("walk");
        for d in ["apps/desktop/src", "apps/desktop/node_modules/x", "target/debug", ".git/objects", "crates/core"] {
            std::fs::create_dir_all(root.join(d)).unwrap();
        }
        let dirs: Vec<String> = project_dirs(&root, 3).into_iter().map(|p| p.display().to_string()).collect();
        assert!(dirs.contains(&"apps/desktop".to_string()) && dirs.contains(&"crates/core".to_string()));
        assert!(dirs.iter().all(|d| !d.contains("node_modules") && !d.starts_with("target") && !d.starts_with(".git")));
    }

    #[test]
    fn a_rust_project_gets_the_shared_build_cache_and_says_so() {
        let (repo, wt, jobs) = (tmp("warm_repo"), tmp("warm_wt"), tmp("warm_jobs"));
        std::fs::write(wt.join("Cargo.lock"), "x").unwrap();
        let cache = build_cache(&jobs, "jelly-line");
        let (env, said) = warm(&repo, &wt, &cache);
        assert_eq!(env, vec![("CARGO_TARGET_DIR".to_string(), cache.join("target").display().to_string())]);
        let said = said.unwrap();
        assert!(said.contains("Never install"), "{said}");
        // The cache lives outside the copy, so cleaning the copy keeps it.
        assert!(!cache.starts_with(&wt));
        // A project with nothing to warm gets nothing.
        let plain = tmp("warm_plain");
        assert_eq!(warm(&repo, &plain, &cache), (vec![], None));
    }

    #[test]
    fn sleep_is_told_from_the_clocks() {
        let now = std::time::SystemTime::now();
        assert!(!slept(now, std::time::Instant::now()));
        let earlier = now - std::time::Duration::from_secs(600);
        assert!(slept(earlier, std::time::Instant::now()), "ten minutes of wall time with no monotonic time is sleep");
    }

    #[test]
    fn unfinished_work_is_kept_in_plain_words() {
        for (t, s) in [(true, false), (false, true), (false, false)] {
            let w = unfinished_words(t, s);
            assert!(w.contains("kept for you to review") && !w.to_lowercase().contains("fail"), "{w}");
        }
    }

    #[test]
    fn reach_answers_are_read_safely_and_said_plainly() {
        assert_eq!(parse_reach("{\"others\":[\"jellysync-proxy\"],\"why\":\"the phone pages are there\"}"), Some((vec!["jellysync-proxy".to_string()], "the phone pages are there".to_string())));
        assert_eq!(parse_reach("{\"others\":[],\"why\":\"\"}"), Some((vec![], String::new())));
        assert_eq!(parse_reach("not json"), None);
        let s = reach_words(&["jellysync-proxy".into()], "the phone pages are there", &[]);
        assert!(s.contains("can't change from here") && s.contains("Settings") && !s.contains('—'), "{s}");
        let s = reach_words(&["jellysync-proxy".into()], "", &["jellysync-proxy".into()]);
        assert!(s.contains("Ask me for a job in jellysync-proxy") && !s.contains("Settings"), "{s}");
    }

    #[test]
    fn picture_words_leave_out_markup_styles_and_scripts() {
        let html = "<html><head><style>.a{color:red}</style><script>var x=1</script></head><body><h1>Writes like you</h1><p>Contact: jo@example.com</p></body></html>";
        let w = page_words(html);
        assert_eq!(w, "Writes like you Contact: jo@example.com");
    }

    #[test]
    fn a_picture_check_reads_problems_and_shows_as_a_fix() {
        let (p, fix) = parse_picture_check("{\"problems\":[\"post-1: shows a real email address\"],\"fix\":\"Use a made-up address.\"}").unwrap();
        assert_eq!(p.len(), 1);
        let v = picture_check_value(&p, fix.as_deref());
        assert_eq!(v["verdict"], "fix");
        assert_eq!(picture_check_value(&[], None)["verdict"], "ready");
        assert_eq!(parse_picture_check("{\"problems\":[],\"fix\":null}"), Some((vec![], None)));
        assert!(PUBLIC_PICTURES.contains("email") && PUBLIC_PICTURES.contains("mockup"));
    }

    #[test]
    fn a_second_job_is_never_started_over_waiting_work() {
        assert!(already_words("review", "2 Nov").contains("waiting for your approval, from 2 Nov"));
        assert!(already_words("working", "").contains("already working"));
    }
}
