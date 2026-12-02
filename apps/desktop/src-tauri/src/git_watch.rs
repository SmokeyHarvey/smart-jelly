//! Closing software work on the evidence a commit is.
//!
//! **The gap.** Resolution closes a task when a real message settles it,
//! and progress tracking watches documents in Keynote, Word and Figma.
//! Neither has ever looked at code. The reader's dominant kind of task is
//! development work, so "Preserve Ask Jelly conversation summaries" sat
//! open on 2026-09-26 after the work was done, committed and pushed --
//! Jelly was watching VS Code the whole time and had no path from
//! "someone is typing in an editor" to "this task is finished".
//!
//! **Why commits, and not the editor.** An editor window says a file was
//! open. A commit says what was DONE, in the author's own words, and it
//! can be checked afterwards -- the same standard every other kind of
//! evidence here is held to. It is also the honest boundary: work that
//! has not been committed is not finished by the reader's own definition.
//!
//! **Never closed on its own.** A commit that plainly does a task is
//! proposed as "looks finished" on the task's thread in Today, with the
//! commit message as the evidence and Yes/Not yet beside it. That is the
//! standing rule for work (as opposed to messages): surfaced,
//! never auto-closed. A commit message is a claim, and a claim is not a
//! settlement until the person it was made to says so.
//!
//! **Which repositories.** The ones VS Code has open or recently had open,
//! read from its own `storage.json`, plus any the reader lists in the
//! `git_watch_repos` setting. Nothing is scanned for; a folder the reader
//! has never opened in an editor is not one they are working in.
//!
//! **Cost.** One `git log` per repository per tick, which is cheap. A model
//! call only when a repository has a NEW commit and there are open tasks
//! -- a few times a day at most -- and each commit is judged exactly once,
//! by a per-repository watermark.

use crate::storage::Storage;
use std::path::{Path, PathBuf};

/// A commit the watcher has not seen before.
#[derive(Debug, Clone, PartialEq)]
pub struct Commit {
    pub hash: String,
    /// Seconds since the epoch, the committer's clock.
    pub at: i64,
    pub subject: String,
    pub body: String,
    pub files: Vec<String>,
}

/// Where each repository's watermark lives.
fn watermark_key(repo: &Path) -> String {
    format!("git_watch::{}", repo.display())
}

/// A repository never seen before starts here rather than at the dawn of
/// its history: proposing a close for every commit of the last year would
/// be a flood of proposals about work already reflected in the task list.
const FIRST_LOOK_BACK_SECS: i64 = 60 * 60;

/// The repositories the reader works in: the ones their editors have
/// open or recently had open, the folders they gave Jelly for coding
/// jobs, their own list, and a repository beside one of those that they
/// committed to lately.
///
/// The last was added 2026-11-23: the Windows app was published from a
/// repository worked in only from a terminal beside the watched one, so
/// no commit that published it was ever read and the task stayed open.
pub fn repositories(storage: &Storage) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = Vec::new();
    let mut push = |p: PathBuf| {
        if p.join(".git").exists() && !out.contains(&p) {
            out.push(p);
        }
    };
    for uri in editor_folder_uris() {
        if let Some(p) = folder_from_uri(&uri) {
            push(p);
        }
    }
    for f in crate::coding::folders(storage) {
        push(PathBuf::from(f.path));
    }
    for line in storage.get_string_setting("git_watch_repos", "").lines() {
        let line = line.trim();
        if !line.is_empty() {
            push(PathBuf::from(line));
        }
    }
    for p in worked_in_beside(&out) {
        if !out.contains(&p) {
            out.push(p);
        }
    }
    out
}

/// How recent a commit of the reader's own makes a neighbouring
/// repository one they are working in.
const BESIDE_WORKED_IN_SECS: i64 = 14 * 24 * 60 * 60;
/// The neighbours are found again this often, not on every pass.
const BESIDE_EVERY_SECS: i64 = 30 * 60;

/// Repositories in the same folder as a known one that the same person
/// committed to in the last two weeks. Not a scan of the disk: only the
/// folders that already hold a repository the reader works in, and only
/// work that is theirs by git's own record of who they are.
fn worked_in_beside(known: &[PathBuf]) -> Vec<PathBuf> {
    static FOUND: std::sync::Mutex<Option<(i64, Vec<PathBuf>, Vec<PathBuf>)>> = std::sync::Mutex::new(None);
    let now = crate::jobs::now_ms() / 1000;
    if let Ok(guard) = FOUND.lock() {
        if let Some((at, for_known, found)) = guard.as_ref() {
            if now - at < BESIDE_EVERY_SECS && for_known == known {
                return found.clone();
            }
        }
    }
    let found = beside(known, now - BESIDE_WORKED_IN_SECS);
    if let Ok(mut guard) = FOUND.lock() {
        *guard = Some((now, known.to_vec(), found.clone()));
    }
    found
}

/// The search itself, apart from the clock and the cache so it is tested.
pub fn beside(known: &[PathBuf], since: i64) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = Vec::new();
    let mut parents: Vec<(PathBuf, String)> = Vec::new();
    for repo in known {
        let Some(parent) = repo.parent() else { continue };
        if parents.iter().any(|(p, _)| p == parent) {
            continue;
        }
        let who = git_text(repo, &["config", "user.email"]);
        if !who.is_empty() {
            parents.push((parent.to_path_buf(), who));
        }
    }
    for (parent, who) in parents {
        let Ok(entries) = std::fs::read_dir(&parent) else { continue };
        for entry in entries.flatten() {
            let p = entry.path();
            if known.contains(&p) || out.contains(&p) || !p.join(".git").exists() {
                continue;
            }
            // Theirs, and lately: one commit by them since then is enough.
            let last = git_text(&p, &["log", "-1", "--no-merges", "--format=%H", &format!("--since={}", iso(since)), &format!("--author={who}")]);
            if !last.is_empty() {
                out.push(p);
            }
        }
    }
    out.sort();
    out
}

fn git_text(repo: &Path, args: &[&str]) -> String {
    std::process::Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(args)
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_default()
}

/// Every `file://` folder VS Code has recorded, in whatever key it keeps
/// them under this year. Walked rather than addressed, because the keys
/// (`backupWorkspaces`, `windowsState`, `profileAssociations`) have moved
/// between versions and any one of them is a guess.
fn editor_folder_uris() -> Vec<String> {
    let mut uris = Vec::new();
    // VS Code and the editors built on it keep the same file under their
    // own name: a person who codes in one of the others was not watched
    // at all before 2026-11-23.
    let Some(base) = dirs::config_dir() else { return uris };
    for editor in ["Code", "Code - Insiders", "Cursor", "Windsurf", "VSCodium"] {
        let path = base.join(editor).join("User/globalStorage/storage.json");
        let Ok(text) = std::fs::read_to_string(&path) else { continue };
        let Ok(value) = serde_json::from_str::<serde_json::Value>(&text) else { continue };
        collect_file_uris(&value, &mut uris);
    }
    uris
}

