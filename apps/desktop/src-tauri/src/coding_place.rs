//! Coding in one step, so setting up is no hassle. GitHub is connected once; its
//! repositories are listed newest first, the ones Jelly already knows ticked;
//! the coding tool is the one signed in on this Mac; and there is no "where"
//! question: each job runs in the cloud when GitHub has the person's latest
//! work and the cloud can reach the repository, else on this Mac. Every job
//! keeps where it ran and why, for its card.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Manager, State};

use crate::storage::Storage;

/// One repository as GitHub lists it, with when it was last pushed (ISO).
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct GhRepo {
    pub name: String,
    #[serde(default)]
    pub pushed_at: Option<String>,
}

/// GitHub's list newest pushed first; one without a date goes last.
pub fn newest_first(mut list: Vec<GhRepo>) -> Vec<GhRepo> {
    list.sort_by(|a, b| b.pushed_at.as_deref().unwrap_or("").cmp(a.pushed_at.as_deref().unwrap_or("")));
    list
}

fn git(dir: &Path, args: &[&str]) -> Option<String> {
    // The app's own git, with no console window (coding.rs `command`).
    let out = crate::coding::command(crate::coding::git_bin()).arg("-C").arg(dir).args(args).stdin(Stdio::null()).output().ok()?;
    out.status.success().then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
}

fn same(a: &str, b: &str) -> bool {
    a.eq_ignore_ascii_case(b)
}

// ---- what Jelly knows about the person's projects ------------------------------------------------

/// Every git folder Jelly knows the person works in, as ("owner/name", path):
/// the folders they added and the ones the git watch already follows (their
/// editor's folders, and repositories beside those they committed to
/// lately). Only folders whose code is on GitHub. Nobody adds folders by
/// hand for this.
pub fn local_map(storage: &Storage) -> Vec<(String, String)> {
    let mut paths: Vec<PathBuf> = crate::coding::folders(storage).into_iter().map(|f| PathBuf::from(f.path)).collect();
    for p in crate::git_watch::repositories(storage) {
        if !paths.contains(&p) {
            paths.push(p);
        }
    }
    let mut out: Vec<(String, String)> = Vec::new();
    for p in paths {
        if let Some(r) = git(&p, &["remote", "get-url", "origin"]).and_then(|o| crate::coding::github_repo(&o)) {
            if !out.iter().any(|(have, _)| same(have, &r)) {
                out.push((r, p.display().to_string()));
            }
        }
    }
    // Then every other project folder on this Mac, matched by its origin
    // whatever the folder is called (a repository once showed
    // "Its folder needs to be on this Mac" while its folder sat in the same
    // project folder under another name).
    for (r, p) in discovered() {
        if !out.iter().any(|(have, _)| same(have, &r)) {
            out.push((r, p));
        }
    }
    out
}

/// Where people keep their projects, looked through two levels down.
const PROJECT_ROOTS: [&str; 13] = ["Documents", "Developer", "Projects", "projects", "Code", "code", "src", "dev", "GitHub", "github", "repos", "git", "Desktop"];
/// The look is done again this often, never on every open.
const DISCOVER_EVERY: std::time::Duration = std::time::Duration::from_secs(6 * 60 * 60);

/// The git folders under the usual project folders and beside the ones Jelly
/// already knows, as ("owner/name", path), for the ones on GitHub. Only
/// folder listings two levels deep, never a crawl of the disk; kept for six
/// hours.
fn discovered() -> Vec<(String, String)> {
    static FOUND: std::sync::Mutex<Option<(std::time::Instant, Vec<(String, String)>)>> = std::sync::Mutex::new(None);
    if let Some((at, list)) = FOUND.lock().unwrap().as_ref() {
        if at.elapsed() < DISCOVER_EVERY {
            return list.clone();
        }
    }
    let Some(home) = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")).map(PathBuf::from) else { return Vec::new() };
    let roots: Vec<PathBuf> = PROJECT_ROOTS.iter().map(|r| home.join(r)).filter(|p| p.is_dir()).collect();
    let mut out: Vec<(String, String)> = Vec::new();
    for dir in git_folders_under(&roots) {
        let Some(r) = git(&dir, &["remote", "get-url", "origin"]).and_then(|o| crate::coding::github_repo(&o)) else { continue };
        let path = dir.display().to_string();
        match out.iter().position(|(have, _)| same(have, &r)) {
            None => out.push((r, path)),
            // Two copies of one repository: the one worked in last stands for it.
            Some(i) if last_commit_ms(&path) > last_commit_ms(&out[i].1) => out[i].1 = path,
            Some(_) => {}
        }
    }
    *FOUND.lock().unwrap() = Some((std::time::Instant::now(), out.clone()));
    out
}

/// Folders holding a git repository, the roots' children and grandchildren.
/// Hidden folders, dependency folders and build output are skipped.
pub fn git_folders_under(roots: &[PathBuf]) -> Vec<PathBuf> {
    let skip = |p: &Path| {
        let n = p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
        n.starts_with('.') || matches!(n.as_str(), "node_modules" | "target" | "build" | "dist" | "Library" | "vendor")
    };
    let subdirs = |p: &Path| -> Vec<PathBuf> {
        std::fs::read_dir(p).map(|it| it.filter_map(|e| e.ok()).map(|e| e.path()).filter(|q| q.is_dir() && !skip(q)).collect()).unwrap_or_default()
    };
    let mut out = Vec::new();
    for root in roots {
        for child in subdirs(root) {
            if child.join(".git").exists() {
                out.push(child);
                continue;
            }
            for grand in subdirs(&child) {
                if grand.join(".git").exists() {
                    out.push(grand);
                }
            }
        }
    }
    out
}

