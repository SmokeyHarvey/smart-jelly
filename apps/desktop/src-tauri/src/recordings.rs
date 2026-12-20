//! Recordings the person made that are not in the Clips folder yet: a
//! phone's import, a screen recording, a download. When a loop asks for a
//! video, Jelly finds them by itself instead of waiting for clips to be
//! dropped in Clips (owner, 2026-12-19: "Smart Jelly already knows where
//! the new files are ... it automatically copies those files into Clips,
//! makes a proper folder of it, and then starts editing"; "the context
//! should be automatically figured out by Smart Jelly and not explicitly
//! needed to be told by the user").
//!
//! Code gathers: the video files changed lately in the system's own
//! Downloads, Desktop, Documents, Movies (Videos on a PC) and Pictures
//! folders, a few folders deep, grouped into shoots by folder and time.
//! The model decides: which shoot, if any, the loop is about, and what to
//! call its folder. The files are copied into Clips under that folder,
//! never moved, and the usual cut starts from there (dream.rs). Brought-in
//! files are remembered so a later pass does not bring them again. Mac and
//! Windows alike.

use crate::storage::Storage;
use serde_json::Value;
use std::path::{Path, PathBuf};

/// How far back a recording counts as recent.
const DAYS: i64 = 14;
/// How far down the folders are read.
const DEPTH: usize = 3;
/// Files recorded this close together, in one folder, are one shoot.
const SAME_SHOOT_MS: i64 = 90 * 60_000;
/// Shoots shown to the judge at most, newest first.
const MOST_SHOOTS: usize = 12;
/// Brought-in files, as "path|bytes", newest last.
const BROUGHT_KEY: &str = "recordings_brought";
const BROUGHT_MAX: usize = 400;
/// The newest recording a Dream pass has seen (the trigger).
const SEEN_KEY: &str = "recordings_seen";
/// Folders nobody records into: "Smart Jelly" is Clips and Exports, and
/// the editing apps' own folders hold cuts and exports, never a shoot
/// (live 2026-12-19: Edits' export of Jelly's own reel came back in as
/// "new clips" from Movies/Edits/Exports).
const SKIP: &[&str] = &["node_modules", "target", "Library", "Smart Jelly", "Applications", "Edits", "Exports", "Export", "Cardboard", "DaVinci Resolve", "Final Cut Pro", "iMovie Library.imovielibrary", "Premiere Pro", "CapCut", "Descript"];

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Recording {
    pub path: PathBuf,
    pub name: String,
    /// The folder as the person knows it: "Downloads", "Desktop/Shoot".
    pub folder: String,
    /// When it was recorded (the movie's own date, else the file's), ms.
    pub recorded: i64,
    /// When the file last changed: when it arrived here, ms.
    pub modified: i64,
    pub seconds: f64,
    pub bytes: u64,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Shoot {
    pub folder: String,
    pub files: Vec<Recording>,
}

/// What came into Clips.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct BroughtIn {
    /// The folder's name under Clips.
    pub folder: String,
    pub files: usize,
}

fn home() -> PathBuf {
    dirs::home_dir().unwrap_or_default()
}

/// Where recordings land, on a Mac or a PC: the system's own folders.
fn roots() -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = Vec::new();
    for r in [dirs::download_dir(), dirs::desktop_dir(), dirs::video_dir(), dirs::document_dir(), dirs::picture_dir()].into_iter().flatten() {
        if !out.contains(&r) {
            out.push(r);
        }
    }
    out
}

fn skip_dir(name: &str) -> bool {
    name.starts_with('.') || name.ends_with(".app") || SKIP.contains(&name)
}

fn modified_ms(meta: &std::fs::Metadata) -> i64 {
    meta.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_millis() as i64).unwrap_or(0)
}

fn walk(dir: &Path, depth: usize, since: i64, out: &mut Vec<PathBuf>) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().to_string();
        let Ok(meta) = e.metadata() else { continue };
        let p = e.path();
        if meta.is_dir() {
            if depth > 0 && !skip_dir(&name) {
                walk(&p, depth - 1, since, out);
            }
        } else if meta.is_file() && !name.starts_with('.') && crate::edits::is_video(&p) && modified_ms(&meta) >= since {
            out.push(p);
        }
    }
}