fn collect_file_uris(v: &serde_json::Value, out: &mut Vec<String>) {
    match v {
        serde_json::Value::String(s) if s.starts_with("file://") => out.push(s.clone()),
        serde_json::Value::Array(a) => a.iter().for_each(|x| collect_file_uris(x, out)),
        serde_json::Value::Object(o) => {
            for (k, x) in o {
                // Keys are folder URIs too, in `profileAssociations`.
                if k.starts_with("file://") {
                    out.push(k.clone());
                }
                collect_file_uris(x, out);
            }
        }
        _ => {}
    }
}

/// `file:///Users/x/My%20Repo` -> `/Users/x/My Repo`.
pub fn folder_from_uri(uri: &str) -> Option<PathBuf> {
    let rest = uri.strip_prefix("file://")?;
    let mut bytes = Vec::with_capacity(rest.len());
    let raw = rest.as_bytes();
    let mut i = 0;
    while i < raw.len() {
        if raw[i] == b'%' && i + 2 < raw.len() {
            if let Ok(b) = u8::from_str_radix(std::str::from_utf8(&raw[i + 1..i + 3]).ok()?, 16) {
                bytes.push(b);
                i += 3;
                continue;
            }
        }
        bytes.push(raw[i]);
        i += 1;
    }
    let s = String::from_utf8(bytes).ok()?;
    if s.is_empty() { None } else { Some(PathBuf::from(s)) }
}

