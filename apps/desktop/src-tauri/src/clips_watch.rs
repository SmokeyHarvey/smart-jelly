//! New clips arrive with nothing asked. Clips put in the Clips folder in Finder are seen
//! here. Once copying has been still for a minute, the agent that cuts
//! videos hears about that folder, once: it offers a cut, or makes one
//! when New clips arrive is switched on (`agent_do.ts`, `onClipsEvent`).
//!
//! Clips given on a chat, and clips a job was already asked to cut, are
//! never news. Nothing here exports or posts.

use std::collections::HashMap;
use std::sync::Mutex;

use tauri::{AppHandle, Manager};

use crate::storage::Storage;

/// What has been spoken about, or needs no speaking: folder names, and
/// the names of clips in no folder.
const KNOWN: &str = "edits_clips_known";
/// The agent clips were last given to: it hears about new ones.
pub(crate) const AGENT: &str = "edits_clips_agent";
const EVERY_SECS: u64 = 20;
/// "Waits until copying has been still for a minute."
const STILL_MS: i64 = 60_000;
/// A set that could not be said yet (a cut is waiting for an answer, the
/// server was away) is brought again: after ten minutes, then twice as
/// long each time, six hours at most.
const RETRY_FIRST_MS: i64 = 10 * 60_000;
const RETRY_MOST_MS: i64 = 6 * 60 * 60_000;

#[derive(Debug, Default, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
struct Known {
    folders: Vec<String>,
    loose: Vec<String>,
}

/// One read-and-write of `KNOWN` at a time (the watcher and a drop on the
/// chat can both mark a folder).
static MARKING: Mutex<()> = Mutex::new(());

fn known(storage: &Storage) -> Option<Known> {
    serde_json::from_str(&storage.get_string_setting(KNOWN, "")).ok()
}

fn mark(storage: &Storage, change: impl FnOnce(&mut Known)) {
    let _one = MARKING.lock().unwrap_or_else(|e| e.into_inner());
    // Before the watcher's first look everything here is known anyway.
    let Some(mut k) = known(storage) else { return };
    let before = k.clone();
    change(&mut k);
    if k != before {
        storage.set_string_setting(KNOWN, &serde_json::to_string(&k).unwrap_or_default());
    }
}

fn add(list: &mut Vec<String>, name: &str) {
    if !list.iter().any(|x| x == name) {
        list.push(name.to_string());
    }
}

fn folder_of(rel: &str) -> &str {
    rel.split_once('/').map(|(f, _)| f).unwrap_or("")
}

fn everything(files: &[(String, u64)]) -> Known {
    let mut k = Known::default();
    for (rel, _) in files {
        match folder_of(rel) {
            "" => add(&mut k.loose, rel),
            f => add(&mut k.folders, f),
        }
    }
    k
}

/// Clips given on a chat: that folder is not news, and
/// that agent is the one that hears about new clips.
pub fn given(storage: &Storage, folder: &str, agent: Option<&str>) {
    let files = crate::edits::clip_sizes();
    mark(storage, |k| match folder {
        "" => files.iter().filter(|(rel, _)| folder_of(rel).is_empty()).for_each(|(rel, _)| add(&mut k.loose, rel)),
        f => add(&mut k.folders, f),
    });
    if let Some(id) = agent.filter(|id| !id.is_empty()) {
        storage.set_string_setting(AGENT, id);
    }
}

/// A job's goal names its footage: a folder it names is not news later.
pub fn asked_for(storage: &Storage, goal: &str) {
    let goal = goal.to_lowercase();
    let files = crate::edits::clip_sizes();
    mark(storage, |k| {
        for (rel, _) in &files {
            let f = folder_of(rel);
            if !f.is_empty() && goal.contains(&f.to_lowercase()) {
                add(&mut k.folders, f);
            }
        }
    });
}

/// One set of clips not spoken about yet: a folder, or the new clips in
/// no folder (`folder` empty, `names` their file names).
#[derive(Debug, Clone, PartialEq)]
struct Set {
    folder: String,
    names: Vec<String>,
    clips: usize,
    bytes: u64,
}

fn new_sets(files: &[(String, u64)], known: &Known) -> Vec<Set> {
    let mut sets: Vec<Set> = Vec::new();
    for (rel, bytes) in files {
        let folder = folder_of(rel);
        if if folder.is_empty() { known.loose.contains(rel) } else { known.folders.iter().any(|f| f == folder) } {
            continue;
        }
        let at = match sets.iter().position(|s| s.folder == folder) {
            Some(i) => i,
            None => {
                sets.push(Set { folder: folder.to_string(), names: Vec::new(), clips: 0, bytes: 0 });
                sets.len() - 1
            }
        };
        sets[at].clips += 1;
        sets[at].bytes += bytes;
        if folder.is_empty() {
            sets[at].names.push(rel.clone());
        }
    }
    sets
}

