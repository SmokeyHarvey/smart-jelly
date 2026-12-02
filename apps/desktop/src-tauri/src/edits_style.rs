//! "Your editing style" on the Edits card. One button starts the study job that a line in
//! an agent's chat already starts: for each video the person made in
//! Edits, the video agent is asked to study it, and the server runs its
//! study job (it only reads, and saves rules under How you make videos).
//! One job reads one video, and an agent runs one job at a time, so they
//! go one after another, five at the most.
//!
//! What the row shows comes from what is there: a study is running when
//! this app is driving one or the agent's own job is a study; "Learned"
//! is the rules kept in storage, with the day the newest was saved.

use crate::storage::Storage;
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use tauri::{AppHandle, Manager};

/// The last run started from the card, kept so "from N videos" is a
/// record and not a guess.
const RUN: &str = "edits_style_run";
/// Videos one press reads, newest first.
const MOST: usize = 5;
/// The server's own skill for a study job: how a study is told from a cut.
const STUDY_SKILL: &str = "edits_study";

/// A run is going in this app (the thread below).
static DRIVING: AtomicBool = AtomicBool::new(false);
/// The person pressed Stop.
static STOP: AtomicBool = AtomicBool::new(false);

#[derive(serde::Serialize, serde::Deserialize, Default, Clone, Debug, PartialEq)]
struct Run {
    agent_id: String,
    videos: Vec<String>,
    /// Which video is being read, from 0.
    at: usize,
    /// Studies that ended with their rules saved.
    done: usize,
    started_at: i64,
    ended_at: Option<i64>,
    /// One plain sentence when the run could not go on.
    said: Option<String>,
}

fn run_of(storage: &Storage) -> Option<Run> {
    serde_json::from_str(&storage.get_string_setting(RUN, "")).ok()
}

fn keep(storage: &Storage, run: &Run) {
    storage.set_string_setting(RUN, &serde_json::to_string(run).unwrap_or_default());
}

/// What the row is drawn from.
#[derive(Default, Debug, Clone, PartialEq)]
struct Facts {
    /// This app is driving a run: (video being read from 1, how many).
    driving: Option<(usize, usize)>,
    /// The video agent's own job is a study, running now.
    live: bool,
    /// That job waits for the person's answer.
    waiting: bool,
    /// Rules kept under How you make videos, without the person's own words on a cut.
    rules: usize,
    /// When the newest of them was saved.
    learned_at: Option<i64>,
    /// Videos the last run from here learned from, when it recorded any.
    from_videos: Option<usize>,
    /// Videos in Edits, when Edits could be asked.
    videos: Option<usize>,
    said: Option<String>,
}

#[derive(serde::Serialize, Debug, Clone, PartialEq)]
pub struct EditsStyle {
    /// none, studying or learned.
    pub state: String,
    pub desc: String,
    /// Edits answered and holds no videos: the Study button is off.
    pub no_videos: bool,
    pub said: Option<String>,
}

/// The day a rule was saved, as "28 Nov", in the person's own time.
fn day_month(ms: i64) -> String {
    use chrono::TimeZone;
    chrono::Local.timestamp_millis_opt(ms).single().map(|d| d.format("%-d %b").to_string()).unwrap_or_default()
}