/// How recent the person's own work on a repository makes it one Jelly
/// ticks by itself.
const WORKED_ON_LATELY_MS: i64 = 30 * 24 * 60 * 60 * 1000;

/// The repositories ticked before the person chose: the ones on this Mac
/// they work on lately (pushed or committed in the last 30 days), and the
/// ones whose folder they added for coding. An old project is not ticked
/// just because its folder is here.
pub fn default_ticks(github: &[GhRepo], local: &[(String, String)], added: &[String], now_ms: i64, last_commit_ms: &dyn Fn(&str) -> Option<i64>) -> Vec<String> {
    let lately = |ms: Option<i64>| ms.is_some_and(|t| now_ms - t < WORKED_ON_LATELY_MS);
    github
        .iter()
        .filter(|g| {
            let Some((_, path)) = local.iter().find(|(r, _)| same(r, &g.name)) else { return false };
            let pushed = g.pushed_at.as_deref().and_then(|t| chrono::DateTime::parse_from_rfc3339(t).ok()).map(|t| t.timestamp_millis());
            added.iter().any(|a| a == path) || lately(pushed) || lately(last_commit_ms(path))
        })
        .map(|g| g.name.clone())
        .collect()
}

/// The person's own ticks over Jelly's pick, the latest choice per
/// repository winning.
pub fn with_choices(mut picked: Vec<String>, choices: &[(String, bool)]) -> Vec<String> {
    for (repo, on) in choices {
        picked.retain(|r| !same(r, repo));
        if *on {
            picked.push(repo.clone());
        }
    }
    picked
}

fn last_commit_ms(path: &str) -> Option<i64> {
    git(Path::new(path), &["log", "-1", "--format=%ct"]).and_then(|s| s.trim().parse::<i64>().ok()).map(|s| s * 1000)
}

fn jelly_pick(storage: &Storage) -> Vec<String> {
    let added: Vec<String> = crate::coding::folders(storage).into_iter().map(|f| f.path).collect();
    default_ticks(&crate::cloud_coding::github_list(storage), &local_map(storage), &added, crate::jobs::now_ms() as i64, &last_commit_ms)
}

/// The repositories Jelly may work on: Jelly's own pick with the person's
/// ticks over it. A list saved before the person's ticks were kept one by
/// one is kept exactly as it was.
pub fn ticked(storage: &Storage) -> Vec<String> {
    let s = crate::coding_setup::setup(storage);
    if s.choices.is_empty() && (s.repos_set || !s.repos.is_empty()) {
        return s.repos;
    }
    with_choices(jelly_pick(storage), &s.choices)
}

/// The folders a job on this Mac may use: the ones the person added, and
/// the folder on this Mac of every ticked repository.
pub fn work_folders(storage: &Storage) -> Vec<crate::coding::Folder> {
    let mut out = crate::coding::folders(storage);
    let ticks = ticked(storage);
    for (repo, path) in local_map(storage) {
        if ticks.iter().any(|t| same(t, &repo)) && !out.iter().any(|f| f.path == path) {
            let name = Path::new(&path).file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| repo.rsplit('/').next().unwrap_or(&repo).to_string());
            out.push(crate::coding::Folder { name, path });
        }
    }
    out
}

// ---- the coding tool ------------------------------------------------------------------------------

pub const CODERS: [&str; 4] = ["claude", "codex", "copilot", "cursor"];

pub fn coder_name(id: &str) -> &'static str {
    match id {
        "codex" => "Codex",
        "copilot" => "GitHub Copilot",
        "cursor" => "Cursor",
        _ => "Claude Code",
    }
}

/// The cloud service a coding tool works in.
pub fn cloud_service(coder: &str) -> &'static str {
    match coder {
        "codex" => "codex-cloud",
        "copilot" => "copilot",
        "cursor" => "cursor",
        _ => "claude-cloud",
    }
}

/// Signed in on this Mac, or couldn't be told (the tool is still tried).
fn tool_ready(t: &crate::coding::Tool) -> bool {
    t.found && t.signed_in != Some(false)
}

/// The tool Jelly codes with: the one the person picked, else the first one
/// signed in on this Mac (Claude Code, then Codex), else a connected cloud.
pub fn coder(chosen: Option<&str>, tools: &[crate::coding::Tool], cloud_connected: &[&str]) -> String {
    if let Some(c) = chosen.filter(|c| CODERS.contains(c)) {
        return c.to_string();
    }
    if let Some(t) = tools.iter().find(|t| tool_ready(t)) {
        return t.id.to_string();
    }
    for c in ["copilot", "cursor"] {
        if cloud_connected.contains(&cloud_service(c)) {
            return c.to_string();
        }
    }
    "claude".into()
}

/// The tool a job on this Mac runs with: the chosen one when it is here,
/// else any signed in.
pub fn mac_tool(coder: &str, tools: &[crate::coding::Tool]) -> Option<String> {
    tools.iter().find(|t| t.id == coder && tool_ready(t)).or_else(|| tools.iter().find(|t| tool_ready(t))).map(|t| t.id.to_string())
}

// ---- where a job runs -----------------------------------------------------------------------------

