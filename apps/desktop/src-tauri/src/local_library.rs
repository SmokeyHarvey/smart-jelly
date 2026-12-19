//! An agent's Library on this computer, for the build with no account
//! (owner, 2026-12-11: "The open app should not lack with anything"): the
//! files it saved or made (spreadsheets, pictures, files its coding jobs
//! changed) and pictures carried from a Smart Jelly account, each where it
//! lies on this computer, newest first. The hosted Library keeps files
//! sealed on the server (agents.rs); here nothing leaves the computer, and
//! the hosted Library's commands answer from this list instead.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Manager};

use crate::agents::LibraryItem;
use crate::storage::Storage;

/// Files one agent's Library lists; the oldest go first.
const KEEP: usize = 300;
/// Pictures and files larger than this are listed but not opened as data.
const BYTES_MAX: u64 = 15 * 1024 * 1024;

/// What made a file, as the Library tells it.
pub(crate) const SHEET: &str = "sheet";
pub(crate) const AI: &str = "ai";
pub(crate) const CODE: &str = "code";
pub(crate) const ADDED: &str = "added";

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub(crate) struct Kept {
    pub id: String,
    pub name: String,
    pub path: String,
    #[serde(default)]
    pub mime: String,
    #[serde(default)]
    pub bytes: i64,
    pub at: String,
    #[serde(default)]
    pub source: String,
    #[serde(default)]
    pub purpose: String,
    #[serde(default)]
    pub prompt: Option<String>,
    /// The account's Library item this copy was opened from.
    #[serde(default)]
    pub carried: Option<String>,
    /// "link" or "text" for what the person added for it to paste or fill
    /// in, as the main app's Library has; empty for a file.
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub text: Option<String>,
    #[serde(default)]
    pub url: Option<String>,
}

impl Kept {
    fn is_file(&self) -> bool {
        self.kind.is_empty() || self.kind == "file"
    }
}

/// The most of one text the agent's run reads.
const TEXT_MAX: usize = 4_000;
/// The most of the Library a run reads at its start.
const PROMPT_MAX: usize = 8_000;
/// The most of a text file one look_at reads.
const READ_MAX: usize = 40_000;

fn key(agent_id: &str) -> String {
    format!("agent_files_{agent_id}")
}

fn hidden_key(agent_id: &str) -> String {
    format!("agent_files_hidden_{agent_id}")
}

pub(crate) fn kept(storage: &Storage, agent_id: &str) -> Vec<Kept> {
    serde_json::from_str(&storage.get_string_setting(&key(agent_id), "[]")).unwrap_or_default()
}

fn save(storage: &Storage, agent_id: &str, all: &[Kept]) {
    let keep = &all[all.len().saturating_sub(KEEP)..];
    storage.set_string_setting(&key(agent_id), &serde_json::to_string(keep).unwrap_or_else(|_| "[]".into()));
}

fn hidden(storage: &Storage, agent_id: &str) -> Vec<String> {
    serde_json::from_str(&storage.get_string_setting(&hidden_key(agent_id), "[]")).unwrap_or_default()
}

pub(crate) fn mime_for(path: &Path) -> &'static str {
    match path.extension().and_then(|e| e.to_str()).map(|e| e.to_ascii_lowercase()).as_deref() {
        Some("png") => "image/png",
        Some("jpg") | Some("jpeg") => "image/jpeg",
        Some("gif") => "image/gif",
        Some("webp") => "image/webp",
        Some("svg") => "image/svg+xml",
        Some("pdf") => "application/pdf",
        Some("csv") => "text/csv",
        Some("txt") | Some("md") => "text/plain",
        Some("html") | Some("htm") => "text/html",
        Some("json") => "application/json",
        _ => "application/octet-stream",
    }
}