fn count(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

/// The row's state and words. Pure, for the tests.
fn row(f: &Facts, day: &dyn Fn(i64) -> String) -> EditsStyle {
    if f.driving.is_some() || f.live {
        let desc = if f.waiting {
            "Your video agent has a question about this study. Answer it in its chat.".to_string()
        } else {
            match f.driving {
                Some((n, m)) if m > 0 => format!("Reading video {n} of {m}. This takes a few minutes. You can keep working."),
                _ => "Reading your videos. This takes a few minutes. You can keep working.".to_string(),
            }
        };
        return EditsStyle { state: "studying".into(), desc, no_videos: false, said: None };
    }
    let no_videos = f.videos == Some(0);
    if f.rules > 0 {
        let from = f.from_videos.filter(|n| *n > 0).map(|n| format!(" from {}", count(n, "video", "videos"))).unwrap_or_default();
        let on = f.learned_at.map(day).filter(|d| !d.is_empty()).map(|d| format!(" on {d}")).unwrap_or_default();
        let desc = format!("Learned{from}{on}: {} kept. Jelly cuts your way from now on. Tell an agent what to change any time.", count(f.rules, "rule", "rules"));
        return EditsStyle { state: "learned".into(), desc, no_videos, said: f.said.clone() };
    }
    let desc = if no_videos {
        "No videos in Edits yet. Edit one yourself, then come back."
    } else {
        "Jelly can learn how you cut from videos you already made in Edits: your pace, captions and layout. It only reads them. Nothing is changed or exported."
    };
    EditsStyle { state: "none".into(), desc: desc.into(), no_videos, said: f.said.clone() }
}

/// The names of the videos in Edits' answer to `projects`, in its own
/// order (Edits lists the newest first; its dates are words like "Today",
/// so the order is not worked out again here). A video kept only in the
/// cloud cannot be opened on this computer and is left out. None when the
/// answer is not a list of projects.
fn videos_from(text: &str) -> Option<Vec<String>> {
    let v: serde_json::Value = serde_json::from_str(text).ok()?;
    let mut out: Vec<String> = Vec::new();
    for p in v.get("projects")?.as_array()? {
        if p.get("isCloudOnly").and_then(|c| c.as_bool()) == Some(true) {
            continue;
        }
        let Some(name) = p.get("name").and_then(|n| n.as_str()).map(str::trim).filter(|n| !n.is_empty()) else { continue };
        // A study names its video by name: two of one name are one ask.
        if !out.iter().any(|o| o == name) {
            out.push(name.to_string());
        }
    }
    Some(out)
}

/// The person's videos, asked of Edits. None when Edits is closed, is not
/// on its home screen, or did not answer.
fn videos() -> Option<Vec<String>> {
    if !crate::edits::server_up() {
        return None;
    }
    let a = crate::edits::call("projects", &serde_json::json!({})).ok()?;
    if a.is_error {
        return None;
    }
    videos_from(&a.text)
}

/// What the agent is asked, as the person would type it in its chat. The
/// agent's mind starts the study job from it, with the video's name.
fn ask(video: &str) -> String {
    format!("Study my video \"{video}\" in Edits to learn how I edit.")
}

/// What a job (the server's task) says of itself.
#[derive(Debug, Clone, PartialEq, Default)]
struct Job {
    id: String,
    state: String,
    edits: bool,
    /// The skills are set on its first step; empty before.
    skills: Vec<String>,
}

impl Job {
    fn of(task: &serde_json::Value) -> Job {
        let s = |k: &str| task.get(k).and_then(|v| v.as_str()).unwrap_or("").to_string();
        Job {
            id: s("id"),
            state: s("state"),
            edits: task.get("edits").and_then(|v| v.as_bool()).unwrap_or(false),
            skills: task.get("skills").and_then(|v| v.as_array()).map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect()).unwrap_or_default(),
        }
    }
    fn over(&self) -> bool {
        matches!(self.state.as_str(), "done" | "failed" | "stopped")
    }
    fn waiting(&self) -> bool {
        self.state.starts_with("waiting_")
    }
    fn study(&self) -> bool {
        self.edits && self.skills.iter().any(|s| s == STUDY_SKILL)
    }
    /// A video job whose skills are known and are not the study's: the
    /// agent took the ask for a cut.
    fn a_cut(&self) -> bool {
        self.edits && !self.skills.is_empty() && !self.study()
    }
}

/// The agent's job as the server has it now. Err when it cannot be asked.
fn job_now(agent: &str) -> Result<Option<Job>, String> {
    crate::rt::block_on(crate::agents::agent_status(agent.to_string())).map(|s| s.task.as_ref().map(Job::of))
}