/// What decides where one job runs.
#[derive(Default, Clone, Debug)]
pub struct Facts {
    /// The person ticked this repository.
    pub ticked: bool,
    /// Its code is on GitHub.
    pub on_github: bool,
    /// The coding tool's cloud is set up.
    pub cloud_ready: bool,
    /// The cloud couldn't start a job on it last time.
    pub unreachable: bool,
    /// The cloud starts from the project's folder on this Mac (Claude Code).
    pub cloud_needs_folder: bool,
    /// The project has a folder on this Mac.
    pub folder: bool,
    /// Commits on the folder's branch GitHub doesn't have; None when the
    /// branch isn't on GitHub at all.
    pub unpushed: Option<u32>,
    /// Files changed in the folder and not committed.
    pub uncommitted: usize,
    /// A coding tool is signed in on this Mac.
    pub mac_ready: bool,
    /// The folder is one the person allows jobs in.
    pub mac_allowed: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Place {
    Cloud,
    Mac,
    Neither,
}

/// Where one job runs, and the one line its card says why.
pub fn decide(f: &Facts, cloud_name: &str) -> (Place, String) {
    let newest_here = f.folder && (f.uncommitted > 0 || f.unpushed != Some(0));
    let cloud_ok = f.ticked && f.on_github && f.cloud_ready && !f.unreachable && (!f.cloud_needs_folder || f.folder) && !newest_here;
    if cloud_ok {
        return (Place::Cloud, crate::os_words::by_os!("GitHub has your latest work, so this runs in the cloud and your Mac can sleep. It comes back as a pull request for your OK.", "GitHub has your latest work, so this runs in the cloud and your PC can sleep. It comes back as a pull request for your OK.").into());
    }
    if f.folder && f.mac_allowed && f.mac_ready {
        let why = if !f.on_github {
            crate::os_words::by_os!("This project isn't on GitHub, so it runs on this Mac.", "This project isn't on GitHub, so it runs on this PC.").to_string()
        } else if f.unreachable {
            format!("{cloud_name} can't reach this repository yet, so this runs on {}.", crate::os_words::here())
        } else if newest_here {
            crate::os_words::by_os!("Your newest changes are only on this Mac, so this runs here.", "Your newest changes are only on this PC, so this runs here.").to_string()
        } else {
            crate::os_words::by_os!("This runs on this Mac.", "This runs on this PC.").to_string()
        };
        return (Place::Mac, why);
    }
    (Place::Neither, String::new())
}

/// The project a job is for, from the name the agent gave: a ticked
/// repository ("owner/name" or "name"), or a folder on this Mac (its name,
/// path or the name of its repository).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Target {
    pub repo: Option<String>,
    pub folder: Option<crate::coding::Folder>,
}

pub fn resolve(asked: &str, ticks: &[String], folders: &[crate::coding::Folder], local: &[(String, String)]) -> Option<Target> {
    let a = asked.trim().trim_end_matches('/');
    let short = |r: &str| r.rsplit('/').next().unwrap_or(r).to_string();
    let repo_of_path = |p: &str| local.iter().find(|(_, lp)| lp == p).map(|(r, _)| r.clone());
    let folder_of_repo = |r: &str| folders.iter().find(|f| local.iter().any(|(lr, lp)| same(lr, r) && lp == &f.path)).cloned();
    // Nothing named and only one place to work: that one.
    if a.is_empty() {
        if ticks.len() == 1 && folders.len() <= 1 {
            let r = ticks[0].clone();
            return Some(Target { folder: folder_of_repo(&r), repo: Some(r) });
        }
        if ticks.is_empty() && folders.len() == 1 {
            let f = folders[0].clone();
            return Some(Target { repo: repo_of_path(&f.path), folder: Some(f) });
        }
        return None;
    }
    if let Some(r) = ticks.iter().find(|r| same(r, a) || same(&short(r), a)) {
        return Some(Target { folder: folder_of_repo(r), repo: Some(r.clone()) });
    }
    let f = folders.iter().find(|f| same(&f.name, a) || f.path == a || Path::new(&f.path).file_name().is_some_and(|n| same(&n.to_string_lossy(), a)))?;
    Some(Target { repo: repo_of_path(&f.path), folder: Some(f.clone()) })
}

/// The facts of one folder's git state (counted without untracked files:
/// a stray file is not newer work than GitHub has).
fn folder_state(path: &Path) -> (Option<u32>, usize) {
    let unpushed = git(path, &["rev-list", "--count", "@{u}..HEAD"]).and_then(|n| n.parse::<u32>().ok());
    let uncommitted = git(path, &["status", "--porcelain", "--untracked-files=no"]).map(|o| o.lines().filter(|l| !l.trim().is_empty()).count()).unwrap_or(0);
    (unpushed, uncommitted)
}

// ---- the repositories the cloud couldn't reach -----------------------------------------------------

const UNREACHABLE_KEY: &str = "coding_unreachable";

fn unreachable_list(storage: &Storage) -> Vec<String> {
    serde_json::from_str(&storage.get_string_setting(UNREACHABLE_KEY, "[]")).unwrap_or_default()
}

/// A cloud job couldn't start on this repository: its jobs run on this Mac
/// until the person gives the cloud access. There is no way to
/// ask Claude's cloud beforehand which repositories it can reach, so the
/// first job that fails to start there is how Jelly learns it.
pub fn mark_unreachable(storage: &Storage, repo: &str) {
    let mut list = unreachable_list(storage);
    if !list.iter().any(|r| same(r, repo)) {
        list.push(repo.to_string());
        storage.set_string_setting(UNREACHABLE_KEY, &serde_json::to_string(&list).unwrap_or_default());
        println!("[coding] the cloud couldn't start a job on {repo}; its jobs run on {} for now", crate::os_words::here());
    }
}

pub fn is_unreachable(storage: &Storage, repo: &str) -> bool {
    unreachable_list(storage).iter().any(|r| same(r, repo))
}