/// A file already on this computer, into the agent's Library. The same
/// file again moves to the top. None when there is no such file.
pub(crate) fn record(storage: &Storage, agent_id: &str, path: &Path, source: &str, purpose: &str, prompt: Option<&str>) -> Option<Kept> {
    let meta = std::fs::metadata(path).ok().filter(|m| m.is_file())?;
    let path_s = path.display().to_string();
    let mut all = kept(storage, agent_id);
    let old = all.iter().position(|k| k.path == path_s).map(|i| all.remove(i));
    let item = Kept {
        id: old.as_ref().map(|o| o.id.clone()).unwrap_or_else(|| format!("l-{}", uuid::Uuid::new_v4().simple())),
        name: path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "file".into()),
        path: path_s,
        mime: mime_for(path).to_string(),
        bytes: meta.len() as i64,
        at: chrono::Utc::now().to_rfc3339(),
        source: source.to_string(),
        purpose: purpose.chars().take(120).collect(),
        prompt: prompt.map(|p| p.chars().take(400).collect()),
        carried: old.and_then(|o| o.carried),
        kind: String::new(),
        text: None,
        url: None,
    };
    all.push(item.clone());
    save(storage, agent_id, &all);
    Some(item)
}

/// A link or a text the person added for the agent to paste or fill in
/// (the Library's "A link" and "Some text"), kept on this computer.
pub(crate) fn keep_text(storage: &Storage, agent_id: &str, kind: &str, name: &str, value: &str) -> Result<Kept, String> {
    let value = value.trim();
    if value.is_empty() {
        return Err("Nothing to add.".into());
    }
    if kind != "link" && kind != "text" {
        return Err("Only a link or a text can be added here.".into());
    }
    let name = name.trim();
    let name: String = if name.is_empty() {
        if kind == "link" { value.split_once("://").map_or(value, |(_, rest)| rest).chars().take(60).collect() } else { value.chars().take(40).collect() }
    } else {
        name.chars().take(80).collect()
    };
    let item = Kept {
        id: format!("l-{}", uuid::Uuid::new_v4().simple()),
        name,
        path: String::new(),
        mime: String::new(),
        bytes: 0,
        at: chrono::Utc::now().to_rfc3339(),
        source: ADDED.into(),
        purpose: String::new(),
        prompt: None,
        carried: None,
        kind: kind.into(),
        text: (kind == "text").then(|| value.chars().take(TEXT_MAX).collect()),
        url: (kind == "link").then(|| value.to_string()),
    };
    let mut all = kept(storage, agent_id);
    all.push(item.clone());
    save(storage, agent_id, &all);
    Ok(item)
}

/// What the person put in the agent's Library for it to use, for a run's
/// start: their texts and links whole, and the newest files by name and
/// place. Empty when there is nothing.
pub(crate) fn for_prompt(storage: &Storage, agent_id: &str) -> String {
    let mut lines: Vec<String> = Vec::new();
    let mut files = 0;
    let mut size = 0;
    for k in kept(storage, agent_id).iter().rev() {
        let line = match k.kind.as_str() {
            "text" => format!("- Text \"{}\": {}", k.name, k.text.as_deref().unwrap_or("").trim()),
            "link" => format!("- Link \"{}\": {}", k.name, k.url.as_deref().unwrap_or("").trim()),
            _ if files < 20 && Path::new(&k.path).is_file() => {
                files += 1;
                format!("- File \"{}\" at {}", k.name, k.path)
            }
            _ => continue,
        };
        if size + line.len() > PROMPT_MAX {
            break;
        }
        size += line.len();
        lines.push(line);
    }
    if lines.is_empty() {
        return String::new();
    }
    format!("YOUR LIBRARY (what you were given or made for this person: texts to fill in, links to paste, files; look_at opens a file by its name: a picture to see, a text file such as a skill or notes to read):\n{}", lines.join("\n"))
}

/// Files brought over from Smart Jelly (bring_over.rs puts them in the
/// data folder's agent-library/<agent id>/) are listed in that agent's
/// Library, once each.
pub(crate) fn adopt_carried(storage: &Storage) {
    let root = crate::accounts::data_dir().join("agent-library");
    let Ok(agents) = std::fs::read_dir(&root) else { return };
    for agent in agents.flatten() {
        let agent_id = agent.file_name().to_string_lossy().into_owned();
        let have: Vec<String> = kept(storage, &agent_id).into_iter().map(|k| k.path).collect();
        for f in std::fs::read_dir(agent.path()).into_iter().flatten().flatten() {
            let path = f.path();
            if path.is_file() && !have.contains(&path.display().to_string()) {
                record(storage, &agent_id, &path, "added", "From Smart Jelly", None);
            }
        }
    }
}