/// The video agent when there is one already (nothing is made here).
fn video_agent(storage: &Storage) -> Option<String> {
    let agents: Vec<(String, String)> = crate::agents::last_agents()?.into_iter().map(|a| (a.id, a.name)).collect();
    crate::clips_watch::pick(&agents, &storage.get_string_setting(crate::clips_watch::AGENT, ""))
}

fn facts(storage: &Storage, ask_edits: bool) -> Facts {
    let run = run_of(storage);
    let driving = DRIVING.load(SeqCst);
    let rules: Vec<i64> = storage.list_instructions("video").into_iter().filter(|i| !i.text.starts_with(crate::edits::OWN_WORDS)).map(|i| i.created_at).collect();
    let agent = if driving { run.as_ref().map(|r| r.agent_id.clone()) } else { video_agent(storage) };
    // The job as this computer last heard it; the storage lock is let go
    // before the server is asked.
    let heard = agent.as_ref().and_then(|id| serde_json::from_str::<serde_json::Value>(&storage.get_string_setting(&format!("agent_task_{id}"), "")).ok()).filter(|v| !v.is_null()).map(|v| Job::of(&v));
    let mut job = heard.filter(|j| j.study() && !j.over());
    // A study this app is not driving (asked for in the chat): a lost
    // frame can leave a job that ended looking alive, so the server says.
    if !driving && job.is_some() {
        if let Some(Ok(now)) = agent.as_deref().map(job_now) {
            job = now.filter(|j| j.study() && !j.over());
        }
    }
    let studying = driving || job.is_some();
    Facts {
        driving: run.as_ref().filter(|_| driving).map(|r| ((r.at + 1).min(r.videos.len()), r.videos.len())),
        live: job.is_some(),
        waiting: job.as_ref().is_some_and(Job::waiting),
        rules: rules.len(),
        learned_at: rules.iter().copied().max(),
        from_videos: run.as_ref().filter(|r| r.ended_at.is_some()).map(|r| r.done),
        // Edits is the agent's while it studies: it is not asked then.
        videos: if ask_edits && !studying && crate::edits::connected() { videos().map(|v| v.len()) } else { None },
        said: run.as_ref().filter(|_| !driving).and_then(|r| r.said.clone()),
    }
}

/// The row as it stands. Asks Edits for its videos (on this computer) and,
/// only when a study from the chat looks alive, the server for that job.
#[tauri::command(async)]
pub fn edits_style(app: AppHandle) -> EditsStyle {
    row(&facts(&app.state::<Storage>(), true), &day_month)
}

/// "Study my videos" and "Study again": the video agent is asked to study
/// each of the person's videos, one after another.
#[tauri::command(async)]
pub fn edits_study_start(app: AppHandle) -> Result<EditsStyle, String> {
    let storage = app.state::<Storage>();
    if !crate::edits::connected() {
        return Err("Connect Edits first.".into());
    }
    if DRIVING.swap(true, SeqCst) {
        return Ok(row(&facts(&storage, false), &day_month));
    }
    let begin = || -> Result<Run, String> {
        if !crate::edits::server_up() && !(crate::edits::auto_open(&storage) && crate::edits::launch()) {
            return Err("Edits is closed. Open Edits, then try again.".into());
        }
        let Some(mut names) = videos() else {
            return Err("Jelly could not see your videos in Edits. Open Edits on its home screen, then try again.".into());
        };
        if names.is_empty() {
            return Err("No videos in Edits yet. Edit one yourself, then come back.".into());
        }
        names.truncate(MOST);
        // The agent that cuts their videos; made as it is for new clips
        // when they have none yet.
        let Some(agent_id) = crate::clips_watch::agent(&app, &storage) else {
            return Err("Jelly could not reach your video agent. Check your connection, then try again.".into());
        };
        // Starting a job ends the one an agent is on: never over their work.
        match job_now(&agent_id) {
            Ok(Some(j)) if !j.over() => return Err("Your video agent is busy with another job. Try again when it is done.".into()),
            Ok(_) => {}
            Err(_) => return Err("Jelly could not reach your video agent. Check your connection, then try again.".into()),
        }
        Ok(Run { agent_id, videos: names, started_at: crate::jobs::now_ms(), ..Default::default() })
    };
    let run = match begin() {
        Ok(r) => r,
        Err(e) => {
            DRIVING.store(false, SeqCst);
            return Err(e);
        }
    };
    STOP.store(false, SeqCst);
    keep(&storage, &run);
    let a = app.clone();
    let spawned = std::thread::Builder::new().name("edits-style".into()).spawn(move || {
        let storage = a.state::<Storage>();
        let mut run = run;
        drive(&a, &storage, &mut run);
        run.ended_at = Some(crate::jobs::now_ms());
        keep(&storage, &run);
        DRIVING.store(false, SeqCst);
        STOP.store(false, SeqCst);
        println!("[edits] style study ended: {} of {} video(s) learned from", run.done, run.videos.len());
    });
    if spawned.is_err() {
        DRIVING.store(false, SeqCst);
        return Err("Jelly could not start the study. Try again.".into());
    }
    Ok(row(&facts(&storage, false), &day_month))
}