/// What the watcher holds between looks.
#[derive(Default)]
struct Watch {
    /// Each new set as last seen (clips, bytes), and since when.
    seen: HashMap<String, (usize, u64, i64)>,
    /// A set to bring again: when, and the wait after that.
    again: HashMap<String, (i64, i64)>,
}

/// The sets that have not changed for a minute and are due to be said.
fn still(watch: &mut Watch, sets: &[Set], now: i64) -> Vec<Set> {
    watch.seen.retain(|k, _| sets.iter().any(|s| &s.folder == k));
    watch.again.retain(|k, _| sets.iter().any(|s| &s.folder == k));
    let mut ready = Vec::new();
    for s in sets {
        match watch.seen.get(&s.folder) {
            Some(&(clips, bytes, since)) if clips == s.clips && bytes == s.bytes => {
                if now - since >= STILL_MS && watch.again.get(&s.folder).is_none_or(|(at, _)| now >= *at) {
                    ready.push(s.clone());
                }
            }
            _ => {
                watch.seen.insert(s.folder.clone(), (s.clips, s.bytes, now));
            }
        }
    }
    ready
}

fn later(watch: &mut Watch, set: &Set, now: i64) {
    let wait = watch.again.get(&set.folder).map(|(_, next)| *next).unwrap_or(RETRY_FIRST_MS);
    watch.again.insert(set.folder.clone(), (now + wait, (wait * 2).min(RETRY_MOST_MS)));
}

/// The agent that hears about new clips: the one clips were last given
/// to, else the one Dream makes for video loops.
pub(crate) fn pick(agents: &[(String, String)], kept: &str) -> Option<String> {
    let (name, _) = crate::dream::agent_for_kind("video");
    agents.iter().find(|(id, _)| id == kept).or_else(|| agents.iter().find(|(_, n)| n == name)).map(|(id, _)| id.clone())
}

/// Whether this agent is the one new clips go to (the Watching sheet).
pub async fn here(app: &AppHandle, id: &str) -> bool {
    if !crate::edits::connected() {
        return false;
    }
    let Ok(agents) = crate::agents::agents_list(app.clone()).await else { return false };
    let kept = app.state::<Storage>().get_string_setting(AGENT, "");
    let agents: Vec<(String, String)> = agents.into_iter().map(|a| (a.id, a.name)).collect();
    pick(&agents, &kept).is_some_and(|x| x == id)
}

pub(crate) fn agent(app: &AppHandle, storage: &Storage) -> Option<String> {
    let agents = crate::rt::block_on(crate::agents::agents_list(app.clone())).ok()?;
    let kept = storage.get_string_setting(AGENT, "");
    let listed: Vec<(String, String)> = agents.iter().map(|a| (a.id.clone(), a.name.clone())).collect();
    if let Some(id) = pick(&listed, &kept) {
        return Some(id);
    }
    // Nobody to say it yet: the same agent Dream makes for a video loop.
    let (name, brief) = crate::dream::agent_for_kind("video");
    let made = crate::rt::block_on(crate::agents::agent_create(app.clone(), name.to_string(), crate::agents::tint_for(agents.len()), brief.to_string(), true, true, false, true));
    match made {
        Ok(a) => Some(a.id),
        Err(e) => {
            println!("[clips] no agent to tell: {e}");
            None
        }
    }
}

fn tick(app: &AppHandle, watch: &mut Watch) {
    if !crate::edits::connected() || crate::edits::bringing_in() {
        return;
    }
    let storage = app.state::<Storage>();
    let Some(k) = known(&storage) else {
        // The first look: what is already here is not news.
        storage.set_string_setting(KNOWN, &serde_json::to_string(&everything(&crate::edits::clip_sizes())).unwrap_or_default());
        return;
    };
    // Recordings that landed elsewhere come into Clips by themselves
    // (recordings.rs), after the first look so they count as news; the
    // look below then sees them as new clips (live 2026-12-19: brought in
    // on the first look, a shoot was marked known and never offered).
    crate::recordings::bring_new(&storage);
    let files = crate::edits::clip_sizes();
    let now = crate::jobs::now_ms();
    let ready = still(watch, &new_sets(&files, &k), now);
    if ready.is_empty() {
        return;
    }
    let done = |set: &Set| {
        mark(&storage, |k| match set.folder.as_str() {
            "" => set.names.iter().for_each(|n| add(&mut k.loose, n)),
            f => add(&mut k.folders, f),
        })
    };
    // A plan without agents: nothing to offer, now or later.
    if crate::signin::plan_status_now().is_some_and(|p| p.agents_included == Some(false)) {
        ready.iter().for_each(done);
        return;
    }
    let Some(id) = agent(app, &storage) else {
        ready.iter().for_each(|s| later(watch, s, now));
        return;
    };
    for set in &ready {
        let Some(facts) = crate::edits::set_facts(&set.folder, &set.names) else { continue };
        let event = serde_json::json!({ "kind": "clips", "folder": facts.folder, "clips": facts.clips, "about": facts.about, "recorded": facts.recorded, "names": set.names });
        let heard = crate::rt::block_on(crate::agent_watch::post_heard(&id, event));
        let said = heard.as_ref().and_then(|v| v.get("posted")).and_then(|v| v.as_bool()) == Some(true);
        let wait = heard.as_ref().is_none_or(|v| v.get("later").and_then(|l| l.as_bool()) == Some(true));
        println!("[clips] {} new clip(s){}: {}", facts.clips, if set.folder.is_empty() { String::new() } else { format!(" in \"{}\"", set.folder) }, if said { "said" } else if wait { "not now, again later" } else { "already said" });
        if said || !wait {
            done(set);
        } else {
            later(watch, set, now);
        }
    }
}