/// Bytes the agent made, saved as a file in Downloads › Smart Jelly (where
/// its spreadsheets go) and recorded.
pub(crate) fn keep_bytes(storage: &Storage, agent_id: &str, name: &str, bytes: &[u8], source: &str, purpose: &str, prompt: Option<&str>) -> Result<Kept, String> {
    if bytes.is_empty() {
        return Err("The file was empty.".into());
    }
    let path = save_file(name, bytes)?;
    record(storage, agent_id, &path, source, purpose, prompt).ok_or_else(|| "The file could not be kept.".to_string())
}

#[cfg(test)]
thread_local! {
    static TEST_DIR: std::cell::RefCell<Option<PathBuf>> = const { std::cell::RefCell::new(None) };
}

/// Tests save into their own folder, never the person's Downloads.
#[cfg(test)]
pub(crate) fn test_dir(dir: Option<PathBuf>) {
    TEST_DIR.with(|d| *d.borrow_mut() = dir);
}

fn save_file(name: &str, bytes: &[u8]) -> Result<PathBuf, String> {
    #[cfg(test)]
    {
        let dir = TEST_DIR.with(|d| d.borrow().clone()).expect("a test saves into its own folder");
        let clean = crate::agents::clean_file_name(name);
        let (stem, ext) = match clean.rsplit_once('.') {
            Some((s, e)) if !s.is_empty() => (s.to_string(), format!(".{e}")),
            _ => (clean.clone(), String::new()),
        };
        let mut path = dir.join(&clean);
        let mut n = 2;
        while path.exists() {
            path = dir.join(format!("{stem} {n}{ext}"));
            n += 1;
        }
        std::fs::write(&path, bytes).map_err(|e| e.to_string())?;
        Ok(path)
    }
    #[cfg(not(test))]
    crate::agents::save_to_downloads(name, bytes)
}

/// The Library tab and the agent's chat look again.
pub(crate) fn changed(app: &AppHandle, agent_id: &str) {
    let _ = app.emit("agent-library-changed", agent_id);
}

fn item_of(k: &Kept) -> LibraryItem {
    let file = k.is_file();
    LibraryItem {
        id: k.id.clone(),
        kind: if file { "file".into() } else { k.kind.clone() },
        name: k.name.clone(),
        mime: file.then(|| k.mime.clone()),
        bytes: file.then_some(k.bytes),
        text: k.text.clone(),
        url: k.url.clone(),
        at: k.at.clone(),
        about: Some(serde_json::json!({ "source": k.source, "purpose": k.purpose, "prompt": k.prompt, "path": k.path })),
    }
}

/// Pictures an account's agent kept, carried with the account's data: the
/// chat's image cards whose file this computer already opened once.
fn carried(storage: &Storage, agent_id: &str, cache: &Path, kept: &[Kept]) -> Vec<LibraryItem> {
    let hidden = hidden(storage, agent_id);
    let mut out: Vec<LibraryItem> = Vec::new();
    for t in crate::agents::kept_turns(storage, agent_id) {
        let Some(card) = t.card.as_ref().filter(|c| c.get("kind").and_then(|k| k.as_str()) == Some("image")) else { continue };
        let s = |k: &str| card.get(k).and_then(|v| v.as_str()).unwrap_or("").to_string();
        let item = s("item_id");
        if item.is_empty() || !item.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') || hidden.contains(&item) || out.iter().any(|o| o.id == item) {
            continue;
        }
        // Opened here already: its copy is listed instead.
        if kept.iter().any(|k| k.carried.as_deref() == Some(item.as_str())) || !cache.join(&item).is_file() {
            continue;
        }
        let mime = std::fs::read_to_string(cache.join(format!("{item}.mime"))).unwrap_or_else(|_| s("mime"));
        let about = serde_json::json!({ "source": s("source"), "purpose": s("purpose"), "prompt": card.get("prompt"), "credit": card.get("credit"), "licence": card.get("licence"), "page": card.get("page"), "source_url": card.get("source_url") });
        out.push(LibraryItem { id: item, kind: "file".into(), name: s("name"), mime: Some(mime), bytes: card.get("bytes").and_then(|b| b.as_i64()), text: None, url: None, at: t.at.clone(), about: Some(about) });
    }
    out
}