/// Commits in `repo` newer than `since` (epoch seconds), oldest first.
///
/// One `git log` with a record separator the message cannot contain, then
/// one `diff-tree` per commit for its files. Merges are skipped: their
/// message says "Merge branch", which is about the repository, not the
/// work.
pub fn new_commits(repo: &Path, since: i64) -> Vec<Commit> {
    let out = std::process::Command::new("git")
        .arg("-C")
        .arg(repo)
        .args([
            "log",
            "--no-merges",
            &format!("--since={}", iso(since)),
            "--format=%H%x1f%ct%x1f%s%x1f%b%x1e",
        ])
        .output();
    let Ok(out) = out else { return Vec::new() };
    if !out.status.success() {
        return Vec::new();
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let mut commits: Vec<Commit> = parse_log(&text);
    for c in &mut commits {
        c.files = files_of(repo, &c.hash);
    }
    // git gives newest first; the reader's timeline runs the other way.
    commits.reverse();
    commits
}

/// Epoch seconds as the date git reads unambiguously.
///
/// Not `--since=@<epoch>`: git treats `@0` as "nothing" and, measured on
/// this checkout, `@1` returned 171 commits where `1970-01-01` returned
/// all 225. Whatever approxidate is doing with small numbers, a full ISO
/// timestamp is the same date at every value.
fn iso(epoch_secs: i64) -> String {
    chrono::DateTime::from_timestamp(epoch_secs.max(0), 0)
        .unwrap_or_default()
        .format("%Y-%m-%dT%H:%M:%SZ")
        .to_string()
}

/// The `%H%x1f%ct%x1f%s%x1f%b%x1e` format back into commits.
pub fn parse_log(text: &str) -> Vec<Commit> {
    text.split('\x1e')
        .filter_map(|rec| {
            let rec = rec.trim_matches(|c| c == '\n' || c == '\r');
            let mut parts = rec.splitn(4, '\x1f');
            let hash = parts.next()?.trim();
            if hash.is_empty() {
                return None;
            }
            let at = parts.next()?.trim().parse().ok()?;
            let subject = parts.next().unwrap_or("").trim().to_string();
            let body = parts.next().unwrap_or("").trim().to_string();
            Some(Commit { hash: hash.to_string(), at, subject, body, files: Vec::new() })
        })
        .collect()
}

fn files_of(repo: &Path, hash: &str) -> Vec<String> {
    let out = std::process::Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(["diff-tree", "--no-commit-id", "--name-only", "-r", hash])
        .output();
    let Ok(out) = out else { return Vec::new() };
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(String::from)
        .collect()
}

/// Reads `{"tasks": [{"task": 3, "why": "..."}, ...]}` -- and the older
/// one-slot `{"task": 3, "why": "..."}`, in case a cached answer still
/// has that shape. Zero, out of range, or anything unreadable is left
/// out; an unreadable reply is "none of them" -- a commit the model is
/// unsure about proposes nothing, which is the cheap failure.
///
/// A list, not one slot, since 2026-09-26: a commit that pushed four
/// pieces of work at once ("Give Ask Jelly a memory…, and close code
/// work on the commit") was judged to finish exactly one task, and the
/// "bye bye" task it also finished stayed open with the commit that did
/// it already behind the watermark.
/// `true` only when the judge said \"high\"; a missing or other answer is
/// unsure, and unsure proposes rather than closes.
fn sure(item: &serde_json::Value) -> bool {
    item["confidence"].as_str().map(|c| c.eq_ignore_ascii_case("high")).unwrap_or(false)
}

/// The judge said the commit did part of the task, not all of it.
fn advances(item: &serde_json::Value) -> bool {
    item["outcome"].as_str().map(|o| o.eq_ignore_ascii_case("advances")).unwrap_or(false)
}

/// An advance is real only when what is left is a part of the task, not
/// the task again (2026-11-09: the first pass named six "advances" whose
/// `left` was the whole task, word for word: nothing had been done).
pub fn left_is_a_part(left: &str, description: &str) -> bool {
    let squash = |t: &str| t.chars().filter(|c| c.is_alphanumeric() || c.is_whitespace()).collect::<String>().split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase();
    let (l, d) = (squash(left), squash(description));
    !l.is_empty() && l != d && l.len() < d.len()
}

/// `(task index, why, sure)` per task the judge said the commit
/// COMPLETES. A part done is not a finish: those come from
/// `parse_advances` (2026-11-09: "integrate X and ask Y to check it" sat
/// at "Help me start" for 17 days after the integrating commit).
pub fn parse_verdict(raw: &str, count: usize) -> Vec<(usize, String, bool)> {
    let (Some(start), Some(end)) = (raw.find('{'), raw.rfind('}')) else { return Vec::new() };
    let Ok(v) = serde_json::from_str::<serde_json::Value>(&raw[start..=end]) else { return Vec::new() };
    let one = |item: &serde_json::Value| -> Option<(usize, String, bool)> {
        if advances(item) {
            return None;
        }
        let n = item["task"].as_u64()? as usize;
        if n == 0 || n > count {
            return None;
        }
        Some((n - 1, item["why"].as_str().unwrap_or("").trim().to_string(), sure(item)))
    };
    let mut out: Vec<(usize, String, bool)> = match v["tasks"].as_array() {
        Some(items) => items.iter().filter_map(one).collect(),
        None => one(&v).into_iter().collect(),
    };
    out.sort_by_key(|(i, _, _)| *i);
    out.dedup_by_key(|(i, _, _)| *i);
    out
}

/// `(task index, why, what is left)` per task the judge said the commit
/// ADVANCES: a real part done, the rest named.
pub fn parse_advances(raw: &str, count: usize) -> Vec<(usize, String, String)> {
    let (Some(start), Some(end)) = (raw.find('{'), raw.rfind('}')) else { return Vec::new() };
    let Ok(v) = serde_json::from_str::<serde_json::Value>(&raw[start..=end]) else { return Vec::new() };
    let one = |item: &serde_json::Value| -> Option<(usize, String, String)> {
        if !advances(item) {
            return None;
        }
        let n = item["task"].as_u64()? as usize;
        if n == 0 || n > count {
            return None;
        }
        Some((n - 1, item["why"].as_str().unwrap_or("").trim().to_string(), item["left"].as_str().unwrap_or("").trim().to_string()))
    };
    let mut out: Vec<(usize, String, String)> = match v["tasks"].as_array() {
        Some(items) => items.iter().filter_map(one).collect(),
        None => one(&v).into_iter().collect(),
    };
    out.sort_by_key(|(i, _, _)| *i);
    out.dedup_by_key(|(i, _, _)| *i);
    out
}

/// Reads `{"commit": 3, "why": "..."}` from the one-task-many-commits
/// judgement. Zero, out of range, or unreadable is "none"; a commit that
/// only advanced the task is not a pick (see `parse_commit_advance`).
pub fn parse_commit_pick(raw: &str, count: usize) -> Option<(usize, String, bool)> {
    let start = raw.find('{')?;
    let end = raw.rfind('}')?;
    let v: serde_json::Value = serde_json::from_str(&raw[start..=end]).ok()?;
    if advances(&v) {
        return None;
    }
    let n = v["commit"].as_u64()? as usize;
    if n == 0 || n > count {
        return None;
    }
    Some((n - 1, v["why"].as_str().unwrap_or("").trim().to_string(), sure(&v)))
}

/// `(commit index, why, what is left)` when the judge said a commit
/// advanced the task without finishing it.
pub fn parse_commit_advance(raw: &str, count: usize) -> Option<(usize, String, String)> {
    let start = raw.find('{')?;
    let end = raw.rfind('}')?;
    let v: serde_json::Value = serde_json::from_str(&raw[start..=end]).ok()?;
    if !advances(&v) {
        return None;
    }
    let n = v["commit"].as_u64()? as usize;
    if n == 0 || n > count {
        return None;
    }
    Some((n - 1, v["why"].as_str().unwrap_or("").trim().to_string(), v["left"].as_str().unwrap_or("").trim().to_string()))
}

/// Keeps the newest `max` of a list that runs oldest first. It used to
/// keep the oldest, so in a busy fortnight the commits most likely to
/// have done the work were the ones never read (found 2026-11-23).
pub fn keep_newest(commits: &mut Vec<Commit>, max: usize) {
    if commits.len() > max {
        commits.drain(..commits.len() - max);
    }
}

/// How far back a newly recorded coding task looks for the commit that
/// may already have done it, and how many commits it reads per repo.
const LOOK_BACK_FOR_TASK_SECS: i64 = 14 * 24 * 60 * 60;
const LOOK_BACK_FOR_TASK_MAX_COMMITS: usize = 40;

/// A task just judged to be software work checks the recent history
/// once: was it already done before it was spoken? The forward sweep
/// cannot see this -- it only reads commits newer than its last pass --
/// so "finish it Monday, commit, say 'add a task to…' on Tuesday" left
/// the task open for good (2026-09-26). One call per repository, all its
/// recent commits in one list, so the model compares them rather than
/// being asked forty times. Returns whether a finish was proposed.
pub fn look_back_for(storage: &Storage, task_id: &str, description: &str) -> bool {
    if !enabled(storage) {
        return false;
    }
    if agents_job_running(task_id) {
        return false;
    }
    let now = crate::jobs::now_ms() / 1000;
    let since = now - LOOK_BACK_FOR_TASK_SECS;
    for repo in repositories(storage) {
        let mut commits = new_commits(&repo, since);
        // Work given to an agent is new work: what was committed before the
        // task existed did not do it (2026-11-27: "Add push
        // notifications" was closed by yesterday's push commit seconds after
        // it was handed to Code Helper).
        let made = task_made_at(storage, task_id);
        if handed_to_agent(storage, task_id) {
            commits.retain(|c| c.at * 1000 >= made);
        }
        keep_newest(&mut commits, LOOK_BACK_FOR_TASK_MAX_COMMITS);
        if commits.is_empty() {
            continue;
        }
        let repo_name = repo.file_name().map(|f| f.to_string_lossy().to_string()).unwrap_or_default();
        let numbered = commits
            .iter()
            .enumerate()
            .map(|(i, c)| {
                let files = if c.files.is_empty() { "(unknown)".to_string() } else { c.files.iter().take(12).cloned().collect::<Vec<_>>().join(", ") };
                format!(
                    "{}. SUBJECT: {}\n   BODY: {}\n   FILES: {files}",
                    i + 1,
                    c.subject,
                    if c.body.is_empty() { "(none)".to_string() } else { c.body.replace('\n', " ") }
                )
            })
            .collect::<Vec<_>>()
            .join("\n");
        println!("[git] {repo_name}: looking back over {} commit(s) for {description:?}", commits.len());
        let Ok(raw) = crate::deliberation::classify_task_closed_by(description, &numbered) else {
            // The model said nothing, which is not "no": the task is
            // looked at again on a later pass (`retry_look_backs`). It
            // used to be skipped for good.
            println!("[git] could not look back for {description:?} -- will look again");
            owe_look_back(storage, task_id);
            continue;
        };
        let Some((idx, why, sure)) = parse_commit_pick(&raw, commits.len()) else {
            if let Some((idx, why, left)) = parse_commit_advance(&raw, commits.len()).filter(|(_, _, left)| left_is_a_part(left, description)) {
                let c = &commits[idx];
                if !commit_may_count(storage, task_id, c.at * 1000) {
                    continue;
                }
                let evidence = format!("{} ({}, {})", c.subject, &c.hash[..8.min(c.hash.len())], repo_name);
                if storage.commit_advanced(task_id, &repo_name, &evidence, &why, &left, c.at * 1000) {
                    println!("[git] {description} advanced by earlier commit {} -- left: {left}", &c.hash[..8.min(c.hash.len())]);
                    return true;
                }
            }
            continue;
        };
        let c = &commits[idx];
        // Asked again now: the agent may have taken the task while the
        // model read the commits.
        if !commit_may_count(storage, task_id, c.at * 1000) {
            continue;
        }
        let evidence = format!("{} ({}, {})", c.subject, &c.hash[..8.min(c.hash.len())], repo_name);
        if storage.commit_reported_finished(task_id, description, &evidence, &why, &repo_name, sure) {
            println!("[git] {description} finished by earlier commit {} -- {}", &c.hash[..8.min(c.hash.len())], if sure { "closed" } else { "proposed" });
            return true;
        }
    }
    false
}

/// An agent's coding job for this task runs or waits for the person's OK:
/// the job says how the task stands, and commits leave it alone
/// (2026-11-27: tasks given to Code Helper were closed and "advanced" by
/// unrelated commits while its jobs were still running).
fn agents_job_running(task_id: &str) -> bool {
    matches!(crate::coding::loop_jobs().get(task_id).map(|j| j.state), Some("working" | "review" | "stopped"))
}

/// The task was given to an agent: one took it, or a coding job is its work.
fn handed_to_agent(storage: &Storage, task_id: &str) -> bool {
    crate::loop_owner::owners(storage).contains_key(task_id) || crate::coding::loop_jobs().contains_key(task_id)
}

fn task_made_at(storage: &Storage, task_id: &str) -> i64 {
    storage.get_task(task_id).map(|t| t.created_at).unwrap_or(0)
}

/// Whether a commit made at `at` (ms) may finish or advance this task:
/// never while an agent's job for it runs or waits, and never one made
/// before the task existed when an agent was given the task.
pub fn commit_may_count(storage: &Storage, task_id: &str, at: i64) -> bool {
    if agents_job_running(task_id) {
        return false;
    }
    !(handed_to_agent(storage, task_id) && at < task_made_at(storage, task_id))
}

/// Once a day, every open loop an agent made a code change for looks back
/// through recent commits again, so finished work does not stay open. A
/// commit that did it closes it, or asks when unsure. A
/// loop already asking "is it finished?" is left to that question.
pub fn daily_recheck(storage: &Storage) -> usize {
    const KEY: &str = "git_daily_recheck_at";
    let now = crate::jobs::now_ms();
    let last: i64 = storage.get_string_setting(KEY, "0").parse().unwrap_or(0);
    if !due_daily(last, now) || !enabled(storage) {
        return 0;
    }
    storage.set_string_setting(KEY, &now.to_string());
    let asking: std::collections::HashSet<String> = storage.list_task_progress().into_iter().filter(|p| p.state == "looks_finished").map(|p| p.task_id).collect();
    let loops: Vec<_> = storage
        .list_tasks()
        .into_iter()
        .filter(|t| (t.status == "open" || t.status == "snoozed") && !asking.contains(&t.id))
        .filter(|t| crate::coding::job_for_loop(&t.id, &t.description, 0))
        .collect();
    println!("[git] daily look again: {} loop(s) with a code change", loops.len());
    loops.iter().filter(|t| look_back_for(storage, &t.id, &t.description)).count()
}

const SECOND_LOOK_SYSTEM: &str = crate::named_prompt!("git_watch.second_look_system", "You check whether a commit already did what a person's to-do asks. You get THE TO-DO and THE COMMIT: its message, the files it changed and the start of its changes. Answer done when the change the to-do asks for is in this commit. A part of it, a plan, notes, or a different change on the same subject is not done. Respond with JSON only: {\"done\": true or false, \"why\": \"one short sentence to the person naming what the commit changed, no dashes\"}");

/// The commit and repository a "looks finished" names: "subject (hash, repo)".
fn commit_of(evidence: &str) -> Option<(String, String)> {
    let (_, inner) = evidence.rsplit_once('(')?;
    let (hash, repo) = inner.trim_end().trim_end_matches(')').split_once(", ")?;
    (hash.len() >= 7 && hash.chars().all(|c| c.is_ascii_hexdigit())).then(|| (hash.to_string(), repo.trim().to_string()))
}

/// A second look at every "looks finished" still waiting on a person,
/// so work already done is not left waiting. The first judge
/// read only commit messages and file names; this one reads the change
/// itself, and closes the loop with the commit as proof when it is done, or
/// withdraws the match when the commit does not do it.
/// Once a day, and once now for what is waiting.
pub fn second_look(storage: &Storage) -> usize {
    const KEY: &str = "git_second_look_v2_at";
    let now = crate::jobs::now_ms();
    let last: i64 = storage.get_string_setting(KEY, "0").parse().unwrap_or(0);
    if !due_daily(last, now) || !enabled(storage) {
        return 0;
    }
    storage.set_string_setting(KEY, &now.to_string());
    let repos = repositories(storage);
    let waiting: Vec<_> = storage.list_task_progress().into_iter().filter(|p| p.state == "looks_finished" && p.signal_kind.as_deref() == Some("commit")).collect();
    println!("[git] second look at {} loop(s) that look finished", waiting.len());
    let mut closed = 0;
    for p in waiting {
        let Some(task) = storage.get_task(&p.task_id).filter(|t| t.status == "open" || t.status == "snoozed") else { continue };
        let Some(evidence) = p.signal_evidence.clone() else { continue };
        let Some((hash, repo_name)) = commit_of(&evidence) else { continue };
        let Some(repo) = repos.iter().find(|r| r.file_name().is_some_and(|n| n.to_string_lossy() == repo_name)) else { continue };
        let shown = git_text(repo, &["show", "--stat", "--patch", "--no-color", "--format=%s%n%n%b", &hash]);
        if shown.is_empty() {
            continue;
        }
        let prompt = format!("THE TO-DO: {}\n\nTHE COMMIT:\n{}", task.description, shown.chars().take(8_000).collect::<String>());
        let Ok(raw) = crate::openai::generate_json(SECOND_LOOK_SYSTEM, &prompt, "commit_second_look") else { continue };
        let v: serde_json::Value = match raw.find('{').zip(raw.rfind('}')).and_then(|(a, b)| serde_json::from_str(&raw[a..=b]).ok()) {
            Some(v) => v,
            None => continue,
        };
        let why = v["why"].as_str().unwrap_or("").trim().to_string();
        if v["done"].as_bool() == Some(true) && storage.close_finished(&task.id, &evidence, if why.is_empty() { "A commit you made does this." } else { &why }, "commit", now) {
            println!("[git] {} closed on a second look at {hash}", task.description);
            closed += 1;
        } else if v["done"].as_bool() == Some(false) {
            // The first judge matched the wrong commit: the loop is not
            // done, so it stops asking.
            storage.progress_withdraw_commit(&task.id);
            println!("[git] {}: commit {hash} does not do it, so it is open again", task.description);
            closed += 1;
        }
    }
    closed
}

/// Once a day; a clock set back counts as due.
fn due_daily(last: i64, now: i64) -> bool {
    now - last >= 86_400_000 || now < last
}

/// Tasks whose look back the model could not answer, as `id` and how
/// many times it has been tried, one per line.
const OWED_SETTING: &str = "git_look_back_owed";
const OWED_MAX_TRIES: u32 = 6;

fn owed(storage: &Storage) -> Vec<(String, u32)> {
    storage
        .get_string_setting(OWED_SETTING, "")
        .lines()
        .filter_map(|l| {
            let (id, n) = l.split_once('\t')?;
            Some((id.to_string(), n.parse().ok()?))
        })
        .collect()
}

fn save_owed(storage: &Storage, list: &[(String, u32)]) {
    storage.set_string_setting(OWED_SETTING, &list.iter().map(|(id, n)| format!("{id}\t{n}")).collect::<Vec<_>>().join("\n"));
}

fn owe_look_back(storage: &Storage, task_id: &str) {
    let mut list = owed(storage);
    if !list.iter().any(|(id, _)| id == task_id) {
        list.push((task_id.to_string(), 0));
        save_owed(storage, &list);
    }
}

/// Looks back again for the tasks a failed call left unanswered, a few
/// tries each. Returns how many were found finished or advanced.
pub fn retry_look_backs(storage: &Storage) -> usize {
    let list = owed(storage);
    if list.is_empty() || !enabled(storage) {
        return 0;
    }
    // Cleared first: a look back that fails again puts its task back.
    save_owed(storage, &[]);
    let open: std::collections::HashMap<String, String> = storage
        .list_tasks()
        .into_iter()
        .filter(|t| (t.status == "open" || t.status == "snoozed") && t.kind == "task")
        .map(|t| (t.id, t.description))
        .collect();
    let mut found = 0;
    for (id, tries) in list {
        let Some(description) = open.get(&id) else { continue };
        if look_back_for(storage, &id, description) {
            found += 1;
            continue;
        }
        // Still owed after this try: count it, and stop after a few.
        let mut now_owed = owed(storage);
        if let Some(row) = now_owed.iter_mut().find(|(i, _)| *i == id) {
            row.1 = tries + 1;
            if row.1 >= OWED_MAX_TRIES {
                println!("[git] gave up looking back for {description:?} after {OWED_MAX_TRIES} tries");
                now_owed.retain(|(i, _)| *i != id);
            }
            save_owed(storage, &now_owed);
        }
    }
    found
}

/// v5 (2026-11-23): every open task looks back once more, now that a
/// task is judged by what it is for, the newest commits are the ones
/// read, and a repository beside a watched one is read too.
const ADVANCES_BACKFILL_SETTING: &str = "git_advances_backfilled_v5";

/// Once, when the watch learns to see a part done (2026-11-09): every open
/// task with no work recorded behind it looks back through recent commits,
/// so a commit judged before that day and now behind the watermark can
/// still show as progress. One pass; the setting remembers it ran.
pub fn backfill_advances_once(storage: &Storage) -> usize {
    if !enabled(storage) || storage.get_string_setting(ADVANCES_BACKFILL_SETTING, "") == "done" {
        return 0;
    }
    // The first pass (same day) wrote advances whose "left" was the whole
    // task; those rows go before this one looks again.
    let dropped = storage.forget_commit_advances();
    if dropped > 0 {
        println!("[git] dropped {dropped} progress row(s) from the first look at parts done");
    }
    // A row left "done" on a task that is open again is stale, not work
    // behind it; only live rows keep a task out of this look.
    let rows = storage.list_task_progress();
    // A git row with nothing behind it (a commit judged once, then "Not
    // yet", or a proposal that never showed) is not work; the task is
    // looked at again. A document, a session or a live proposal is.
    let tracked: std::collections::HashSet<String> = rows
        .iter()
        .filter(|p| p.state != "done" && !(p.tool == "git" && p.state == "in_progress" && p.signal_evidence.is_none()))
        .map(|p| p.task_id.clone())
        .collect();
    let mut open: Vec<(String, String)> = Vec::new();
    for t in storage.list_tasks() {
        if !(t.status == "open" || t.status == "snoozed") {
            continue;
        }
        if t.kind != "task" {
            continue;
        }
        if tracked.contains(&t.id) {
            let row = rows.iter().find(|p| p.task_id == t.id);
            println!("[git] not looked at, work already behind it: {:?} ({} · {})", t.description, row.map(|p| p.tool.as_str()).unwrap_or("?"), row.map(|p| p.state.as_str()).unwrap_or("?"));
            continue;
        }
        open.push((t.id, t.description));
    }
    let mut found = 0;
    for (id, description) in &open {
        if look_back_for(storage, id, description) {
            found += 1;
        }
    }
    storage.set_string_setting(ADVANCES_BACKFILL_SETTING, "done");
    println!("[git] looked back once for parts done on {} open task(s): {found} found", open.len());
    found
}

/// One pass over every repository. Returns how many proposals were made.
/// The reader's answer to "watch my commits?": unset until they have been
/// asked, then "on" or "off". Nothing here reads a repository until it is
/// "on" -- the ask happens in the To-do pane, on a task that looks like
/// software work, naming the folders it would read (2026-09-26).
pub const SETTING: &str = "git_watch";

pub fn enabled(storage: &Storage) -> bool {
    storage.get_string_setting(SETTING, "") == "on"
}

/// The folder names the watch would read, for the sentence that asks.
pub fn folder_names(storage: &Storage) -> Vec<String> {
    repositories(storage)
        .iter()
        .filter_map(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
        .collect()
}

/// Whether any of the repositories sits where macOS puts up its own
/// "access your Documents folder" dialog on first read. The dialog says
/// nothing about why, so when the answer is yes the reader is warned it is
/// coming and told what it is.
pub fn under_a_protected_folder(storage: &Storage) -> bool {
    let home = std::env::var("HOME").map(PathBuf::from).unwrap_or_default();
    repositories(storage)
        .iter()
        .any(|p| ["Documents", "Desktop", "Downloads"].iter().any(|f| p.starts_with(home.join(f))))
}

pub fn sweep(storage: &Storage) -> usize {
    sweep_from(storage, None)
}

/// How far back the sweep that answers "watch my commits" looks, and how
/// many commits per repository it will judge. The reader who just said
/// yes has open tasks whose work may already be committed -- the whole
/// point of asking on such a task -- so this one ignores the watermarks
/// and reads from the oldest open task, within reason.
const CONSENT_LOOK_BACK_SECS: i64 = 14 * 24 * 60 * 60;
const CONSENT_MAX_COMMITS: usize = 40;

/// The sweep run when the reader turns the watch on: back to the oldest
/// open task (capped at `CONSENT_LOOK_BACK_SECS`), newest commits first,
/// at most `CONSENT_MAX_COMMITS` per repository.
pub fn sweep_for_consent(storage: &Storage) -> usize {
    let now = crate::jobs::now_ms() / 1000;
    let oldest_open = storage
        .list_tasks()
        .into_iter()
        .filter(|t| (t.status == "open" || t.status == "snoozed") && t.kind == "task")
        .map(|t| t.created_at / 1000)
        .min()
        .unwrap_or(now - FIRST_LOOK_BACK_SECS);
    sweep_from(storage, Some(oldest_open.max(now - CONSENT_LOOK_BACK_SECS)))
}

fn sweep_from(storage: &Storage, floor: Option<i64>) -> usize {
    if !enabled(storage) {
        return 0;
    }
    let open: Vec<(String, String)> = storage
        .list_tasks()
        .into_iter()
        .filter(|t| (t.status == "open" || t.status == "snoozed") && t.kind == "task")
        .map(|t| (t.id, t.description))
        .collect();
    let now = crate::jobs::now_ms() / 1000;
    let mut proposed = 0;
    let mut seen = 0;

    let repos = repositories(storage);
    for repo in &repos {
        let key = watermark_key(repo);
        let since = match floor {
            Some(f) => f,
            None => {
                let stored = storage.get_int_setting(&key, 0);
                if stored > 0 { stored } else { now - FIRST_LOOK_BACK_SECS }
            }
        };
        let mut commits = new_commits(repo, since);
        if floor.is_some() {
            keep_newest(&mut commits, CONSENT_MAX_COMMITS);
        }
        if commits.is_empty() {
            continue;
        }
        seen += commits.len();
        // Advance past what was read whether or not it matched: each
        // commit is judged once. `+1` because --since is inclusive.
        let newest = commits.iter().map(|c| c.at).max().unwrap_or(since);
        storage.set_int_setting(&key, newest + 1);
        if open.is_empty() {
            continue;
        }
        let repo_name = repo.file_name().map(|f| f.to_string_lossy().to_string()).unwrap_or_default();
        println!("[git] {repo_name}: {} new commit(s) since last look", commits.len());
        let numbered = open
            .iter()
            .enumerate()
            .map(|(i, (_, d))| format!("{}. {}", i + 1, d.replace('\n', " ")))
            .collect::<Vec<_>>()
            .join("\n");

        for c in commits {
            let files = if c.files.is_empty() {
                "(unknown)".to_string()
            } else {
                c.files.iter().take(25).cloned().collect::<Vec<_>>().join(", ")
            };
            let commit_text = format!(
                "REPOSITORY: {repo_name}\nSUBJECT: {}\nBODY: {}\nFILES: {files}",
                c.subject,
                if c.body.is_empty() { "(none)" } else { c.body.as_str() }
            );
            let Ok(raw) = crate::deliberation::classify_commit_closes(&numbered, &commit_text) else {
                // The model could not be reached. The watermark has moved,
                // so this commit will not be asked about again -- which is
                // the right call: a stale proposal days later is worse
                // than none, and the task is still open for the reader.
                println!("[git] could not judge {} -- skipped", &c.hash[..8.min(c.hash.len())]);
                continue;
            };
            for (idx, why, sure) in parse_verdict(&raw, open.len()) {
                let (task_id, description) = &open[idx];
                if !commit_may_count(storage, task_id, c.at * 1000) {
                    continue;
                }
                let evidence = format!("{} ({}, {})", c.subject, &c.hash[..8.min(c.hash.len())], repo_name);
                if storage.commit_reported_finished(task_id, description, &evidence, &why, &repo_name, sure) {
                    println!("[git] {} finished by commit {} -- {}", description, &c.hash[..8.min(c.hash.len())], if sure { "closed" } else { "proposed" });
                    proposed += 1;
                }
            }
            // A part done shows as progress with what is left, never as a finish.
            for (idx, why, left) in parse_advances(&raw, open.len()) {
                let (task_id, description) = &open[idx];
                if !left_is_a_part(&left, description) || !commit_may_count(storage, task_id, c.at * 1000) {
                    continue;
                }
                let evidence = format!("{} ({}, {})", c.subject, &c.hash[..8.min(c.hash.len())], repo_name);
                if storage.commit_advanced(task_id, &repo_name, &evidence, &why, &left, c.at * 1000) {
                    println!("[git] {} advanced by commit {} -- left: {left}", description, &c.hash[..8.min(c.hash.len())]);
                    proposed += 1;
                }
            }
        }
    }
    // A sweep that found nothing is silent on the tick -- one line every
    // five minutes says nothing -- but the reader's own "watch my
    // commits" deserves an answer, so the caller logs that one.
    if seen > 0 {
        println!("[git] {} repo(s) read, {seen} new commit(s), {proposed} proposed", repos.len());
    }
    proposed
}

/// Every named prompt in this file, for the registry test.
#[cfg(test)]
pub(crate) fn named_prompts() -> Vec<String> {
    vec![SECOND_LOOK_SYSTEM.to_string()]
}

#[cfg(test)]
mod tests {
    /// A task given to an agent is new work: a commit
    /// from before it existed never finishes or advances it; one after may.
    /// A task nobody was given still takes an earlier commit (the look back
    /// for work done before it was said).
    #[test]
    fn a_commit_older_than_a_task_an_agent_took_does_not_count() {
        let storage = crate::storage::Storage::in_memory_for_tests();
        let task = storage.insert_task("Add push notifications for agent work", None, None, "Jelly Voice", None, "", None, None, "high", None);
        let before = task.created_at - 60_000;
        assert!(super::commit_may_count(&storage, &task.id, before), "nobody took it yet");
        crate::loop_owner::claim(&storage, &task.id, "agent-1", "Code Helper");
        assert!(!super::commit_may_count(&storage, &task.id, before));
        assert!(super::commit_may_count(&storage, &task.id, task.created_at + 60_000));
    }

    #[test]
    fn a_looks_finished_names_its_commit() {
        assert_eq!(super::commit_of("Agents take clips (336a8567, jellysync-proxy)"), Some(("336a8567".into(), "jellysync-proxy".into())));
        assert_eq!(super::commit_of("Fix (the thing) (df5257de, jelly-website-dream)"), Some(("df5257de".into(), "jelly-website-dream".into())));
        assert_eq!(super::commit_of("no commit here"), None);
    }

    #[test]
    fn the_daily_look_runs_once_a_day() {
        let day = 86_400_000;
        assert!(super::due_daily(0, day));
        assert!(!super::due_daily(day, day + 1000));
        assert!(super::due_daily(day, 2 * day));
        assert!(super::due_daily(2 * day, day), "a clock set back");
    }

    use super::*;

    #[test]
    fn the_log_format_survives_bodies_with_newlines_and_empty_bodies() {
        let text = "aaa\x1f1700000000\x1fGive Ask Jelly memory of the last conversation\x1fTwo tiers.\n\nThe last one in full.\x1e\n\
                    bbb\x1f1700000100\x1fFix typo\x1f\x1e\n";
        let got = parse_log(text);
        assert_eq!(got.len(), 2);
        assert_eq!(got[0].hash, "aaa");
        assert_eq!(got[0].at, 1_700_000_000);
        assert_eq!(got[0].subject, "Give Ask Jelly memory of the last conversation");
        assert_eq!(got[0].body, "Two tiers.\n\nThe last one in full.");
        assert_eq!(got[1].subject, "Fix typo");
        assert_eq!(got[1].body, "");
        assert!(parse_log("").is_empty());
    }

    #[test]
    fn a_vscode_folder_uri_becomes_a_real_path() {
        assert_eq!(
            folder_from_uri("file:///Users/n/Documents/WORK/Jellysync.AI"),
            Some(PathBuf::from("/Users/n/Documents/WORK/Jellysync.AI"))
        );
        assert_eq!(folder_from_uri("file:///Users/n/My%20Repo"), Some(PathBuf::from("/Users/n/My Repo")));
        assert_eq!(folder_from_uri("https://example.com"), None);
        assert_eq!(folder_from_uri("file://"), None);
    }

    #[test]
    fn folder_uris_are_found_wherever_vscode_keeps_them() {
        let v: serde_json::Value = serde_json::json!({
            "backupWorkspaces": { "folders": [ { "folderUri": "file:///a" } ] },
            "windowsState": { "lastActiveWindow": { "folder": "file:///b" } },
            "profileAssociations": { "workspaces": { "file:///c": "default" } },
            "unrelated": "file:///d"
        });
        let mut out = Vec::new();
        collect_file_uris(&v, &mut out);
        out.sort();
        assert_eq!(out, vec!["file:///a", "file:///b", "file:///c", "file:///d"]);
    }

    /// Zero and out-of-range both mean "none of them". A commit the model
    /// cannot place proposes nothing.
    #[test]
    fn the_verdict_is_read_as_a_person_numbers_a_list() {
        assert_eq!(parse_verdict(r#"{"tasks": [{"task": 2, "why": "does it"}]}"#, 3), vec![(1, "does it".into(), false)]);
        assert_eq!(parse_verdict(r#"{"tasks": [{"task": 2, "confidence": "high", "why": "says so"}]}"#, 3), vec![(1, "says so".into(), true)]);
        assert_eq!(parse_verdict(r#"{"tasks": [{"task": 2, "confidence": "low", "why": "maybe"}]}"#, 3), vec![(1, "maybe".into(), false)]);
        assert_eq!(parse_verdict(r#"{"tasks": []}"#, 3), vec![]);
        assert_eq!(parse_verdict(r#"{"tasks": [{"task": 0}, {"task": 9}]}"#, 3), vec![]);
        assert_eq!(parse_verdict("nonsense", 3), vec![]);
        // Several at once, in list order whatever order the model used,
        // and the same task named twice is one proposal.
        assert_eq!(
            parse_verdict(r#"{"tasks": [{"task": 3, "why": "c"}, {"task": 1, "why": "a"}, {"task": 3, "why": "again"}]}"#, 3).into_iter().map(|(i, w, _)| (i, w)).collect::<Vec<_>>(),
            vec![(0, "a".into()), (2, "c".into())]
        );
        // The one-slot shape the prompt used to ask for still reads.
        assert_eq!(parse_verdict(r#"Sure: {"task": 1, "why": ""}"#, 1), vec![(0, String::new(), false)]);
        assert_eq!(parse_verdict(r#"{"task": 0}"#, 3), vec![]);
        // A part done is not a finish: it is read by parse_advances, with what is left.
        let raw = r#"{"tasks": [{"task": 1, "outcome": "advances", "why": "web search now goes through it", "left": "Ask Yannick to check it"}, {"task": 2, "outcome": "completes", "confidence": "high", "why": "done"}]}"#;
        assert_eq!(parse_verdict(raw, 3), vec![(1, "done".into(), true)]);
        assert_eq!(parse_advances(raw, 3), vec![(0, "web search now goes through it".into(), "Ask Yannick to check it".into())]);
        assert_eq!(parse_advances(r#"{"tasks": [{"task": 2, "why": "done"}]}"#, 3), vec![]);
    }

    /// The other direction: one task, a numbered list of commits.
    #[test]
    fn a_commit_pick_is_read_the_same_way() {
        assert_eq!(parse_commit_pick(r#"{"commit": 4, "why": "says so"}"#, 5), Some((3, "says so".into(), false)));
        assert_eq!(parse_commit_pick(r#"{"commit": 4, "confidence": "high", "why": "says so"}"#, 5), Some((3, "says so".into(), true)));
        assert_eq!(parse_commit_pick(r#"{"commit": 0, "why": ""}"#, 5), None);
        assert_eq!(parse_commit_pick(r#"{"commit": 6}"#, 5), None);
        assert_eq!(parse_commit_pick("no json here", 5), None);
        let adv = r#"{"commit": 2, "outcome": "advances", "why": "built it", "left": "tell them"}"#;
        assert_eq!(parse_commit_pick(adv, 5), None);
        assert_eq!(parse_commit_advance(adv, 5), Some((1, "built it".into(), "tell them".into())));
        assert_eq!(parse_commit_advance(r#"{"commit": 2, "why": "did it"}"#, 5), None);
    }

    /// What is left must be a part of the task, never the task again.
    #[test]
    fn an_advance_whose_left_is_the_whole_task_is_nothing() {
        let task = "Integrate Northfield with SmartJelly and ask Yannick Bergstrom to check it";
        assert!(left_is_a_part("Ask Yannick Bergstrom to check it", task));
        assert!(!left_is_a_part("Integrate Northfield with SmartJelly and ask Yannick Bergstrom to check it.", task));
        assert!(!left_is_a_part("", task));
        assert!(!left_is_a_part("Tell Sidney to deposit Adil’s money by the first week of October.", "Tell Sidney to deposit Adil's money by the first week of October."));
    }

    /// Ask the real model what one real commit finishes, and print its
    /// answer. For when a commit that plainly did the work was not
    /// proposed and the question is whether the judge or the commit
    /// message is at fault. One billed call.
    ///
    /// `JELLYSYNC_LIVE_TESTS=1 JELLY_PROBE_COMMIT=<hash> cargo test --lib live_commit_verdict_probe -- --ignored --nocapture`
    /// `JELLY_PROBE_TASKS` is the open list, one per line; the default is
    /// an example list.
    #[test]
    #[ignore]
    fn live_commit_verdict_probe() {
        if !crate::openai::prime_key_from_settings_for_tests() {
            eprintln!("skipping: set JELLYSYNC_LIVE_TESTS=1");
            return;
        }
        let hash = std::env::var("JELLY_PROBE_COMMIT").unwrap_or_else(|_| "ca56895".to_string());
        let tasks = std::env::var("JELLY_PROBE_TASKS").unwrap_or_else(|_| {
            "Protect Jelly technical architecture\nEnable changing task deadlines\nDelegate onboarding screen updates\n\
             Limit Jelly to known context\nAdd customizable assistant name\n\
             Add a function or tool so Jelly turns the microphone off and shuts down when I say “bye bye”"
                .to_string()
        });
        let here = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let mut repo = here.as_path();
        while !repo.join(".git").exists() {
            repo = repo.parent().expect("a .git above the crate");
        }
        let out = std::process::Command::new("git")
            .arg("-C")
            .arg(repo)
            .args(["log", "-1", "--format=%H%x1f%ct%x1f%s%x1f%b%x1e", &hash])
            .output()
            .expect("git runs");
        let mut commits = parse_log(&String::from_utf8_lossy(&out.stdout));
        let mut c = commits.pop().expect("the commit exists");
        c.files = files_of(repo, &c.hash);
        let numbered = tasks
            .lines()
            .enumerate()
            .map(|(i, d)| format!("{}. {}", i + 1, d.trim()))
            .collect::<Vec<_>>()
            .join("\n");
        let commit_text = format!(
            "REPOSITORY: {}\nSUBJECT: {}\nBODY: {}\nFILES: {}",
            repo.file_name().unwrap().to_string_lossy(),
            c.subject,
            if c.body.is_empty() { "(none)" } else { c.body.as_str() },
            c.files.join(", ")
        );
        let raw = crate::deliberation::classify_commit_closes(&numbered, &commit_text).expect("the model answers");
        println!("TASKS:\n{numbered}\n\nRAW VERDICT:\n{raw}\n\nPARSED: {:?}", parse_verdict(&raw, tasks.lines().count()));
    }

    #[test]
    fn the_newest_commits_are_the_ones_kept() {
        let commit = |n: i64| Commit { hash: format!("h{n}"), at: n, subject: String::new(), body: String::new(), files: Vec::new() };
        let mut list: Vec<Commit> = (1..=5).map(commit).collect();
        keep_newest(&mut list, 2);
        assert_eq!(list.iter().map(|c| c.at).collect::<Vec<_>>(), vec![4, 5]);
        let mut few: Vec<Commit> = (1..=2).map(commit).collect();
        keep_newest(&mut few, 40);
        assert_eq!(few.len(), 2);
    }

    /// 2026-11-23: the app was published from a repository beside the
    /// watched one, worked in only from a terminal.
    #[test]
    fn a_repository_beside_a_watched_one_is_read_when_the_same_person_committed_to_it_lately() {
        let root = std::env::temp_dir().join(format!("jelly-beside-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let git = |dir: &Path, args: &[&str]| {
            assert!(std::process::Command::new("git").arg("-C").arg(dir).args(args).output().expect("git runs").status.success(), "git {args:?}");
        };
        let make = |name: &str, email: &str| {
            let dir = root.join(name);
            std::fs::create_dir_all(&dir).unwrap();
            git(&dir, &["init", "-q"]);
            git(&dir, &["config", "user.email", email]);
            git(&dir, &["config", "user.name", "Someone"]);
            git(&dir, &["commit", "-q", "--allow-empty", "-m", "work"]);
            dir
        };
        let watched = make("app", "me@example.com");
        let mine = make("app-windows", "me@example.com");
        let _theirs = make("a-library-i-cloned", "them@example.com");
        std::fs::create_dir_all(root.join("not-a-repo")).unwrap();
        let now = crate::jobs::now_ms() / 1000;
        assert_eq!(beside(&[watched.clone()], now - 3600), vec![mine]);
        // Nothing of theirs since then: not one they are working in.
        assert!(beside(&[watched], now + 3600).is_empty());
        let _ = std::fs::remove_dir_all(&root);
    }

    /// 2026-11-23: "Visit Pranav and use his PC to publish the app" stayed
    /// open after the app was published another way. The real model, on
    /// the commits of that week: the task is done when what it was for is
    /// done, and a task whose method is the point is left alone. Two
    /// billed calls.
    ///
    /// `JELLYSYNC_LIVE_TESTS=1 cargo test --lib live_a_task_is_done_when_what_it_was_for_is_done -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn live_a_task_is_done_when_what_it_was_for_is_done() {
        if !crate::openai::prime_key_from_settings_for_tests() {
            eprintln!("skipping: set JELLYSYNC_LIVE_TESTS=1");
            return;
        }
        let commits = "1. SUBJECT: Join the meeting no longer lands on the sign-in screen after signing in during onboarding\n   BODY: (none)\n   FILES: apps/desktop/src/App.tsx\n\
2. SUBJECT: Smart Jelly 0.2.15 for Windows: an installed copy tells the update check it is on Windows, so it is given the Windows release\n   BODY: (none)\n   FILES: apps/desktop/src-tauri/tauri.conf.json, apps/desktop/src-tauri/src/updater.rs\n\
3. SUBJECT: One command publishes a Windows build: it signs the installer with the update key on the Mac, uploads it and names it in the feed, so the website serves it and installed copies update\n   BODY: (none)\n   FILES: scripts/publish-windows.sh";
        let ask = |task: &str| {
            let raw = crate::deliberation::classify_task_closed_by(task, commits).expect("the model answers");
            println!("TASK: {task}\nRAW: {raw}\n");
            (parse_commit_pick(&raw, 3), parse_commit_advance(&raw, 3))
        };
        let (done, _) = ask("Visit Pranav and use his PC to publish the app");
        assert!(done.is_some(), "published another way is still published");
        let (done, advanced) = ask("Meet Pranav for dinner and thank him for lending his PC");
        assert!(done.is_none() && advanced.is_none(), "a task whose point is the meeting is not done by code");
    }

    /// Against this very repository: the log reader must parse real git
    /// output, and a watermark in the future must find nothing.
    #[test]
    fn real_git_output_parses_and_a_future_watermark_finds_nothing() {
        let here = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let mut repo = here.as_path();
        while !repo.join(".git").exists() {
            match repo.parent() {
                Some(p) => repo = p,
                None => return, // not in a checkout; nothing to assert
            }
        }
        let all = new_commits(repo, 0);
        assert!(!all.is_empty(), "this checkout has commits");
        assert!(all.iter().all(|c| !c.subject.is_empty() && c.hash.len() >= 7));
        assert!(all.windows(2).all(|w| w[0].at <= w[1].at), "oldest first");
        let future = crate::jobs::now_ms() / 1000 + 86_400;
        assert!(new_commits(repo, future).is_empty());
    }
}