/// From launch: a light look every few seconds (names and sizes only).
pub fn start(app: &AppHandle) {
    let app = app.clone();
    let _ = std::thread::Builder::new().name("clips-watch".into()).spawn(move || {
        let mut watch = Watch::default();
        loop {
            std::thread::sleep(std::time::Duration::from_secs(EVERY_SECS));
            // A panic in one look must not end the watching.
            if std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| tick(&app, &mut watch))).is_err() {
                println!("[clips] a look failed; carrying on");
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn files(list: &[(&str, u64)]) -> Vec<(String, u64)> {
        list.iter().map(|(r, b)| (r.to_string(), *b)).collect()
    }

    #[test]
    fn what_is_there_at_the_first_look_is_not_news() {
        let f = files(&[("Dream Video Clips/a.mov", 10), ("Dream Video Clips/sub/b.mov", 20), ("IMG_4275.mov", 5)]);
        let k = everything(&f);
        assert_eq!(k, Known { folders: vec!["Dream Video Clips".into()], loose: vec!["IMG_4275.mov".into()] });
        assert!(new_sets(&f, &k).is_empty());
    }

    #[test]
    fn a_new_folder_and_new_loose_clips_are_each_one_set() {
        let k = Known { folders: vec!["Dream Video Clips".into()], loose: vec!["IMG_4275.mov".into()] };
        let f = files(&[("Dream Video Clips/a.mov", 10), ("Dream Video Clips/new.mov", 10), ("Launch day/a.mov", 7), ("Launch day/b.mov", 8), ("IMG_4275.mov", 5), ("IMG_4300.mov", 9)]);
        assert_eq!(
            new_sets(&f, &k),
            vec![
                Set { folder: "Launch day".into(), names: vec![], clips: 2, bytes: 15 },
                Set { folder: String::new(), names: vec!["IMG_4300.mov".into()], clips: 1, bytes: 9 },
            ],
            "a clip added to a folder already spoken about is not news"
        );
    }

    #[test]
    fn it_waits_until_copying_has_been_still_for_a_minute() {
        let mut w = Watch::default();
        let set = |clips, bytes| vec![Set { folder: "Launch day".into(), names: vec![], clips, bytes }];
        assert!(still(&mut w, &set(2, 100), 0).is_empty(), "first seen");
        assert!(still(&mut w, &set(3, 900), 30_000).is_empty(), "still copying");
        assert!(still(&mut w, &set(3, 900), 60_000).is_empty(), "thirty seconds still");
        assert_eq!(still(&mut w, &set(3, 900), 90_000).len(), 1, "a minute still");
    }

    #[test]
    fn a_set_that_could_not_be_said_is_brought_again_with_a_growing_wait() {
        let mut w = Watch::default();
        let sets = vec![Set { folder: "Launch day".into(), names: vec![], clips: 2, bytes: 100 }];
        still(&mut w, &sets, 0);
        assert_eq!(still(&mut w, &sets, STILL_MS).len(), 1);
        later(&mut w, &sets[0], STILL_MS);
        assert!(still(&mut w, &sets, STILL_MS + RETRY_FIRST_MS - 1).is_empty());
        let at = STILL_MS + RETRY_FIRST_MS;
        assert_eq!(still(&mut w, &sets, at).len(), 1);
        later(&mut w, &sets[0], at);
        assert!(still(&mut w, &sets, at + RETRY_FIRST_MS).is_empty(), "the second wait is twice the first");
        assert_eq!(still(&mut w, &sets, at + 2 * RETRY_FIRST_MS).len(), 1);
        for _ in 0..12 {
            later(&mut w, &sets[0], 0);
        }
        assert_eq!(w.again["Launch day"].1, RETRY_MOST_MS);
        // Gone from the folder: forgotten.
        still(&mut w, &[], 0);
        assert!(w.seen.is_empty() && w.again.is_empty());
    }

    #[test]
    fn new_clips_go_to_the_agent_they_were_last_given_to() {
        let agents = vec![("a1".to_string(), "Reels Editor".to_string()), ("a2".to_string(), "Launch Helper".to_string())];
        assert_eq!(pick(&agents, "a2"), Some("a2".into()));
        assert_eq!(pick(&agents, ""), Some("a1".into()), "else the video agent");
        assert_eq!(pick(&agents, "gone"), Some("a1".into()), "a deleted agent is not waited for");
        assert_eq!(pick(&agents[1..], ""), None);
    }
}