fn when(at: &str) -> i64 {
    chrono::DateTime::parse_from_rfc3339(at).map(|d| d.timestamp_millis()).unwrap_or(0)
}

/// Everything in the agent's Library still on this computer, newest first.
pub(crate) fn items(storage: &Storage, agent_id: &str) -> Vec<LibraryItem> {
    items_with(storage, agent_id, &crate::agents::library_cache())
}

fn items_with(storage: &Storage, agent_id: &str, cache: &Path) -> Vec<LibraryItem> {
    let all = kept(storage, agent_id);
    let mut out: Vec<LibraryItem> = all.iter().filter(|k| !k.is_file() || Path::new(&k.path).is_file()).map(item_of).collect();
    out.extend(carried(storage, agent_id, cache, &all));
    out.sort_by_key(|i| std::cmp::Reverse(when(&i.at)));
    out
}

/// One of the agent's own files, by its Library id.
pub(crate) fn find(storage: &Storage, agent_id: &str, item: &str) -> Option<Kept> {
    kept(storage, agent_id).into_iter().find(|k| k.id == item)
}

/// One part of a text file in the Library, for the agent to read: a
/// SKILL.md, notes, a list (owner, 2026-12-14: "why it cannot read a
/// skill.md file?"). `from` is the character to start at; a long file
/// comes in parts and says where the next one starts. Err when the file
/// is not text.
pub(crate) fn read_text(path: &Path, from: usize) -> Result<String, String> {
    let meta = std::fs::metadata(path).map_err(|_| "That file is not on this computer any more.".to_string())?;
    if meta.len() > BYTES_MAX {
        return Err("That file is too large to read here. Ask the person for the part you need.".into());
    }
    let bytes = std::fs::read(path).map_err(|_| "That file could not be opened.".to_string())?;
    // The phone's reader (phone.rs): text, Word, PDF and Excel files alike.
    // Pictures are looked at by local_images.rs before this; an SVG is text.
    let mime = mime_for(path);
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let text = crate::phone::read_given(&name, if mime.starts_with("image/") { "text/plain" } else { mime }, &bytes)?;
    let total = text.chars().count();
    let part: String = text.chars().skip(from).take(READ_MAX).collect();
    let end = from + part.chars().count();
    if end < total {
        return Ok(format!("{part}\n\n[This is characters {from} to {end} of {total}. Call look_at with this name and from: {end} for the next part.]"));
    }
    Ok(part)
}

/// The file by its name, newest first, for the agent to look at. A name
/// the agent wrote a little differently still finds it: quotes swapped
/// (a given line writes " as '), or the " 2" a second copy got.
pub(crate) fn by_name(storage: &Storage, agent_id: &str, name: &str) -> Option<Kept> {
    let name = name.trim();
    let here: Vec<Kept> = kept(storage, agent_id).into_iter().rev().filter(|k| Path::new(&k.path).is_file()).collect();
    if let Some(k) = here.iter().find(|k| k.name.eq_ignore_ascii_case(name) || k.path == name) {
        return Some(k.clone());
    }
    let loose = |n: &str| {
        let n = n.to_lowercase().replace(['"', '\''], "");
        let (stem, ext) = n.rsplit_once('.').map(|(s, e)| (s.to_string(), e.to_string())).unwrap_or((n.clone(), String::new()));
        let stem = regex::Regex::new(r" \d+$").unwrap().replace(stem.trim(), "").to_string();
        format!("{stem}.{ext}")
    };
    let want = loose(name);
    here.into_iter().find(|k| loose(&k.name) == want)
}

/// Off the Library's list. The file itself stays where it is.
pub(crate) fn remove(storage: &Storage, agent_id: &str, item: &str) {
    let mut all = kept(storage, agent_id);
    let before = all.len();
    all.retain(|k| k.id != item);
    if all.len() != before {
        save(storage, agent_id, &all);
        return;
    }
    let mut h = hidden(storage, agent_id);
    if !h.iter().any(|x| x == item) {
        h.push(item.to_string());
        storage.set_string_setting(&hidden_key(agent_id), &serde_json::to_string(&h).unwrap_or_else(|_| "[]".into()));
    }
}