/// The person gave the cloud access: the next job tries the cloud again.
#[tauri::command(async)]
pub fn coding_reach_retry(storage: State<'_, Storage>, repo: String) -> CodingView {
    let list: Vec<String> = unreachable_list(&storage).into_iter().filter(|r| !same(r, &repo)).collect();
    storage.set_string_setting(UNREACHABLE_KEY, &serde_json::to_string(&list).unwrap_or_default());
    view(&storage)
}

// ---- where each job ran, for its card -------------------------------------------------------------

const PLACES_KEY: &str = "coding_job_places";
const PLACES_KEEP: usize = 300;

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct JobPlace {
    /// "cloud" or "mac".
    #[serde(rename = "where")]
    pub place: String,
    pub why: String,
}

fn places(storage: &Storage) -> Vec<(String, JobPlace)> {
    serde_json::from_str(&storage.get_string_setting(PLACES_KEY, "[]")).unwrap_or_default()
}

pub fn note_place(storage: &Storage, job_id: &str, place: &str, why: &str) {
    let mut list: Vec<(String, JobPlace)> = places(storage).into_iter().filter(|(j, _)| j != job_id).collect();
    list.push((job_id.to_string(), JobPlace { place: place.to_string(), why: why.to_string() }));
    let over = list.len().saturating_sub(PLACES_KEEP);
    list.drain(..over);
    storage.set_string_setting(PLACES_KEY, &serde_json::to_string(&list).unwrap_or_default());
}

pub fn place_of(storage: &Storage, job_id: &str) -> Option<JobPlace> {
    places(storage).into_iter().find(|(j, _)| j == job_id).map(|(_, p)| p)
}

#[tauri::command(async)]
pub fn coding_job_place(storage: State<'_, Storage>, job_id: String) -> Option<JobPlace> {
    place_of(&storage, &job_id)
}

// ---- a job waiting for GitHub ----------------------------------------------------------------------

/// A coding job asked for before GitHub was connected and with no folder on
/// this Mac to run it in: it waits for the person's Connect GitHub or Not
/// now, in the agent's chat.
#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct Pending {
    pub agent_id: String,
    pub job_id: String,
    pub tool: String,
    pub folder: String,
    pub task: String,
}

static PENDING: Mutex<Vec<Pending>> = Mutex::new(Vec::new());

fn take_pending(job_id: &str) -> Option<Pending> {
    let mut list = PENDING.lock().unwrap();
    let at = list.iter().position(|p| p.job_id == job_id)?;
    Some(list.remove(at))
}

#[tauri::command(async)]
pub fn coding_pending(agent_id: String) -> Option<Pending> {
    PENDING.lock().unwrap().iter().rev().find(|p| p.agent_id == agent_id).cloned()
}

/// GitHub is connected: the job carries on by itself.
#[tauri::command(async)]
pub fn coding_pending_continue(app: AppHandle, job_id: String) -> bool {
    let Some(p) = take_pending(&job_id) else { return false };
    std::thread::spawn(move || route(&app, &p.agent_id, &p.job_id, &p.tool, &p.folder, &p.task, false));
    true
}

/// Not now: the job runs on this Mac when a folder fits, else it says
/// plainly what is needed.
#[tauri::command(async)]
pub fn coding_pending_not_now(app: AppHandle, job_id: String) -> bool {
    let Some(p) = take_pending(&job_id) else { return false };
    std::thread::spawn(move || {
        if !run_where(&app, &p.agent_id, &p.job_id, &p.tool, &p.folder, &p.task, false, false) {
            crate::coding::post(&p.agent_id, &p.job_id, vec![serde_json::json!({ "kind": "failed", "text": crate::os_words::by_os!("Not started. It needs GitHub connected, or the project's folder on this Mac. Say when, and I'll start it.", "Not started. It needs GitHub connected, or the project's folder on this PC. Say when, and I'll start it.") })]);
        }
    });
    true
}

// ---- starting a job -------------------------------------------------------------------------------

/// Starts a coding job where it belongs, with no "where" question. Off
/// any socket loop: it reads git and the tools' sign-ins.
pub fn route(app: &AppHandle, agent_id: &str, job_id: &str, tool: &str, folder: &str, task: &str, again: bool) {
    if run_where(app, agent_id, job_id, tool, folder, task, again, true) {
        return;
    }
    let storage = app.state::<Storage>();
    // Nothing to run it with yet. Without GitHub, the agent's chat asks to
    // connect it and the job waits; with GitHub, say what's
    // missing in plain words.
    if !crate::cloud_coding::github_connected() {
        let p = Pending { agent_id: agent_id.into(), job_id: job_id.into(), tool: tool.into(), folder: folder.into(), task: task.into() };
        {
            let mut list = PENDING.lock().unwrap();
            list.retain(|q| q.job_id != job_id);
            list.push(p.clone());
            let over = list.len().saturating_sub(10);
            list.drain(..over);
        }
        let _ = app.emit("coding-connect-needed", &p);
        crate::coding::post(agent_id, job_id, vec![serde_json::json!({ "kind": "say", "text": "Connect GitHub once, so I can see your repositories and pick where each job runs. The card is in this chat." })]);
        println!("[coding] job {} waits for GitHub", &job_id[..8.min(job_id.len())]);
        return;
    }
    let ticks = ticked(&storage);
    let why = if ticks.is_empty() {
        "No repository is ticked for Jelly yet. Tick the ones it may work on in Settings, Connected apps.".to_string()
    } else if !folder.trim().is_empty() && !ticks.iter().any(|t| same(t, folder) || t.rsplit('/').next().is_some_and(|n| same(n, folder))) {
        format!("\"{}\" isn't one of the repositories Jelly may work on. Tick it in Settings, Connected apps.", folder.trim())
    } else {
        crate::os_words::by_os!("This repository needs its folder on this Mac, or a coding tool set up for the cloud. See Settings, Connected apps.", "This repository needs its folder on this PC, or a coding tool set up for the cloud. See Settings, Connected apps.").to_string()
    };
    crate::coding::post(agent_id, job_id, vec![serde_json::json!({ "kind": "failed", "text": why })]);
}