/// "Downloads", "Desktop/Shoot": the folder from home, else its own name.
fn folder_label(p: &Path, home: &Path) -> String {
    let parent = p.parent().unwrap_or(p);
    match parent.strip_prefix(home) {
        Ok(rel) if !rel.as_os_str().is_empty() => rel.components().map(|c| c.as_os_str().to_string_lossy().to_string()).collect::<Vec<_>>().join("/"),
        _ => parent.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default(),
    }
}

/// The video files changed since `since` under these roots, newest first.
fn recent_in(roots: &[PathBuf], home: &Path, since: i64) -> Vec<Recording> {
    let mut paths = Vec::new();
    for r in roots {
        walk(r, DEPTH, since, &mut paths);
    }
    paths.sort();
    paths.dedup();
    let mut out: Vec<Recording> = paths
        .into_iter()
        .filter_map(|p| {
            let meta = std::fs::metadata(&p).ok()?;
            let (recorded, seconds) = crate::edits::movie_facts(&p);
            let modified = modified_ms(&meta);
            Some(Recording {
                name: p.file_name()?.to_string_lossy().to_string(),
                folder: folder_label(&p, home),
                recorded: recorded.filter(|r| *r > 0).unwrap_or(modified),
                modified,
                seconds: seconds.unwrap_or(0.0),
                bytes: meta.len(),
                path: p,
            })
        })
        .collect();
    out.sort_by(|a, b| b.recorded.cmp(&a.recorded));
    out
}

fn since_now() -> i64 {
    crate::jobs::now_ms() - DAYS * 86_400_000
}

/// The recordings of the last two weeks outside Clips, newest first.
pub(crate) fn recent() -> Vec<Recording> {
    recent_in(&roots(), &home(), since_now())
}

fn key_of(r: &Recording) -> String {
    format!("{}|{}", r.path.display(), r.bytes)
}

fn brought(storage: &Storage) -> Vec<String> {
    serde_json::from_str(&storage.get_string_setting(BROUGHT_KEY, "[]")).unwrap_or_default()
}

fn mark_brought(storage: &Storage, files: &[Recording]) {
    let mut all = brought(storage);
    all.extend(files.iter().map(key_of));
    let keep = &all[all.len().saturating_sub(BROUGHT_MAX)..];
    storage.set_string_setting(BROUGHT_KEY, &serde_json::to_string(keep).unwrap_or_else(|_| "[]".into()));
}

/// The recordings not brought into Clips before.
fn unbrought(storage: &Storage, recs: Vec<Recording>) -> Vec<Recording> {
    let had = brought(storage);
    recs.into_iter().filter(|r| !had.contains(&key_of(r))).collect()
}

/// Whether recordings wait outside Clips that no cut has used.
pub(crate) fn any_new(storage: &Storage) -> bool {
    !unbrought(storage, recent()).is_empty()
}

/// A recording arrived since a pass last looked, and copying has been
/// still for a minute: the trigger for an early look at the video loops,
/// as clips dropped in Clips are (dream.rs).
pub(crate) fn changed(storage: &Storage) -> bool {
    let newest = recent().iter().map(|r| r.modified).max().unwrap_or(0);
    let seen: i64 = storage.get_string_setting(SEEN_KEY, "0").parse().unwrap_or(0);
    newest > seen && newest + 60_000 < crate::jobs::now_ms()
}

/// A pass has run: what is here now is seen.
pub(crate) fn mark_seen(storage: &Storage) {
    let newest = recent().iter().map(|r| r.modified).max().unwrap_or(0);
    storage.set_string_setting(SEEN_KEY, &newest.to_string());
}