/// An image of the agent's own as a data address, for an <img>. None when
/// the item is not one of its own files (a carried picture is read from
/// the account's copy, agents.rs).
pub(crate) fn data_url(storage: &Storage, agent_id: &str, item: &str) -> Option<Result<String, String>> {
    use base64::Engine;
    let k = find(storage, agent_id, item)?;
    if !k.mime.starts_with("image/") || k.mime.contains("svg") {
        return Some(Err("not an image".into()));
    }
    let path = Path::new(&k.path);
    if std::fs::metadata(path).map(|m| m.len() > BYTES_MAX).unwrap_or(true) {
        return Some(Err("This file is no longer here.".into()));
    }
    Some(std::fs::read(path).map(|b| format!("data:{};base64,{}", k.mime, base64::engine::general_purpose::STANDARD.encode(b))).map_err(|_| "This file is no longer here.".to_string()))
}

/// Where an item is on this computer: one of its own files, or a carried
/// picture saved into Downloads › Smart Jelly the first time it is opened.
fn path_for(storage: &Storage, agent_id: &str, item: &str) -> Result<PathBuf, String> {
    if let Some(k) = find(storage, agent_id, item) {
        let p = PathBuf::from(&k.path);
        return if p.is_file() { Ok(p) } else { Err("This file is no longer here.".into()) };
    }
    let found = items(storage, agent_id).into_iter().find(|i| i.id == item).ok_or("This file is no longer in the Library.")?;
    let bytes = std::fs::read(crate::agents::library_cache().join(item)).map_err(|_| "This file is no longer here.".to_string())?;
    let about = found.about.unwrap_or_default();
    let s = |k: &str| about.get(k).and_then(|v| v.as_str()).unwrap_or("").to_string();
    let mut k = keep_bytes(storage, agent_id, &found.name, &bytes, &s("source"), &s("purpose"), about.get("prompt").and_then(|p| p.as_str()))?;
    k.carried = Some(item.to_string());
    let mut all = kept(storage, agent_id);
    if let Some(x) = all.iter_mut().find(|x| x.id == k.id) {
        x.carried = k.carried.clone();
    }
    save(storage, agent_id, &all);
    Ok(PathBuf::from(k.path))
}

/// The file's path, for Download on one of the agent's own files: it is
/// already on this computer. None for an item that is not its own.
pub(crate) fn own_path(storage: &Storage, agent_id: &str, item: &str) -> Option<PathBuf> {
    find(storage, agent_id, item).map(|k| PathBuf::from(k.path)).filter(|p| p.is_file())
}

/// Shows a file in Finder (File Explorer on Windows).
pub(crate) fn reveal(path: &Path) {
    #[cfg(not(windows))]
    let _ = std::process::Command::new("/usr/bin/open").arg("-R").arg(path).spawn();
    #[cfg(windows)]
    crate::win_shell::reveal(path);
}

fn open_file(path: &Path) -> Result<(), String> {
    #[cfg(not(windows))]
    return std::process::Command::new("/usr/bin/open").arg(path).spawn().map(|_| ()).map_err(|_| "The file could not be opened.".to_string());
    #[cfg(windows)]
    crate::win_shell::open(&path.display().to_string()).map_err(|_| "The file could not be opened.".to_string())
}