/// Runs the job in the cloud or on this Mac when it can; false when
/// neither fits. `cloud_allowed` false keeps it on this Mac.
fn run_where(app: &AppHandle, agent_id: &str, job_id: &str, tool: &str, folder: &str, task: &str, again: bool, cloud_allowed: bool) -> bool {
    let storage = app.state::<Storage>();
    let tools = crate::coding::tools();
    let cloud = crate::cloud_coding::options(&storage);
    let connected: Vec<&str> = cloud.iter().filter(|o| o.connected).map(|o| o.id).collect();
    let setup = crate::coding_setup::setup(&storage);
    let coder = coder(setup.coder.as_deref(), &tools, &connected);
    let service = cloud_service(&coder);
    let ticks = ticked(&storage);
    let folders = work_folders(&storage);
    let local = local_map(&storage);
    // A follow-up runs where the job ran.
    let before = again.then(|| place_of(&storage, job_id)).flatten();
    let Some(target) = resolve(folder, &ticks, &folders, &local) else { return false };
    let path = target.folder.as_ref().map(|f| PathBuf::from(&f.path));
    let (unpushed, uncommitted) = path.as_deref().map(folder_state).unwrap_or((Some(0), 0));
    let facts = Facts {
        ticked: target.repo.as_ref().is_some_and(|r| ticks.iter().any(|t| same(t, r))),
        on_github: target.repo.is_some(),
        cloud_ready: cloud_allowed && connected.contains(&service),
        unreachable: target.repo.as_deref().is_some_and(|r| is_unreachable(&storage, r)),
        cloud_needs_folder: service == "claude-cloud",
        folder: target.folder.is_some(),
        unpushed,
        uncommitted,
        mac_ready: mac_tool(&coder, &tools).is_some(),
        mac_allowed: target.folder.is_some(),
    };
    let cloud_name = if service == "claude-cloud" { "Claude" } else { coder_name(&coder) };
    let (mut place, mut why) = decide(&facts, cloud_name);
    if let Some(b) = before {
        if b.place == "cloud" && facts.ticked && facts.on_github && cloud_allowed {
            (place, why) = (Place::Cloud, b.why);
        } else if b.place == "mac" && facts.folder && facts.mac_ready {
            (place, why) = (Place::Mac, b.why);
        }
    }
    match place {
        Place::Cloud => {
            note_place(&storage, job_id, "cloud", &why);
            let repo = target.repo.unwrap_or_default();
            println!("[coding] job {} runs in the cloud ({service}) on {repo}", &job_id[..8.min(job_id.len())]);
            // The plan they agreed to travels with a cloud job too (the trust plan).
            let with_plan = match crate::job_trust::approved_plan(job_id) {
                Some(p) if !again => format!("{task}\n\n{}", crate::coding::plan_for_job(&p)),
                _ => task.to_string(),
            };
            crate::cloud_coding::start(app, agent_id, job_id, service, &repo, &with_plan);
            true
        }
        Place::Mac => {
            let Some(f) = target.folder else { return false };
            let mac = if tools.iter().any(|t| t.id == tool && tool_ready(t)) { tool.to_string() } else { mac_tool(&coder, &tools).unwrap_or_else(|| tool.to_string()) };
            note_place(&storage, job_id, "mac", &why);
            println!("[coding] job {} runs on {} in {}", &job_id[..8.min(job_id.len())], crate::os_words::here(), f.name);
            crate::coding::run_on_mac(app, agent_id, job_id, &mac, &f.path, task, again);
            true
        }
        Place::Neither => false,
    }
}

/// A cloud job that couldn't start: on this Mac when the project is here,
/// saying so; false when it isn't.
pub fn mac_instead(app: &AppHandle, agent_id: &str, job_id: &str, repo: &str, task: &str, why: &str) -> bool {
    let storage = app.state::<Storage>();
    let tools = crate::coding::tools();
    let coder = coder(crate::coding_setup::setup(&storage).coder.as_deref(), &tools, &[]);
    let Some(mac) = mac_tool(&coder, &tools) else { return false };
    let local = local_map(&storage);
    let Some(f) = work_folders(&storage).into_iter().find(|f| local.iter().any(|(r, p)| same(r, repo) && p == &f.path)) else { return false };
    note_place(&storage, job_id, "mac", why);
    crate::coding::post(agent_id, job_id, vec![serde_json::json!({ "kind": "say", "text": why })]);
    crate::coding::run_on_mac(app, agent_id, job_id, &mac, &f.path, task, false);
    true
}

// ---- Settings › Connected apps › Coding ------------------------------------------------------------

#[derive(Serialize, Clone, Debug)]
pub struct RepoRow {
    pub name: String,
    pub pushed_at: Option<String>,
    pub ticked: bool,
    /// Its folder on this Mac.
    pub folder: Option<String>,
    /// "cloud", "mac", or "" when a job couldn't run on it now.
    #[serde(rename = "where")]
    pub place: String,
    /// The person's newest work on it is only on this Mac.
    pub newest_here: bool,
    /// The cloud couldn't reach it last time.
    pub unreachable: bool,
}