fn nap(secs: u64) {
    std::thread::sleep(std::time::Duration::from_secs(secs));
}

/// How one video's study ended.
#[derive(Debug, PartialEq)]
enum Ended {
    /// Its rules were saved (the server ends a study as done only then).
    Learned,
    /// It failed or went away: the next video is still read.
    Not,
    /// Stopped, by the button or in the chat: the run ends.
    Stopped,
    /// The run cannot go on; the sentence is shown.
    Cannot(String),
}

const NOT_STARTED: &str = "The study did not start. Open your video agent's chat to see what it said.";
const LOST_TOUCH: &str = "Jelly lost touch with the study. Check your connection, then study again.";

fn drive(app: &AppHandle, storage: &Storage, run: &mut Run) {
    for i in 0..run.videos.len() {
        if STOP.load(SeqCst) {
            return;
        }
        run.at = i;
        keep(storage, run);
        match one(app, &run.agent_id, &run.videos[i]) {
            Ended::Learned => run.done += 1,
            Ended::Not => {}
            Ended::Stopped => return,
            Ended::Cannot(why) => {
                run.said = Some(why);
                return;
            }
        }
    }
    if run.done == 0 {
        run.said = Some("Jelly could not finish reading your videos. Open your video agent's chat to see why.".into());
    }
}

/// One video: the ask, then the job it starts, watched to its end.
fn one(app: &AppHandle, agent: &str, video: &str) -> Ended {
    let before = match job_now(agent) {
        Ok(Some(j)) if !j.over() => return Ended::Cannot("Your video agent is busy with another job. Try again when it is done.".into()),
        Ok(j) => j.map(|j| j.id).unwrap_or_default(),
        Err(_) => return Ended::Cannot(LOST_TOUCH.into()),
    };
    // The same message the chat sends (agents.rs), so the job is the one
    // the person would start by asking.
    if crate::rt::block_on(crate::agents::agent_send(app.clone(), agent.to_string(), ask(video))).is_err() {
        return Ended::Cannot("The study did not start. Check your connection, then try again.".into());
    }
    // The job the ask started: a new video job on this agent.
    let mut mine: Option<Job> = None;
    for _ in 0..30 {
        if STOP.load(SeqCst) {
            break;
        }
        if let Ok(Some(j)) = job_now(agent) {
            if j.id != before && j.edits {
                mine = Some(j);
                break;
            }
        }
        nap(3);
    }
    let Some(mine) = mine else {
        // Stop may land while the job is starting: whatever study is live goes.
        if STOP.load(SeqCst) {
            stop_study(app, agent);
            return Ended::Stopped;
        }
        return Ended::Cannot(NOT_STARTED.into());
    };
    let mut missed = 0u32;
    loop {
        if STOP.load(SeqCst) {
            let _ = crate::rt::block_on(crate::agents::agent_stop_job(app.clone(), agent.to_string()));
            return Ended::Stopped;
        }
        match job_now(agent) {
            Err(_) => {
                missed += 1;
                // Five minutes with no word of the job.
                if missed > 60 {
                    return Ended::Cannot(LOST_TOUCH.into());
                }
            }
            // Another job took its place, or none is kept: it is over, and
            // nothing says it saved its rules.
            Ok(None) => return Ended::Not,
            Ok(Some(j)) if j.id != mine.id => return Ended::Not,
            Ok(Some(j)) => {
                missed = 0;
                // The card says nothing is changed: a cut is not let run.
                if j.a_cut() && !j.over() {
                    let _ = crate::rt::block_on(crate::agents::agent_stop_job(app.clone(), agent.to_string()));
                    return Ended::Cannot("Your video agent started a cut instead of a study, so Jelly stopped it. Nothing was exported. Ask it in its chat to study a video by name.".into());
                }
                match j.state.as_str() {
                    "done" if j.study() => return Ended::Learned,
                    "stopped" => return Ended::Stopped,
                    "done" | "failed" => return Ended::Not,
                    _ => {}
                }
            }
        }
        nap(5);
    }
}