/// Open or Show in Finder, for a file in the agent's Library on this
/// computer. Returns where the file is.
#[tauri::command(async)]
pub fn agent_library_open(app: AppHandle, id: String, item: String, reveal_it: bool) -> Result<String, String> {
    let storage = app.state::<Storage>();
    let path = path_for(&storage, &id, &item)?;
    if reveal_it {
        reveal(&path);
    } else {
        open_file(&path)?;
    }
    Ok(path.display().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("jelly-local-library-{name}-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    /// A SKILL.md the person added is read whole; a long one in parts that
    /// say where the next starts; a picture's bytes are never read as text.
    #[test]
    fn a_text_file_is_read_in_parts_and_a_binary_one_is_refused() {
        let d = scratch("read");
        let skill = d.join("SKILL.md");
        std::fs::write(&skill, "# Draft DMs\n1. Ask before sending.").unwrap();
        assert_eq!(read_text(&skill, 0).unwrap(), "# Draft DMs\n1. Ask before sending.");
        let long = d.join("long.txt");
        std::fs::write(&long, "a".repeat(READ_MAX + 10)).unwrap();
        let first = read_text(&long, 0).unwrap();
        assert!(first.contains(&format!("from: {READ_MAX}")));
        assert_eq!(read_text(&long, READ_MAX).unwrap(), "a".repeat(10));
        // A second copy's " 2" and swapped quotes still find the file.
        let s = Storage::in_memory_for_tests();
        let deals = d.join("deals 2.xlsx");
        std::fs::write(&deals, b"x").unwrap();
        record(&s, "a1", &deals, ADDED, "", None).unwrap();
        assert_eq!(by_name(&s, "a1", "deals.xlsx").map(|k| k.name), Some("deals 2.xlsx".into()));
        assert_eq!(by_name(&s, "a1", "Deals 2.XLSX").map(|k| k.name), Some("deals 2.xlsx".into()));
        assert!(by_name(&s, "a1", "other.xlsx").is_none());
        let pic = d.join("x.bin");
        std::fs::write(&pic, [0x89u8, b'P', b'N', b'G', 0, 0, 1]).unwrap();
        assert!(read_text(&pic, 0).is_err());
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn files_it_saved_and_made_are_listed_newest_first_and_only_while_they_are_here() {
        let storage = Storage::in_memory_for_tests();
        let dir = scratch("list");
        test_dir(Some(dir.clone()));
        let sheet = dir.join("Leads.csv");
        std::fs::write(&sheet, "a,b\n1,2\n").unwrap();
        let first = record(&storage, "a1", &sheet, SHEET, "a list of leads", None).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(5));
        let pic = keep_bytes(&storage, "a1", "Cover.png", b"\x89PNG....", AI, "", Some("a calm cover")).unwrap();
        assert!(pic.path.starts_with(&dir.display().to_string()), "saved in the test's own folder");
        let list = items_with(&storage, "a1", &dir.join("no-cache"));
        assert_eq!(list.iter().map(|i| i.name.as_str()).collect::<Vec<_>>(), vec!["Cover.png", "Leads.csv"], "newest first");
        assert_eq!(list[1].mime.as_deref(), Some("text/csv"));
        assert_eq!(list[0].about.as_ref().unwrap()["source"], AI);
        assert_eq!(list[0].about.as_ref().unwrap()["prompt"], "a calm cover");
        // Saved again: the same entry, at the top.
        std::thread::sleep(std::time::Duration::from_millis(5));
        let again = record(&storage, "a1", &sheet, SHEET, "", None).unwrap();
        assert_eq!(again.id, first.id);
        assert_eq!(items_with(&storage, "a1", &dir.join("no-cache"))[0].name, "Leads.csv");
        // A second picture of the same name is not written over.
        let pic2 = keep_bytes(&storage, "a1", "Cover.png", b"\x89PNG2", AI, "", None).unwrap();
        assert!(pic2.path.ends_with("Cover 2.png"), "{}", pic2.path);
        // Gone from the disk: gone from the list. Another agent's are its own.
        std::fs::remove_file(&sheet).unwrap();
        assert!(!items_with(&storage, "a1", &dir.join("no-cache")).iter().any(|i| i.name == "Leads.csv"));
        assert!(items_with(&storage, "a2", &dir.join("no-cache")).is_empty());
        // Remove takes it off the list and leaves the file.
        remove(&storage, "a1", &pic.id);
        assert!(find(&storage, "a1", &pic.id).is_none());
        assert!(Path::new(&pic.path).is_file());
        assert_eq!(by_name(&storage, "a1", "cover 2.png").map(|k| k.id), Some(pic2.id));
        test_dir(None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn links_and_texts_the_person_adds_are_listed_and_reach_the_agents_run() {
        let storage = Storage::in_memory_for_tests();
        let dir = scratch("texts");
        test_dir(Some(dir.clone()));
        let bio = keep_text(&storage, "a1", "text", "", "Asha Rao builds calm tools for small teams.").unwrap();
        std::thread::sleep(std::time::Duration::from_millis(5));
        let link = keep_text(&storage, "a1", "link", "Press kit", "https://example.com/press").unwrap();
        assert_eq!(bio.name, "Asha Rao builds calm tools for small tea", "named from its start when no name is given");
        assert!(keep_text(&storage, "a1", "text", "x", "  ").is_err());
        assert!(keep_text(&storage, "a1", "file", "x", "y").is_err());
        let list = items_with(&storage, "a1", &dir.join("no-cache"));
        assert_eq!(list.iter().map(|i| (i.kind.as_str(), i.name.as_str())).collect::<Vec<_>>(), vec![("link", "Press kit"), ("text", bio.name.as_str())]);
        assert_eq!(list[0].url.as_deref(), Some("https://example.com/press"));
        assert_eq!(list[1].text.as_deref(), Some("Asha Rao builds calm tools for small teams."));
        assert!(list[0].mime.is_none() && list[0].bytes.is_none());
        // The run reads them whole, with its files by name.
        keep_bytes(&storage, "a1", "Leads.csv", b"a,b", SHEET, "", None).unwrap();
        let p = for_prompt(&storage, "a1");
        assert!(p.starts_with("YOUR LIBRARY") && p.contains("- Link \"Press kit\": https://example.com/press") && p.contains("calm tools for small teams.") && p.contains("- File \"Leads.csv\" at "), "{p}");
        assert!(for_prompt(&storage, "a2").is_empty());
        // Remove takes them off like a file.
        remove(&storage, "a1", &link.id);
        assert!(!items_with(&storage, "a1", &dir.join("no-cache")).iter().any(|i| i.id == link.id));
        test_dir(None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_image_opens_as_data_and_a_spreadsheet_does_not() {
        let storage = Storage::in_memory_for_tests();
        let dir = scratch("data");
        test_dir(Some(dir.clone()));
        let pic = keep_bytes(&storage, "a1", "x.png", b"abc", AI, "", None).unwrap();
        assert_eq!(data_url(&storage, "a1", &pic.id).unwrap().unwrap(), "data:image/png;base64,YWJj");
        let sheet = keep_bytes(&storage, "a1", "t.csv", b"a,b", SHEET, "", None).unwrap();
        assert!(data_url(&storage, "a1", &sheet.id).unwrap().is_err());
        assert!(data_url(&storage, "a1", "someone-elses").is_none(), "not its own: the account's copy answers");
        assert_eq!(own_path(&storage, "a1", &sheet.id).unwrap(), PathBuf::from(&sheet.path));
        test_dir(None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn pictures_carried_from_the_account_are_listed_from_the_chat_until_removed() {
        let storage = Storage::in_memory_for_tests();
        let cache = scratch("cache");
        std::fs::write(cache.join("item-1"), b"png").unwrap();
        std::fs::write(cache.join("item-1.mime"), "image/png").unwrap();
        let card = |id: &str| crate::agents::AgentTurn {
            id: uuid::Uuid::new_v4().to_string(),
            role: "agent".into(),
            text: String::new(),
            chips: None,
            card: Some(serde_json::json!({ "kind": "image", "item_id": id, "name": "Hero.png", "mime": "image/png", "bytes": 3, "source": "ai", "purpose": "the launch post", "prompt": "a hero" })),
            image: None,
            step: None,
            mark: None,
            ack: None,
            at: "2026-12-01T10:00:00Z".into(),
        };
        crate::agents::save_turns(&storage, "a1", &[card("item-1"), card("item-2")]);
        let list = items_with(&storage, "a1", &cache);
        assert_eq!(list.len(), 1, "only a file this computer has");
        assert_eq!((list[0].id.as_str(), list[0].name.as_str(), list[0].mime.as_deref()), ("item-1", "Hero.png", Some("image/png")));
        assert_eq!(list[0].about.as_ref().unwrap()["purpose"], "the launch post");
        remove(&storage, "a1", "item-1");
        assert!(items_with(&storage, "a1", &cache).is_empty());
        let _ = std::fs::remove_dir_all(&cache);
    }
}