#[derive(Serialize, Clone, Debug)]
pub struct CoderChoice {
    pub id: &'static str,
    pub name: &'static str,
    /// Ready to use now.
    pub ready: bool,
    /// The one thing still to do, in a plain sentence.
    pub needs: Option<String>,
}

#[derive(Serialize, Clone, Debug)]
pub struct CodingView {
    /// The GitHub account, when connected.
    pub github: Option<String>,
    pub github_connected: bool,
    pub coder: String,
    pub coder_name: &'static str,
    /// Under the tool's name: "Signed in on this Mac. Codex is signed in too."
    pub coder_line: String,
    pub choices: Vec<CoderChoice>,
    pub repos: Vec<RepoRow>,
    /// Folders added by hand whose project isn't on GitHub.
    pub other_folders: Vec<crate::coding::Folder>,
}

pub fn view(storage: &Storage) -> CodingView {
    let tools = crate::coding::tools();
    let cloud = crate::cloud_coding::options(storage);
    let connected: Vec<&str> = cloud.iter().filter(|o| o.connected).map(|o| o.id).collect();
    let setup = crate::coding_setup::setup(storage);
    let coder = coder(setup.coder.as_deref(), &tools, &connected);
    let service = cloud_service(&coder);
    let ticks = ticked(storage);
    let local = local_map(storage);
    let github = crate::cloud_coding::github_list(storage);
    let mac_ready = mac_tool(&coder, &tools).is_some();
    let cloud_name = if service == "claude-cloud" { "Claude" } else { coder_name(&coder) };
    let repos = github
        .iter()
        .map(|g| {
            let folder = local.iter().find(|(r, _)| same(r, &g.name)).map(|(_, p)| p.clone());
            let (unpushed, uncommitted) = folder.as_deref().map(|p| folder_state(Path::new(p))).unwrap_or((Some(0), 0));
            let ticked = ticks.iter().any(|t| same(t, &g.name));
            let unreachable = is_unreachable(storage, &g.name);
            let facts = Facts {
                ticked,
                on_github: true,
                cloud_ready: connected.contains(&service),
                unreachable,
                cloud_needs_folder: service == "claude-cloud",
                folder: folder.is_some(),
                unpushed,
                uncommitted,
                mac_ready,
                mac_allowed: folder.is_some(),
            };
            let place = match decide(&facts, cloud_name).0 {
                Place::Cloud => "cloud",
                Place::Mac => "mac",
                Place::Neither => "",
            };
            RepoRow { name: g.name.clone(), pushed_at: g.pushed_at.clone(), ticked, newest_here: folder.is_some() && (uncommitted > 0 || unpushed != Some(0)), folder, place: place.to_string(), unreachable }
        })
        .collect();
    let others: Vec<&str> = tools.iter().filter(|t| t.id != coder && tool_ready(t)).map(|t| t.name).collect();
    let coder_line = match (tools.iter().find(|t| t.id == coder), coder.as_str()) {
        (Some(t), _) if tool_ready(t) => format!("Signed in on {}.{}", crate::os_words::here(), if others.is_empty() { String::new() } else { format!(" {} is signed in too.", others.join(" and ")) }),
        (Some(t), _) if t.found => crate::os_words::by_os!("Installed on this Mac, not signed in yet.", "Installed on this PC, not signed in yet.").to_string(),
        (Some(_), _) => crate::os_words::by_os!("Not installed on this Mac yet.", "Not installed on this PC yet.").to_string(),
        (None, _) => cloud.iter().find(|o| o.id == service).map(|o| if o.connected { format!("Connected{}.", o.account.as_deref().map(|a| format!(" as {a}")).unwrap_or_default()) } else { o.setup.clone().unwrap_or_default() }).unwrap_or_default(),
    };
    let choices = CODERS
        .iter()
        .map(|&id| {
            let local_tool = tools.iter().find(|t| t.id == id);
            let opt = cloud.iter().find(|o| o.id == cloud_service(id));
            let ready = local_tool.map(tool_ready).unwrap_or(false) || opt.is_some_and(|o| o.connected);
            let needs = if ready { None } else { opt.and_then(|o| o.setup.clone()) };
            CoderChoice { id, name: coder_name(id), ready, needs }
        })
        .collect();
    let other_folders = crate::coding::folders(storage).into_iter().filter(|f| !local.iter().any(|(_, p)| p == &f.path)).collect();
    CodingView {
        github: crate::cloud_coding::github_account(storage),
        github_connected: crate::cloud_coding::github_connected(),
        coder_name: coder_name(&coder),
        coder,
        coder_line,
        choices,
        repos,
        other_folders,
    }
}

/// The Coding card as saved: no network, so it opens at once.
#[tauri::command(async)]
pub fn coding_view(storage: State<'_, Storage>) -> CodingView {
    view(&storage)
}

/// GitHub's list read again, then the card.
#[tauri::command]
pub async fn coding_view_refresh(app: AppHandle) -> Result<CodingView, String> {
    crate::cloud_coding::refresh_github_list(&app.state::<Storage>()).await?;
    tauri::async_runtime::spawn_blocking(move || view(&app.state::<Storage>())).await.map_err(|e| e.to_string())
}