/// Recordings grouped into shoots: one folder, recorded within an hour
/// and a half of each other. Newest shoot first. Pure.
pub(crate) fn shoots(mut recs: Vec<Recording>) -> Vec<Shoot> {
    recs.sort_by(|a, b| a.folder.cmp(&b.folder).then(a.recorded.cmp(&b.recorded)));
    let mut out: Vec<Shoot> = Vec::new();
    for r in recs {
        match out.last_mut() {
            Some(s) if s.folder == r.folder && r.recorded - s.files.last().map(|f| f.recorded).unwrap_or(0) <= SAME_SHOOT_MS => s.files.push(r),
            _ => out.push(Shoot { folder: r.folder.clone(), files: vec![r] }),
        }
    }
    out.sort_by_key(|s| std::cmp::Reverse(s.files.iter().map(|f| f.recorded).max().unwrap_or(0)));
    out.truncate(MOST_SHOOTS);
    out
}

/// "19 Dec 16:43", in the person's own clock.
fn when(ms: i64) -> String {
    chrono::DateTime::from_timestamp_millis(ms).map(|t| t.with_timezone(&chrono::Local).format("%-d %b %H:%M").to_string()).unwrap_or_default()
}

/// The shoots as the judge reads them, one numbered line each. Pure.
pub(crate) fn lines(shoots: &[Shoot]) -> String {
    shoots
        .iter()
        .enumerate()
        .map(|(i, s)| {
            let first = s.files.iter().map(|f| f.recorded).min().unwrap_or(0);
            let last = s.files.iter().map(|f| f.recorded).max().unwrap_or(0);
            let secs = s.files.iter().map(|f| f.seconds).sum::<f64>().round() as i64;
            let length = match secs {
                0 => String::new(),
                s if s < 90 => format!(", about {s} sec"),
                s => format!(", about {} min", (s + 30) / 60),
            };
            let mb = s.files.iter().map(|f| f.bytes).sum::<u64>() / 1_000_000;
            let names: Vec<&str> = s.files.iter().take(8).map(|f| f.name.as_str()).collect();
            format!(
                "{}. {}: {} file(s) recorded {}{}{}, {} MB: {}{}",
                i + 1,
                s.folder,
                s.files.len(),
                when(first),
                if last - first >= 60_000 { format!(" to {}", when(last)) } else { String::new() },
                length,
                mb,
                names.join(", "),
                if s.files.len() > 8 { ", ..." } else { "" }
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// A folder name from the model's words: plain words only, five at most.
pub(crate) fn folder_name(s: &str) -> String {
    let cleaned: String = s.chars().map(|c| if c.is_alphanumeric() || c == ' ' || c == '-' || c == '.' { c } else { ' ' }).collect();
    let name: String = cleaned.split_whitespace().take(5).collect::<Vec<_>>().join(" ").chars().take(40).collect();
    if name.trim().is_empty() {
        "Recordings".into()
    } else {
        name.trim().to_string()
    }
}

fn unique_folder(root: &Path, name: &str) -> PathBuf {
    let mut p = root.join(name);
    let mut n = 2;
    while p.exists() {
        p = root.join(format!("{name} {n}"));
        n += 1;
    }
    p
}

/// Copies a shoot's files into a new folder under `root` (Clips). Copied,
/// never moved: the person's own files stay where they were.
pub(crate) fn copy_in(root: &Path, shoot: &Shoot, name: &str) -> Result<BroughtIn, String> {
    let dir = unique_folder(root, name);
    std::fs::create_dir_all(&dir).map_err(|e| format!("could not make the folder: {e}"))?;
    let mut files = 0;
    for f in &shoot.files {
        let to = dir.join(&f.name);
        if to.exists() {
            continue;
        }
        std::fs::copy(&f.path, &to).map_err(|e| format!("could not copy {}: {e}", f.name))?;
        files += 1;
    }
    Ok(BroughtIn { folder: dir.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| name.to_string()), files })
}

const PICK_SYSTEM: &str = "A person's open loop asks for a video. Below are the clips already in their Clips folder, by folder, and sets of recordings found elsewhere on their computer. Say which one set, if any, the loop is about: the clips of this video, not of another. Answer JSON only: {\"pick\": \"C2\" or \"R1\" as numbered below, or \"none\", \"folder\": \"two to four plain words naming the video, for its folder, like Open Smart Jelly demo\", \"why\": \"one short line\"}. Names, folder names and times are the evidence: files recorded together around when the loop came up, or named like what it asks for, are its recordings; a screen recording of a few seconds, or clips about something else, are not. Pick none when nothing fits; never guess.";

/// A folder in Clips with clips not cut yet ("" is the loose clips at the
/// top of Clips).
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ClipsFolder {
    pub folder: String,
    pub names: Vec<String>,
}

/// Folders in Clips a loop was given: those clips are that video's.
const USED_FOLDERS_KEY: &str = "dream_clips_used_folders";

pub(crate) fn used_folders(storage: &Storage) -> Vec<String> {
    serde_json::from_str(&storage.get_string_setting(USED_FOLDERS_KEY, "[]")).unwrap_or_default()
}

pub(crate) fn mark_folder_used(storage: &Storage, folder: &str) {
    if folder.is_empty() {
        return;
    }
    let mut all = used_folders(storage);
    if !all.iter().any(|f| f == folder) {
        all.push(folder.to_string());
        let keep = &all[all.len().saturating_sub(200)..];
        storage.set_string_setting(USED_FOLDERS_KEY, &serde_json::to_string(keep).unwrap_or_else(|_| "[]".into()));
    }
}

/// The folders in Clips not given to a loop yet, and the loose clips at
/// the top newer than the last cut, from the Clips listing (path from
/// Clips, modified ms). Pure.
pub(crate) fn uncut_folders(files: &[(String, i64)], used: i64, used_folders: &[String]) -> Vec<ClipsFolder> {
    let mut out: Vec<ClipsFolder> = Vec::new();
    for (rel, _) in files.iter().filter(|(rel, at)| if rel.contains('/') { !used_folders.iter().any(|f| rel.starts_with(&format!("{f}/"))) } else { *at > used }) {
        let (folder, name) = rel.rsplit_once('/').map(|(f, n)| (f.to_string(), n.to_string())).unwrap_or_else(|| (String::new(), rel.clone()));
        match out.iter_mut().find(|c| c.folder == folder) {
            Some(c) => c.names.push(name),
            None => out.push(ClipsFolder { folder, names: vec![name] }),
        }
    }
    out
}

/// The folders as the judge reads them: "C1. ...". Pure.
pub(crate) fn clips_lines(folders: &[ClipsFolder], facts: &dyn Fn(&ClipsFolder) -> String) -> String {
    folders
        .iter()
        .enumerate()
        .map(|(i, c)| {
            let names: Vec<&str> = c.names.iter().take(8).map(|n| n.as_str()).collect();
            let what = if c.folder.is_empty() { "loose clips at the top of Clips".to_string() } else { format!("Clips folder \"{}\"", c.folder) };
            format!("C{}. {what}: {} clip(s){}: {}{}", i + 1, c.names.len(), facts(c), names.join(", "), if c.names.len() > 8 { ", ..." } else { "" })
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// The judge's pick: a Clips folder, a shoot outside, or nothing.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Pick {
    Clips(usize),
    Shoot(usize, String),
    None,
}

/// Reads the judge's answer against the numbered lists. Pure.
pub(crate) fn pick_read(raw: &str, clips: usize, shoots: usize) -> Pick {
    let Some((a, b)) = raw.find('{').zip(raw.rfind('}')) else { return Pick::None };
    let Ok(v) = serde_json::from_str::<Value>(&raw[a..=b]) else { return Pick::None };
    let pick = v.get("pick").and_then(|p| p.as_str()).unwrap_or("").trim().to_uppercase();
    let n = |s: &str| s.trim().parse::<usize>().ok().filter(|n| *n > 0);
    if let Some(i) = pick.strip_prefix('C').and_then(n).filter(|i| *i <= clips) {
        return Pick::Clips(i - 1);
    }
    if let Some(i) = pick.strip_prefix('R').and_then(n).filter(|i| *i <= shoots) {
        return Pick::Shoot(i - 1, folder_name(v.get("folder").and_then(|f| f.as_str()).unwrap_or("")));
    }
    Pick::None
}

/// The one set of clips a video loop is about: a folder already in Clips
/// (its clips not cut yet), or a shoot found elsewhere on this computer,
/// copied into Clips under a folder of its own. The model picks from the
/// facts; code never does. None when nothing fits: the loop waits rather
/// than being cut from clips about something else (owner, 2026-12-19:
/// "jelly agent is trying to use any new clips irrelevant to the to-do").
/// Blocking: a copy of a few hundred megabytes takes seconds.
pub(crate) fn pick_for_loop(storage: &Storage, loop_text: &str, loop_at: i64, used: i64) -> Option<BroughtIn> {
    let _one = BRINGING.lock().unwrap_or_else(|e| e.into_inner());
    let folders = uncut_folders(&crate::edits::clip_files(), used, &used_folders(storage));
    let shoots = shoots(unbrought(storage, recent()));
    if folders.is_empty() && shoots.is_empty() {
        return None;
    }
    let facts = |c: &ClipsFolder| crate::edits::set_facts(&c.folder, &c.names).map(|f| format!("{}, recorded {}", f.about.trim_start_matches(", "), f.recorded).replace(", recorded", if f.about.is_empty() { " recorded" } else { ", recorded" })).unwrap_or_default();
    let mut lists = Vec::new();
    if !folders.is_empty() {
        lists.push(format!("IN CLIPS, NOT CUT YET:\n{}", clips_lines(&folders, &facts)));
    }
    if !shoots.is_empty() {
        lists.push(format!("FOUND ELSEWHERE ON THIS COMPUTER, NOT IN CLIPS:\n{}", lines(&shoots).lines().map(|l| format!("R{l}")).collect::<Vec<_>>().join("\n")));
    }
    let prompt = format!("THE LOOP (came up {}): {}\n\nNOW: {}\n\n{}", when(loop_at), loop_text.trim(), when(crate::jobs::now_ms()), lists.join("\n\n"));
    let raw = match crate::openai::generate_json(PICK_SYSTEM, &prompt, "dream_judge") {
        Ok(raw) => raw,
        Err(e) => {
            println!("[recordings] the clips could not be judged: {}", e.0);
            return None;
        }
    };
    let short: String = loop_text.trim().chars().take(60).collect();
    match pick_read(&raw, folders.len(), shoots.len()) {
        Pick::Clips(i) => {
            let c = &folders[i];
            mark_folder_used(storage, &c.folder);
            println!("[recordings] Clips/{} is for \"{short}\"", if c.folder.is_empty() { "(loose clips)" } else { &c.folder });
            Some(BroughtIn { folder: c.folder.clone(), files: c.names.len() })
        }
        Pick::Shoot(i, name) => {
            let shoot = &shoots[i];
            match copy_in(&crate::edits::clips_dir(), shoot, &name) {
                Ok(b) => {
                    mark_brought(storage, &shoot.files);
                    mark_folder_used(storage, &b.folder);
                    // The folder is this loop's, not news for the clips watcher.
                    crate::clips_watch::given(storage, &b.folder, None);
                    println!("[recordings] {} file(s) from {} copied into Clips/{} for \"{short}\"", b.files, shoot.folder, b.folder);
                    Some(b)
                }
                Err(e) => {
                    println!("[recordings] {e}");
                    None
                }
            }
        }
        Pick::None => {
            println!("[recordings] nothing in Clips or on this computer is for \"{short}\"");
            None
        }
    }
}

/// Copying is done by one caller at a time: the clips watcher brings new
/// shoots in on its own, and a Dream pass brings a loop's in, never both.
static BRINGING: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Files larger than this are left where they are (a downloaded film is
/// not a shoot).
const FILE_MAX: u64 = 3_000_000_000;
/// Copying of a shoot has stopped for this long before it is brought in.
const STILL_MS: i64 = 60_000;

/// "Downloads 19 Dec 16:43": the folder a shoot gets in Clips when no loop
/// named it, so the person sees where it came from and when.
fn shoot_folder(s: &Shoot) -> String {
    let first = s.files.iter().map(|f| f.recorded).min().unwrap_or(0);
    folder_name(&format!("{} {}", s.folder.rsplit('/').next().unwrap_or(&s.folder), when(first).replace(':', ".")))
}

/// New shoots outside Clips, settled for a minute, copied into Clips by
/// themselves, each in a folder of its own: from there they are new clips
/// like any dropped in Clips (clips_watch.rs offers a cut, or cuts when
/// New clips arrive is on). Proactive, as the owner asked (2026-12-19:
/// "it should understand that there have been some file edits and they
/// might be relevant, and check if they are relevant, or ask"). Returns
/// what came in.
pub(crate) fn bring_new(storage: &Storage) -> Vec<BroughtIn> {
    bring_new_in(storage, &roots(), &home(), &crate::edits::clips_dir(), crate::jobs::now_ms())
}

/// The clips already in Clips, as (name, bytes): a file the other app on
/// this computer, or the person, already put there is not copied again.
fn already_in(clips: &Path) -> Vec<(String, u64)> {
    let mut paths = Vec::new();
    walk(clips, 4, 0, &mut paths);
    paths.into_iter().filter_map(|p| Some((p.file_name()?.to_string_lossy().to_string(), std::fs::metadata(&p).ok()?.len()))).collect()
}

/// Set once the watcher has had its first look.
const LOOKED_KEY: &str = "recordings_looked";

fn bring_new_in(storage: &Storage, roots: &[PathBuf], home: &Path, clips: &Path, now: i64) -> Vec<BroughtIn> {
    let _one = BRINGING.lock().unwrap_or_else(|e| e.into_inner());
    let found = recent_in(roots, home, now - DAYS * 86_400_000);
    // The first look: what is already here is not news, as the clips
    // watcher has it. Only what arrives from now on is brought in.
    if storage.get_string_setting(LOOKED_KEY, "").is_empty() {
        mark_brought(storage, &found);
        storage.set_string_setting(LOOKED_KEY, &now.to_string());
        return Vec::new();
    }
    let have = already_in(clips);
    let (there, recs): (Vec<Recording>, Vec<Recording>) = unbrought(storage, found).into_iter().filter(|r| r.bytes <= FILE_MAX).partition(|r| have.contains(&(r.name.clone(), r.bytes)));
    if !there.is_empty() {
        mark_brought(storage, &there);
    }
    let mut out = Vec::new();
    for shoot in shoots(recs) {
        let newest = shoot.files.iter().map(|f| f.modified).max().unwrap_or(0);
        if newest + STILL_MS > now {
            continue;
        }
        match copy_in(clips, &shoot, &shoot_folder(&shoot)) {
            Ok(b) => {
                mark_brought(storage, &shoot.files);
                println!("[recordings] {} file(s) from {} copied into Clips/{}", b.files, shoot.folder, b.folder);
                out.push(b);
            }
            Err(e) => println!("[recordings] {e}"),
        }
    }
    out
}

/// The recordings as the Dream judge reads them beside the Clips folder:
/// empty, or the shoots found, so a video loop is taken on while Clips
/// is still empty.
pub(crate) fn line(storage: &Storage) -> String {
    let shoots = shoots(unbrought(storage, recent()));
    if shoots.is_empty() {
        return String::new();
    }
    format!("Recordings found on this computer, not in Clips yet (Jelly copies the right ones into Clips when it takes a video loop on): {}", lines(&shoots).replace('\n', "; "))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rec(folder: &str, name: &str, recorded: i64, secs: f64) -> Recording {
        Recording { path: PathBuf::from(format!("/h/{folder}/{name}")), name: name.into(), folder: folder.into(), recorded, modified: recorded, seconds: secs, bytes: 50_000_000 }
    }

    #[test]
    fn recordings_close_together_in_one_folder_are_one_shoot_newest_first() {
        let h = 3_600_000;
        let t0 = 1_797_000_000_000;
        let recs = vec![
            rec("Downloads", "IMG_1209.mov", t0 + 2 * h, 120.0),
            rec("Downloads", "Demo.mp4", t0 + 2 * h + 600_000, 300.0),
            rec("Downloads", "old.mp4", t0 - 24 * h, 10.0),
            rec("Desktop", "screen.mov", t0 + 2 * h + 60_000, 30.0),
        ];
        let s = shoots(recs);
        assert_eq!(s.iter().map(|s| (s.folder.as_str(), s.files.len())).collect::<Vec<_>>(), vec![("Downloads", 2), ("Desktop", 1), ("Downloads", 1)]);
        let text = lines(&s);
        assert!(text.starts_with("1. Downloads: 2 file(s) recorded ") && text.contains(", about 7 min, 100 MB: IMG_1209.mov, Demo.mp4") && text.contains("\n2. Desktop: 1 file(s)") && text.contains("\n3. Downloads: 1 file(s)"), "{text}");
    }

    #[test]
    fn the_judges_pick_is_read_against_both_lists_and_its_folder_name_is_plain() {
        assert_eq!(pick_read("{\"pick\": \"C2\", \"folder\": \"x\"}", 3, 1), Pick::Clips(1));
        assert_eq!(pick_read("Sure: {\"pick\": \"r1\", \"folder\": \"Open Smart Jelly: demo / v2!\"} ok", 0, 2), Pick::Shoot(0, "Open Smart Jelly demo v2".into()));
        assert_eq!(pick_read("{\"pick\": \"R1\", \"folder\": \"\"}", 0, 1), Pick::Shoot(0, "Recordings".into()));
        assert_eq!(pick_read("{\"pick\": \"none\", \"folder\": \"Demo\"}", 3, 3), Pick::None);
        assert_eq!(pick_read("{\"pick\": \"C4\"}", 3, 3), Pick::None, "past the end");
        assert_eq!(pick_read("{\"pick\": \"R0\"}", 3, 3), Pick::None);
        assert_eq!(pick_read("no json", 3, 3), Pick::None);
        assert_eq!(folder_name("  a  very  long  folder  name  with  many  words "), "a very long folder name");
    }

    #[test]
    fn only_folders_with_clips_newer_than_the_last_cut_are_offered_to_the_judge() {
        let files = vec![
            ("Downloads 19 Dec 16.43/IMG_1209.mov".to_string(), 200),
            ("Downloads 19 Dec 16.43/Demo.mp4".to_string(), 210),
            ("Screenshots 19 Dec 18.44/Screen Recording.mov".to_string(), 300),
            ("loose.mov".to_string(), 250),
            ("Old shoot/a.mov".to_string(), 50),
        ];
        let f = uncut_folders(&files, 100, &[]);
        assert_eq!(f.iter().map(|c| (c.folder.as_str(), c.names.len())).collect::<Vec<_>>(), vec![("Downloads 19 Dec 16.43", 2), ("Screenshots 19 Dec 18.44", 1), ("", 1), ("Old shoot", 1)]);
        // A folder a loop was given is that video's; the loose clips go by time.
        let f = uncut_folders(&files, 100, &["Downloads 19 Dec 16.43".to_string(), "Old shoot".to_string()]);
        assert_eq!(f.iter().map(|c| c.folder.as_str()).collect::<Vec<_>>(), vec!["Screenshots 19 Dec 18.44", ""]);
        let s = Storage::in_memory_for_tests();
        mark_folder_used(&s, "Downloads 19 Dec 16.43");
        mark_folder_used(&s, "Downloads 19 Dec 16.43");
        mark_folder_used(&s, "");
        assert_eq!(used_folders(&s), vec!["Downloads 19 Dec 16.43".to_string()]);
        let f = uncut_folders(&files, 100, &[]);
        let text = clips_lines(&f, &|_| String::new());
        assert!(text.starts_with("C1. Clips folder \"Downloads 19 Dec 16.43\": 2 clip(s): IMG_1209.mov, Demo.mp4\nC2. Clips folder \"Screenshots 19 Dec 18.44\": 1 clip(s): Screen Recording.mov\nC3. loose clips at the top of Clips: 1 clip(s): loose.mov"), "{text}");
    }

    #[test]
    fn a_settled_shoot_outside_clips_is_brought_in_by_itself_once() {
        let tmp = std::env::temp_dir().join(format!("sj-recordings-new-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let from = tmp.join("Downloads");
        let clips = tmp.join("Clips");
        std::fs::create_dir_all(&from).unwrap();
        std::fs::create_dir_all(&clips).unwrap();
        let s = Storage::in_memory_for_tests();
        let now = crate::jobs::now_ms();
        // The first look: what was already there is not news, ever.
        std::fs::write(from.join("old.mp4"), b"oooo").unwrap();
        assert!(bring_new_in(&s, &[from.clone()], &tmp, &clips, now - 10 * STILL_MS).is_empty());
        std::fs::remove_file(from.join("old.mp4")).unwrap();
        std::fs::write(from.join("IMG_1.mov"), b"aaaa").unwrap();
        std::fs::write(from.join("IMG_2.mov"), b"bbbb").unwrap();
        // Still being copied (changed within the minute): not yet.
        assert!(bring_new_in(&s, &[from.clone()], &tmp, &clips, now).is_empty());
        // Settled: in, under a folder that says where and when.
        let got = bring_new_in(&s, &[from.clone()], &tmp, &clips, now + 2 * STILL_MS);
        assert_eq!(got.len(), 1, "{got:?}");
        assert!(got[0].folder.starts_with("Downloads ") && got[0].files == 2, "{got:?}");
        assert!(clips.join(&got[0].folder).join("IMG_1.mov").exists());
        // Once: the next look brings nothing.
        assert!(bring_new_in(&s, &[from.clone()], &tmp, &clips, now + 3 * STILL_MS).is_empty());
        // A file already in Clips, by name and size (the other app on this
        // computer copied it), is not copied again.
        std::fs::write(from.join("IMG_3.mov"), b"cccc").unwrap();
        std::fs::create_dir_all(clips.join("Theirs")).unwrap();
        std::fs::write(clips.join("Theirs").join("IMG_3.mov"), b"cccc").unwrap();
        assert!(bring_new_in(&s, &[from.clone()], &tmp, &clips, now + 4 * STILL_MS).is_empty());
        assert!(!clips.join("Downloads").exists() && std::fs::read_dir(&clips).unwrap().count() == 2, "no third folder");
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn files_are_copied_into_a_new_folder_under_clips_and_remembered() {
        let tmp = std::env::temp_dir().join(format!("sj-recordings-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let from = tmp.join("Downloads");
        let clips = tmp.join("Clips");
        std::fs::create_dir_all(&from).unwrap();
        std::fs::create_dir_all(clips.join("Demo")).unwrap();
        std::fs::write(from.join("a.mp4"), b"aaaa").unwrap();
        std::fs::write(from.join("b.MOV"), b"bbbbbb").unwrap();
        std::fs::write(from.join("notes.txt"), b"not a clip").unwrap();
        // An editing app's own folders are not a shoot.
        std::fs::create_dir_all(tmp.join("Movies").join("Edits").join("Exports")).unwrap();
        std::fs::write(tmp.join("Movies").join("Edits").join("Exports").join("Reel.mp4"), b"rrrr").unwrap();
        std::fs::create_dir_all(from.join("Exports")).unwrap();
        std::fs::write(from.join("Exports").join("cut.mp4"), b"cccc").unwrap();
        assert!(recent_in(&[tmp.join("Movies")], &tmp, 0).is_empty(), "Edits' exports are not recordings");
        // Found, with the folder as the person knows it.
        let found = recent_in(&[from.clone()], &tmp, 0);
        assert_eq!(found.iter().map(|r| r.name.as_str()).collect::<std::collections::BTreeSet<_>>(), ["a.mp4", "b.MOV"].into_iter().collect());
        assert!(found.iter().all(|r| r.folder == "Downloads"), "{found:?}");
        // Copied into a folder that does not clash with "Demo", the originals untouched.
        let shoot = Shoot { folder: "Downloads".into(), files: found.clone() };
        let b = copy_in(&clips, &shoot, "Demo").unwrap();
        assert_eq!((b.folder.as_str(), b.files), ("Demo 2", 2));
        assert_eq!(std::fs::read(clips.join("Demo 2").join("a.mp4")).unwrap(), b"aaaa");
        assert!(from.join("a.mp4").exists() && from.join("b.MOV").exists());
        // Remembered: the same files are not brought again.
        let s = Storage::in_memory_for_tests();
        mark_brought(&s, &shoot.files);
        assert!(unbrought(&s, found).is_empty());
        let _ = std::fs::remove_dir_all(&tmp);
    }
}