/// Stops the agent's job when it is a study, and only then.
fn stop_study(app: &AppHandle, agent: &str) {
    if matches!(job_now(agent), Ok(Some(j)) if j.study() && !j.over()) {
        let _ = crate::rt::block_on(crate::agents::agent_stop_job(app.clone(), agent.to_string()));
    }
}

/// "Stop": the run from here ends after the job it is on is stopped; a
/// study asked for in the chat is stopped as its chat's Stop does.
#[tauri::command(async)]
pub fn edits_study_stop(app: AppHandle) -> EditsStyle {
    let storage = app.state::<Storage>();
    let driving = DRIVING.load(SeqCst);
    if driving {
        STOP.store(true, SeqCst);
    }
    let agent = if driving { run_of(&storage).map(|r| r.agent_id) } else { video_agent(&storage) };
    if let Some(id) = agent {
        stop_study(&app, &id);
    }
    row(&facts(&storage, false), &day_month)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn day(_: i64) -> String {
        "28 Nov".into()
    }

    #[test]
    fn nothing_learned_offers_the_study() {
        let r = row(&Facts::default(), &day);
        assert_eq!(r.state, "none");
        assert!(r.desc.starts_with("Jelly can learn how you cut from videos you already made in Edits"));
        assert!(!r.no_videos, "not knowing how many videos there are never switches the button off");
    }

    #[test]
    fn no_videos_in_edits_says_so_and_holds_the_button() {
        let r = row(&Facts { videos: Some(0), ..Default::default() }, &day);
        assert_eq!(r.state, "none");
        assert_eq!(r.desc, "No videos in Edits yet. Edit one yourself, then come back.");
        assert!(r.no_videos);
    }

    #[test]
    fn a_run_from_here_counts_its_videos() {
        let r = row(&Facts { driving: Some((2, 5)), rules: 9, ..Default::default() }, &day);
        assert_eq!(r.state, "studying");
        assert_eq!(r.desc, "Reading video 2 of 5. This takes a few minutes. You can keep working.");
    }

    #[test]
    fn a_study_asked_for_in_the_chat_has_no_count() {
        let r = row(&Facts { live: true, ..Default::default() }, &day);
        assert_eq!(r.state, "studying");
        assert_eq!(r.desc, "Reading your videos. This takes a few minutes. You can keep working.");
        let w = row(&Facts { live: true, waiting: true, driving: Some((1, 3)), ..Default::default() }, &day);
        assert_eq!(w.desc, "Your video agent has a question about this study. Answer it in its chat.");
    }

    #[test]
    fn learned_is_only_ever_the_rules_that_are_kept() {
        // A run that ended with nothing kept is not "Learned".
        let none = row(&Facts { from_videos: Some(3), learned_at: None, rules: 0, said: Some("Why.".into()), ..Default::default() }, &day);
        assert_eq!(none.state, "none");
        assert_eq!(none.said.as_deref(), Some("Why."));
        let r = row(&Facts { rules: 12, learned_at: Some(1), from_videos: Some(4), ..Default::default() }, &day);
        assert_eq!(r.state, "learned");
        assert_eq!(r.desc, "Learned from 4 videos on 28 Nov: 12 rules kept. Jelly cuts your way from now on. Tell an agent what to change any time.");
        let one = row(&Facts { rules: 1, learned_at: Some(1), from_videos: Some(1), ..Default::default() }, &day);
        assert!(one.desc.starts_with("Learned from 1 video on 28 Nov: 1 rule kept."), "{}", one.desc);
        // Rules from a study asked for in the chat: no count of videos was recorded.
        let chat = row(&Facts { rules: 14, learned_at: Some(1), from_videos: None, ..Default::default() }, &day);
        assert!(chat.desc.starts_with("Learned on 28 Nov: 14 rules kept."), "{}", chat.desc);
        let zero = row(&Facts { rules: 14, learned_at: Some(1), from_videos: Some(0), ..Default::default() }, &day);
        assert!(zero.desc.starts_with("Learned on 28 Nov: 14 rules kept."), "{}", zero.desc);
    }

    #[test]
    fn the_words_hold_no_dashes() {
        let all = [
            row(&Facts::default(), &day),
            row(&Facts { videos: Some(0), ..Default::default() }, &day),
            row(&Facts { driving: Some((1, 2)), ..Default::default() }, &day),
            row(&Facts { live: true, waiting: true, ..Default::default() }, &day),
            row(&Facts { rules: 3, learned_at: Some(1), from_videos: Some(2), ..Default::default() }, &day),
        ];
        for r in all {
            assert!(!r.desc.contains('\u{2014}') && !r.desc.contains('\u{2013}'), "{}", r.desc);
        }
    }

    #[test]
    fn the_videos_are_read_from_edits_answer_in_its_order() {
        let text = r#"{ "cloudRefreshTimedOut": false, "projects": [
            { "name": "New project 11", "id": "A", "lastModified": "Today", "isCloudOnly": false },
            { "name": "Launch reel", "id": "B", "lastModified": "Yesterday" },
            { "name": "Old one", "id": "C", "isCloudOnly": true },
            { "name": "Launch reel", "id": "D" },
            { "name": "  ", "id": "E" } ] }"#;
        assert_eq!(videos_from(text), Some(vec!["New project 11".to_string(), "Launch reel".to_string()]));
        assert_eq!(videos_from(r#"{"projects": []}"#), Some(Vec::new()));
        assert_eq!(videos_from("projects is not a tool on this screen"), None, "no answer is not 'no videos'");
        assert_eq!(videos_from(r#"{"ok": true}"#), None);
    }

    #[test]
    fn a_study_job_is_told_from_a_cut_by_its_skill() {
        let study = Job::of(&serde_json::json!({ "id": "t1", "state": "running", "edits": true, "skills": ["edits_study"] }));
        assert!(study.study() && !study.over() && !study.a_cut());
        let cut = Job::of(&serde_json::json!({ "id": "t2", "state": "waiting_yes", "edits": true, "skills": ["edits_editor", "edits_reel"] }));
        assert!(cut.a_cut() && !cut.study() && cut.waiting());
        // Before its first step a job has no skills yet: not called a cut.
        let fresh = Job::of(&serde_json::json!({ "id": "t3", "state": "running", "edits": true, "skills": [] }));
        assert!(!fresh.a_cut() && !fresh.study());
        let web = Job::of(&serde_json::json!({ "id": "t4", "state": "done", "skills": ["edits_study"] }));
        assert!(!web.study() && web.over(), "a job that is not in Edits is never a study");
    }

    #[test]
    fn the_ask_names_the_video() {
        assert_eq!(ask("Launch reel"), "Study my video \"Launch reel\" in Edits to learn how I edit.");
    }
}