/// A repository ticked or not. The first change keeps the rest as shown.
#[tauri::command(async)]
pub fn coding_tick(storage: State<'_, Storage>, repo: String, on: bool) -> CodingView {
    let mut s = crate::coding_setup::setup(&storage);
    if s.choices.is_empty() && (s.repos_set || !s.repos.is_empty()) {
        // A list saved the older way: every repository as it was shown is
        // taken as chosen, so nothing the person sees changes.
        let had = s.repos.clone();
        s.choices = crate::cloud_coding::github_list(&storage).into_iter().map(|g| { let on = had.iter().any(|r| same(r, &g.name)); (g.name, on) }).collect();
    }
    s.choices.retain(|(r, _)| !same(r, &repo));
    s.choices.push((repo, on));
    s.repos = with_choices(jelly_pick(&storage), &s.choices);
    s.repos_set = true;
    s.done = true;
    crate::coding_setup::save(&storage, &s);
    view(&storage)
}

/// The coding tool picked with Change.
#[tauri::command(async)]
pub fn coding_coder_set(storage: State<'_, Storage>, coder: String) -> Result<CodingView, String> {
    if !CODERS.contains(&coder.as_str()) {
        return Err("That isn't a coding tool Jelly knows.".into());
    }
    let mut s = crate::coding_setup::setup(&storage);
    s.coder = Some(coder);
    s.done = true;
    crate::coding_setup::save(&storage, &s);
    Ok(view(&storage))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::coding::{Folder, Tool};

    fn tool(id: &'static str, found: bool, signed_in: Option<bool>) -> Tool {
        Tool { id, name: coder_name(id), found, version: None, signed_in, plan: None, install: None, sign_in: None }
    }

    fn base() -> Facts {
        Facts { ticked: true, on_github: true, cloud_ready: true, cloud_needs_folder: true, folder: true, unpushed: Some(0), uncommitted: 0, mac_ready: true, mac_allowed: true, ..Default::default() }
    }

    #[test]
    fn a_job_runs_in_the_cloud_only_when_github_has_the_latest_work() {
        assert_eq!(decide(&base(), "Claude").0, Place::Cloud);
        let unpushed = Facts { unpushed: Some(2), ..base() };
        let (p, why) = decide(&unpushed, "Claude");
        assert_eq!(p, Place::Mac);
        assert!(why.contains(&format!("only on {}", crate::os_words::here())), "{why}");
        assert_eq!(decide(&Facts { uncommitted: 1, ..base() }, "Claude").0, Place::Mac, "a changed file not committed stays here");
        assert_eq!(decide(&Facts { unpushed: None, ..base() }, "Claude").0, Place::Mac, "a branch GitHub doesn't have stays here");
    }

    #[test]
    fn the_cloud_that_cannot_reach_a_repository_sends_its_jobs_to_this_mac() {
        let (p, why) = decide(&Facts { unreachable: true, ..base() }, "Claude");
        assert_eq!(p, Place::Mac);
        assert!(why.starts_with("Claude can't reach this repository"), "{why}");
        let (p, _) = decide(&Facts { unreachable: true, folder: false, mac_allowed: false, ..base() }, "Claude");
        assert_eq!(p, Place::Neither, "no folder here and no cloud: nowhere to run");
    }

    #[test]
    fn claude_in_the_cloud_starts_from_a_folder_on_this_mac_but_copilot_does_not() {
        let no_folder = Facts { folder: false, mac_allowed: false, ..base() };
        assert_eq!(decide(&no_folder, "Claude").0, Place::Neither);
        assert_eq!(decide(&Facts { cloud_needs_folder: false, ..no_folder }, "GitHub Copilot").0, Place::Cloud);
    }

    #[test]
    fn a_project_not_on_github_or_not_ticked_runs_on_this_mac() {
        let (p, why) = decide(&Facts { on_github: false, ticked: false, ..base() }, "Claude");
        assert_eq!(p, Place::Mac);
        assert!(why.contains("isn't on GitHub"), "{why}");
        assert_eq!(decide(&Facts { ticked: false, ..base() }, "Claude").0, Place::Mac);
        assert_eq!(decide(&Facts { cloud_ready: false, ..base() }, "Claude").0, Place::Mac);
        assert_eq!(decide(&Facts { cloud_ready: false, mac_ready: false, ..base() }, "Claude").0, Place::Neither);
    }

    #[test]
    fn githubs_list_is_newest_first_and_the_known_ones_are_ticked() {
        let list = newest_first(vec![
            GhRepo { name: "me/old".into(), pushed_at: Some("2026-10-01T00:00:00Z".into()) },
            GhRepo { name: "me/none".into(), pushed_at: None },
            GhRepo { name: "me/JellySync".into(), pushed_at: Some("2026-11-27T08:00:00Z".into()) },
        ]);
        assert_eq!(list.iter().map(|g| g.name.as_str()).collect::<Vec<_>>(), vec!["me/JellySync", "me/old", "me/none"]);
        let local = vec![("me/jellysync".to_string(), "/w/jelly-line".to_string())];
        let now = chrono::DateTime::parse_from_rfc3339("2026-11-27T12:00:00Z").unwrap().timestamp_millis();
        assert_eq!(default_ticks(&list, &local, &[], now, &|_| None), vec!["me/JellySync".to_string()], "matched without minding case");
    }

    /// A project folder is found by its origin whatever it is called, two
    /// levels down at most, skipping hidden and dependency folders.
    #[test]
    fn a_project_folder_is_found_whatever_it_is_called() {
        let root = std::env::temp_dir().join(format!("jelly-discover-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let init = |dir: &Path, remote: &str| {
            std::fs::create_dir_all(dir).unwrap();
            let run = |args: &[&str]| crate::coding::command(crate::coding::git_bin()).arg("-C").arg(dir).args(args).output().unwrap();
            run(&["init", "-q"]);
            run(&["remote", "add", "origin", remote]);
        };
        init(&root.join("WORK/smart-jelly-voice-notes"), "https://github.com/SmartJellyAi/open-dictation-and-meetings.git");
        init(&root.join("top-level"), "git@github.com:me/top.git");
        init(&root.join("WORK/deep/too-deep"), "https://github.com/me/deep.git");
        init(&root.join("WORK/node_modules/dep"), "https://github.com/x/dep.git");
        init(&root.join("WORK/.hidden"), "https://github.com/me/hidden.git");
        let found = git_folders_under(&[root.clone()]);
        let names: Vec<String> = found.iter().map(|p| p.file_name().unwrap().to_string_lossy().to_string()).collect();
        assert!(names.contains(&"smart-jelly-voice-notes".to_string()), "{names:?}");
        assert!(names.contains(&"top-level".to_string()), "{names:?}");
        assert!(!names.iter().any(|n| n == "too-deep" || n == "dep" || n == ".hidden"), "{names:?}");
        let voice = found.iter().find(|p| p.ends_with("smart-jelly-voice-notes")).unwrap();
        let repo = git(voice, &["remote", "get-url", "origin"]).and_then(|o| crate::coding::github_repo(&o));
        assert_eq!(repo.as_deref(), Some("SmartJellyAi/open-dictation-and-meetings"));
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Jelly ticks only what the person works on lately, or whose folder they
    /// added; their own ticks win.
    #[test]
    fn only_work_from_lately_is_ticked_and_the_persons_ticks_win() {
        let day = 24 * 60 * 60 * 1000_i64;
        let now = chrono::DateTime::parse_from_rfc3339("2026-11-27T12:00:00Z").unwrap().timestamp_millis();
        let gh = |n: &str, pushed: &str| GhRepo { name: n.into(), pushed_at: Some(pushed.into()) };
        let github = vec![
            gh("me/JellySync", "2026-11-27T08:00:00Z"),
            gh("me/OldTerminal", "2025-11-20T08:00:00Z"),
            gh("me/OldKitchen", "2026-08-03T08:00:00Z"),
            gh("me/side", "2026-06-01T08:00:00Z"),
            gh("me/added", "2026-01-01T08:00:00Z"),
            gh("me/not-here", "2026-11-26T08:00:00Z"),
        ];
        let local: Vec<(String, String)> = ["JellySync", "OldTerminal", "OldKitchen", "side", "added"].iter().map(|n| (format!("me/{n}"), format!("/w/{n}"))).collect();
        let commits = |p: &str| if p == "/w/side" { Some(now - 3 * day) } else { Some(now - 200 * day) };
        let picked = default_ticks(&github, &local, &["/w/added".to_string()], now, &commits);
        assert_eq!(picked, vec!["me/JellySync".to_string(), "me/side".to_string(), "me/added".to_string()], "pushed lately, committed lately, or added by hand");
        let theirs = with_choices(picked, &[("me/OldKitchen".to_string(), true), ("me/side".to_string(), false)]);
        assert!(theirs.contains(&"me/OldKitchen".to_string()) && !theirs.contains(&"me/side".to_string()), "{theirs:?}");
    }

    #[test]
    fn a_repository_finds_its_folder_on_this_mac_by_its_origin() {
        let local = vec![("me/JellySync".to_string(), "/w/jelly-line".to_string()), ("me/site".to_string(), "/w/jelly-website".to_string())];
        let folders = vec![Folder { name: "jelly-line".into(), path: "/w/jelly-line".into() }];
        let ticks = vec!["me/JellySync".to_string(), "me/proxy".to_string()];
        let t = resolve("JellySync", &ticks, &folders, &local).unwrap();
        assert_eq!(t.repo.as_deref(), Some("me/JellySync"));
        assert_eq!(t.folder.as_ref().map(|f| f.path.as_str()), Some("/w/jelly-line"));
        let t = resolve("jelly-line", &ticks, &folders, &local).unwrap();
        assert_eq!(t.repo.as_deref(), Some("me/JellySync"), "a folder's name finds its repository");
        let t = resolve("me/proxy", &ticks, &folders, &local).unwrap();
        assert!(t.folder.is_none(), "a ticked repository not on this Mac has no folder");
        assert!(resolve("me/site", &ticks, &folders, &local).is_none(), "not ticked and not a work folder: not allowed");
        assert!(resolve("", &ticks, &folders, &local).is_none(), "two places and nothing named: not guessed");
    }

    #[test]
    fn the_tool_is_the_one_signed_in_unless_the_person_picked_one() {
        let tools = vec![tool("claude", true, Some(false)), tool("codex", true, Some(true))];
        assert_eq!(coder(None, &tools, &[]), "codex", "Claude Code isn't signed in, Codex is");
        assert_eq!(coder(Some("cursor"), &tools, &[]), "cursor");
        assert_eq!(coder(None, &[tool("claude", false, None)], &["copilot"]), "copilot");
        assert_eq!(mac_tool("claude", &tools).as_deref(), Some("codex"));
        assert_eq!(cloud_service("claude"), "claude-cloud");
    }

    #[test]
    fn where_each_job_ran_is_kept_for_its_card() {
        let st = Storage::in_memory_for_tests();
        note_place(&st, "job-1", "cloud", "GitHub has your latest work.");
        note_place(&st, "job-2", "mac", crate::os_words::by_os!("Your newest changes are only on this Mac, so this runs here.", "Your newest changes are only on this PC, so this runs here."));
        assert_eq!(place_of(&st, "job-1").unwrap().place, "cloud");
        assert_eq!(place_of(&st, "job-2").unwrap().place, "mac");
        assert!(place_of(&st, "job-3").is_none());
        mark_unreachable(&st, "me/Win");
        assert!(is_unreachable(&st, "me/win"));
    }
}
