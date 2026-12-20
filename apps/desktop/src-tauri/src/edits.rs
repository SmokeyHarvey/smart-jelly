//! Instagram's Edits app on this Mac, driven for the person's agents, so
//! an agent can edit their videos for them.
//!
//! Edits for Mac has an automation server inside the app: a local MCP
//! server at 127.0.0.1:19501 behind an access token the person copies from
//! Edits' own settings. The token lives in the Keychain, per build, and
//! never leaves this Mac. An agent's call ("edits" frame from the Worker)
//! is made here and its answer, text and any preview frames, goes back on
//! the same line, the way an agent's Google read does.
//!
//! The server is the app's own process: Edits must be running (in the
//! background is fine). With "Open Edits when a job needs it" on, Jelly
//! starts it; off, the agent asks the person to open it.
//!
//! Edits is a Mac app. On Windows there is nothing to start or bring to
//! the front, so `running` and `launch` answer no and the callers say
//! what they already say when Edits is closed. The Clips and Exports
//! folders (under Videos) and choosing clips work as on the Mac.

use crate::storage::Storage;
use std::path::{Path, PathBuf};
use std::time::Duration;

const KEYCHAIN_ACCOUNT: &str = "edits-token";
/// Edits for Mac's bundle, as its container on disk names it.
#[cfg(not(windows))]
const BUNDLE: &str = "com.burbn.basel.mac";
const SERVER: &str = "http://127.0.0.1:19501/mcp";
/// "Open Edits when a job needs it": on until turned off.
pub const AUTO_OPEN: &str = "edits_auto_open";
/// The most an answer may carry back: preview frames are pictures.
const ANSWER_MAX: usize = 2_500_000;
/// The most text an answer may carry back.
const TEXT_MAX: usize = 400_000;

/// An answer's text as the agent gets it: whole. Edits writes its answers
/// spread over many lines, and they were cut at 40,000 characters
/// (2026-11-11: the words of a 222 second clip came to 45,000, the cut left
/// half an answer, and the agent chose its material from the first seconds
/// of the take). Packed onto one line first, then a far higher limit.
fn packed(text: &str) -> String {
    let one = serde_json::from_str::<serde_json::Value>(text).map(|v| v.to_string()).unwrap_or_else(|_| text.to_string());
    one.chars().take(TEXT_MAX).collect()
}

fn account_for(env: Option<&str>) -> String {
    match env {
        Some(e) => format!("{KEYCHAIN_ACCOUNT}.{e}"),
        None => KEYCHAIN_ACCOUNT.to_string(),
    }
}

fn token() -> Option<String> {
    crate::keychain::get_item(&account_for(crate::storage::build_env()))
}

pub fn connected() -> bool {
    token().is_some()
}

pub fn auto_open(storage: &Storage) -> bool {
    storage.get_string_setting(AUTO_OPEN, "on") == "on"
}

/// Where the person drops raw footage, and where exports land. Edits
/// reads the Movies folder, so both live there.
pub fn clips_dir() -> PathBuf {
    movies().join("Smart Jelly").join("Clips")
}

const VIDEO: [&str; 5] = ["mov", "mp4", "m4v", "mkv", "webm"];
/// How far down folders inside Clips are read: a phone's folder often
/// holds the clips one or two folders in, and people do not know where
/// to keep their clips.
const CLIPS_DEPTH: usize = 4;

pub(crate) fn is_video(p: &Path) -> bool {
    p.extension().and_then(|x| x.to_str()).is_some_and(|x| VIDEO.contains(&x.to_lowercase().as_str()))
}

fn modified_ms(p: &Path) -> i64 {
    std::fs::metadata(p).ok().and_then(|m| m.modified().ok()).and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_millis() as i64).unwrap_or(0)
}

/// The video files under a folder, as (path from that folder, full path).
fn videos_under(dir: &Path, rel: &str, depth: usize, out: &mut Vec<(String, PathBuf)>) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().to_string();
        if name.starts_with('.') {
            continue;
        }
        let p = e.path();
        let at = if rel.is_empty() { name } else { format!("{rel}/{name}") };
        if p.is_file() && is_video(&p) {
            out.push((at, p));
        } else if p.is_dir() && depth > 0 {
            videos_under(&p, &at, depth - 1, out);
        }
    }
}

/// The video files in the Clips folder and the folders inside it (a
/// folder per video is how clips arrive), as "folder/name" with the
/// modified time, newest first. The agent imports by the full path:
/// `clips_dir().join(rel)`.
pub fn clip_files() -> Vec<(String, i64)> {
    clip_files_in(&clips_dir())
}

fn clip_files_in(root: &Path) -> Vec<(String, i64)> {
    let mut found = Vec::new();
    videos_under(root, "", CLIPS_DEPTH, &mut found);
    let mut out: Vec<(String, i64)> = found.into_iter().map(|(rel, p)| (rel, modified_ms(&p))).collect();
    out.sort_by(|a, b| b.1.cmp(&a.1));
    out
}

/// When a clip was recorded (ms) and how long it runs (seconds), from the
/// movie's own header (mov, mp4, m4v). The file's date on disk is when it
/// reached this Mac: four clips sent over together carried the same second
/// (2026-11-12), so it cannot say which was recorded first.
pub(crate) fn movie_facts(path: &Path) -> (Option<i64>, Option<f64>) {
    use std::fs::File;
    use std::io::{Read, Seek, SeekFrom};
    // One box's header at `pos`: (kind, where its body starts, where it ends).
    fn head(f: &mut File, pos: u64, end: u64) -> Option<([u8; 4], u64, u64)> {
        let mut h = [0u8; 16];
        f.seek(SeekFrom::Start(pos)).ok()?;
        f.read_exact(&mut h[..8]).ok()?;
        let kind = [h[4], h[5], h[6], h[7]];
        let (size, body) = match u32::from_be_bytes([h[0], h[1], h[2], h[3]]) {
            0 => (end - pos, 8),
            1 => {
                f.read_exact(&mut h[8..]).ok()?;
                (u64::from_be_bytes([h[8], h[9], h[10], h[11], h[12], h[13], h[14], h[15]]), 16)
            }
            n => (n as u64, 8),
        };
        (size >= body && size <= end - pos).then_some((kind, pos + body, pos + size))
    }
    // The body of the first box of one kind between `pos` and `end`.
    fn find(f: &mut File, mut pos: u64, end: u64, want: &[u8; 4]) -> Option<(u64, u64)> {
        for _ in 0..256 {
            if pos + 8 > end {
                return None;
            }
            let (kind, body, next) = head(f, pos, end)?;
            if &kind == want {
                return Some((body, next));
            }
            pos = next;
        }
        None
    }
    fn read(path: &Path) -> Option<(Option<i64>, Option<f64>)> {
        let mut f = File::open(path).ok()?;
        let len = f.metadata().ok()?.len();
        let (moov, moov_end) = find(&mut f, 0, len, b"moov")?;
        let (mvhd, mvhd_end) = find(&mut f, moov, moov_end, b"mvhd")?;
        let mut b = [0u8; 32];
        let n = ((mvhd_end - mvhd) as usize).min(32);
        f.seek(SeekFrom::Start(mvhd)).ok()?;
        f.read_exact(&mut b[..n]).ok()?;
        let u32_at = |i: usize| u32::from_be_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]]) as u64;
        let u64_at = |i: usize| (u32_at(i) << 32) | u32_at(i + 4);
        let (made, scale, ticks) = match (b[0], n) {
            (1, 32) => (u64_at(4), u32_at(20), u64_at(24)),
            (0, 20..) => (u32_at(4), u32_at(12), u32_at(16)),
            _ => return None,
        };
        // Movie time counts seconds from 1904.
        const TO_1970: u64 = 2_082_844_800;
        let recorded = (made > TO_1970).then(|| ((made - TO_1970) * 1000) as i64);
        let seconds = (scale > 0 && ticks > 0).then(|| ticks as f64 / scale as f64);
        Some((recorded, seconds))
    }
    read(path).unwrap_or((None, None))
}

/// One clip as a job reads it: its path from the Clips folder, when it was
/// recorded and how long it runs (0 when the file does not say).
#[derive(Debug, Clone)]
struct Clip {
    rel: String,
    recorded: i64,
    seconds: f64,
}

/// The footage by folder (a folder is one video's clips; "" holds the
/// clips in no folder): folders newest first, each folder's clips in the
/// order they were recorded.
fn footage_in(root: &Path) -> Vec<(String, Vec<Clip>)> {
    let mut found = Vec::new();
    videos_under(root, "", CLIPS_DEPTH, &mut found);
    let mut groups: Vec<(String, Vec<Clip>)> = Vec::new();
    for (rel, path) in found {
        let (recorded, seconds) = movie_facts(&path);
        let clip = Clip { recorded: recorded.unwrap_or_else(|| modified_ms(&path)), seconds: seconds.unwrap_or(0.0), rel };
        let folder = clip.rel.split_once('/').map(|(f, _)| f.to_string()).unwrap_or_default();
        match groups.iter_mut().find(|(f, _)| *f == folder) {
            Some((_, v)) => v.push(clip),
            None => groups.push((folder, vec![clip])),
        }
    }
    for (_, v) in &mut groups {
        v.sort_by(|a, b| a.recorded.cmp(&b.recorded).then_with(|| a.rel.cmp(&b.rel)));
    }
    groups.sort_by_key(|(_, v)| std::cmp::Reverse(v.iter().map(|c| c.recorded).max().unwrap_or(0)));
    groups
}

/// "8 Nov", or "8 to 10 Nov" when the clips span days.
fn recorded_label(clips: &[Clip]) -> String {
    let first = crate::episodes::clock_date(clips.iter().map(|c| c.recorded).min().unwrap_or(0));
    let last = crate::episodes::clock_date(clips.iter().map(|c| c.recorded).max().unwrap_or(0));
    if first == last { first } else { format!("{first} to {last}") }
}

/// ", about 9 min" when the files say how long they run.
fn length_label(clips: &[Clip]) -> String {
    let total: f64 = clips.iter().map(|c| c.seconds).sum();
    match total.round() as i64 {
        0 => String::new(),
        s if s < 90 => format!(", about {s} sec"),
        s => format!(", about {} min", (s + 30) / 60),
    }
}

fn count_label(n: usize) -> String {
    format!("{n} clip{}", if n == 1 { "" } else { "s" })
}

/// Edits' own export folder: what the person exports from Edits themselves
/// lands here, never in Smart Jelly's Exports (live 2026-12-19: an agent
/// posted Jelly's cut when the person meant the one they had exported).
pub fn own_exports_dir() -> PathBuf {
    movies().join("Edits").join("Exports")
}

/// One line every browser run is told, so "my export" is looked for in
/// the right folder.
pub fn video_folders_line() -> String {
    format!(
        "VIDEO FILES ON THIS COMPUTER. The person's clips: {}. Jelly's own cuts are exported to {}. What the person exports from Edits themselves lands in Edits' own folder, {}: \"my export\", \"the one I exported\", \"my final file\" means the newest file there, never Jelly's cut. A folder's path given to browser_upload takes its newest file.",
        clips_dir().display(),
        exports_dir().display(),
        own_exports_dir().display()
    )
}

pub fn exports_dir() -> PathBuf {
    movies().join("Smart Jelly").join("Exports")
}

#[cfg(not(windows))]
fn movies() -> PathBuf {
    std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default().join("Movies")
}

/// Windows' own folder for videos.
#[cfg(windows)]
fn movies() -> PathBuf {
    dirs::video_dir().or_else(|| dirs::home_dir().map(|h| h.join("Videos"))).unwrap_or_default()
}

fn ensure_dirs() {
    let _ = std::fs::create_dir_all(clips_dir());
    let _ = std::fs::create_dir_all(exports_dir());
}

/// Whether the app's process is up (its server may still be off).
#[cfg(windows)]
pub fn running() -> bool {
    false
}

/// Whether the app's process is up (its server may still be off).
#[cfg(not(windows))]
pub fn running() -> bool {
    std::process::Command::new("pgrep")
        .args(["-f", "Edits.app/Contents/MacOS/"])
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

/// Whether the automation server answers on its port.
pub(crate) fn server_up() -> bool {
    std::net::TcpStream::connect_timeout(&std::net::SocketAddr::from(([127, 0, 0, 1], 19501)), Duration::from_millis(400)).is_ok()
}

/// Starts Edits in the background (the auto-open switch). Returns once the
/// server answers, or after ten seconds.
pub fn launch() -> bool {
    if server_up() {
        return true;
    }
    // No Edits to start on Windows: the answer is whether it is there.
    #[cfg(windows)]
    return false;
    #[cfg(not(windows))]
    let _ = std::process::Command::new("open").args(["-g", "-b", BUNDLE]).status();
    #[cfg(not(windows))]
    for _ in 0..20 {
        std::thread::sleep(Duration::from_millis(500));
        if server_up() {
            return true;
        }
    }
    #[cfg(not(windows))]
    server_up()
}

/// What one tool call came back with.
#[derive(Debug, Clone, Default, serde::Serialize)]
pub struct Answer {
    pub text: String,
    /// Pictures the tool returned (preview frames), base64 with their type.
    pub images: Vec<Image>,
    pub is_error: bool,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct Image {
    pub mime: String,
    pub b64: String,
}

/// The MCP answer's body, sent as JSON or as one server-sent event.
fn mcp_body(raw: &str) -> Option<serde_json::Value> {
    if let Ok(v) = serde_json::from_str::<serde_json::Value>(raw) {
        return Some(v);
    }
    raw.lines().filter_map(|l| l.strip_prefix("data:")).map(str::trim).filter(|l| !l.is_empty()).filter_map(|l| serde_json::from_str(l).ok()).last()
}

async fn post(client: &reqwest::Client, token: &str, body: serde_json::Value, session: Option<&str>) -> Result<(Option<serde_json::Value>, Option<String>), String> {
    let mut req = client
        .post(SERVER)
        .bearer_auth(token)
        .header("accept", "application/json, text/event-stream")
        .json(&body)
        .timeout(Duration::from_secs(120));
    if let Some(s) = session {
        req = req.header("mcp-session-id", s);
    }
    let res = req.send().await.map_err(|e| format!("couldn't reach Edits: {e}"))?;
    let status = res.status();
    if status.as_u16() == 401 || status.as_u16() == 403 {
        return Err("Edits refused the access token. Paste the current one from Edits' settings.".into());
    }
    let session = res.headers().get("mcp-session-id").and_then(|h| h.to_str().ok()).map(str::to_string);
    let raw = res.text().await.map_err(|e| format!("couldn't read Edits' answer: {e}"))?;
    if !status.is_success() {
        println!("[edits] said {status}: {}", raw.chars().take(200).collect::<String>());
        return Err(format!("Edits said {status}"));
    }
    Ok((if raw.trim().is_empty() { None } else { mcp_body(&raw) }, session))
}

/// One tool on Edits' server, with the handshake each time (the server
/// keeps no session). Blocking: run off the UI thread.
pub fn call(tool: &str, args: &serde_json::Value) -> Result<Answer, String> {
    let token = token().ok_or("Edits isn't connected.")?;
    crate::rt::block_on(async {
        let client = reqwest::Client::new();
        let init = serde_json::json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "smart-jelly", "version": env!("CARGO_PKG_VERSION")}}});
        let (_, session) = post(&client, &token, init, None).await?;
        let _ = post(&client, &token, serde_json::json!({"jsonrpc": "2.0", "method": "notifications/initialized"}), session.as_deref()).await;
        let body = serde_json::json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {"name": tool, "arguments": args}});
        let (v, _) = post(&client, &token, body, session.as_deref()).await?;
        let v = v.ok_or("Edits sent nothing back")?;
        if let Some(e) = v.get("error") {
            return Ok(Answer { text: e.get("message").and_then(|m| m.as_str()).unwrap_or("Edits refused that call").to_string(), images: Vec::new(), is_error: true });
        }
        let result = &v["result"];
        let mut out = Answer { is_error: result["isError"].as_bool().unwrap_or(false), ..Default::default() };
        for c in result["content"].as_array().into_iter().flatten() {
            match c["type"].as_str() {
                Some("text") => {
                    if !out.text.is_empty() {
                        out.text.push('\n');
                    }
                    out.text.push_str(c["text"].as_str().unwrap_or(""));
                }
                Some("image") => {
                    if let Some(d) = c["data"].as_str() {
                        out.images.push(Image { mime: c["mimeType"].as_str().unwrap_or("image/png").to_string(), b64: d.to_string() });
                    }
                }
                _ => {}
            }
        }
        Ok(out)
    })
}

/// One tool in full: its description and the arguments it takes, for the
/// agent to read before its first use (the compact list below names only).
pub fn tool_detail(name: &str) -> Result<String, String> {
    let tools = tools_raw()?;
    let Some(t) = tools.iter().find(|t| t["name"].as_str() == Some(name)) else {
        return Ok(format!("No tool called {name} on this screen. The tools change between the home screen and the editor; list them again."));
    };
    let desc = t["description"].as_str().unwrap_or("");
    let schema = serde_json::to_string_pretty(&t["inputSchema"]).unwrap_or_default();
    Ok(format!("{name}: {desc}\nARGUMENTS (JSON schema):\n{}", schema.chars().take(3_000).collect::<String>()))
}

/// The tools the server offers right now (they differ by screen: about 30
/// on the home screen, 274 with a project open), compact so every one
/// fits in the agent's prompt: "name(args) [kind]". Read one in full with
/// `tool_detail` (2026-11-09: a 30k cut dropped the editor's s-to-z tools,
/// and the agent polled for 60 steps).
pub fn tool_lines() -> Result<Vec<String>, String> {
    let tools = tools_raw()?;
    Ok(tools
        .iter()
        .map(|t| {
            let name = t["name"].as_str().unwrap_or("");
            let desc = t["description"].as_str().unwrap_or("");
            let kind = desc.rfind('[').map(|i| desc[i..].trim().to_string()).unwrap_or_default();
            let args: Vec<&str> = t["inputSchema"]["properties"].as_object().map(|o| o.keys().map(String::as_str).collect()).unwrap_or_default();
            format!("{name}({}) {kind}", args.join(", "))
        })
        .collect())
}

fn tools_raw() -> Result<Vec<serde_json::Value>, String> {
    let token = token().ok_or("Edits isn't connected.")?;
    crate::rt::block_on(async {
        let client = reqwest::Client::new();
        let init = serde_json::json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "smart-jelly", "version": env!("CARGO_PKG_VERSION")}}});
        let (_, session) = post(&client, &token, init, None).await?;
        let _ = post(&client, &token, serde_json::json!({"jsonrpc": "2.0", "method": "notifications/initialized"}), session.as_deref()).await;
        let mut tools = Vec::new();
        let mut cursor: Option<String> = None;
        for i in 0..60 {
            let mut params = serde_json::json!({});
            if let Some(c) = &cursor {
                params["cursor"] = serde_json::Value::String(c.clone());
            }
            let (v, _) = post(&client, &token, serde_json::json!({"jsonrpc": "2.0", "id": 10 + i, "method": "tools/list", "params": params}), session.as_deref()).await?;
            let v = v.unwrap_or_default();
            tools.extend(v["result"]["tools"].as_array().cloned().unwrap_or_default());
            cursor = v["result"]["nextCursor"].as_str().map(str::to_string);
            if cursor.is_none() {
                break;
            }
        }
        Ok(tools)
    })
}

// ---- For the agent ------------------------------------------------------------

/// The line in YOUR ACCESS: whether an agent can edit here, and how.
pub fn access_line(storage: &Storage) -> String {
    if !connected() {
        return "Edits: not connected on this Mac (Settings > Connections > Edits), so no video editing.".into();
    }
    let up = server_up();
    format!(
        "Edits: connected on this Mac; the app is {}{}. Video editing jobs run with start_job at edits://reel, edits://long or edits://cinematic. {}",
        if up { "open" } else { "closed" },
        if up { "" } else if auto_open(storage) { " (it opens by itself when a job starts)" } else { " (ask the person to open Edits; it does not open by itself)" },
        footage_line(&footage_in(&clips_dir()))
    )
}

/// The footage as the chat's mind reads it, so it can name a video's
/// folder in the job, or ask which one, without the person knowing where
/// clips live.
fn footage_line(groups: &[(String, Vec<Clip>)]) -> String {
    if groups.is_empty() {
        return "FOOTAGE: none on this Mac yet.".to_string();
    }
    const SHOWN: usize = 8;
    let mut parts: Vec<String> = groups
        .iter()
        .take(SHOWN)
        .map(|(folder, v)| {
            let what = format!("{}{}, recorded {}", count_label(v.len()), length_label(v), recorded_label(v));
            if folder.is_empty() { format!("in no folder ({what})") } else { format!("folder \"{folder}\" ({what})") }
        })
        .collect();
    if groups.len() > SHOWN {
        parts.push(format!("and {} older folders", groups.len() - SHOWN));
    }
    format!("FOOTAGE on this Mac, newest first, a folder for each video: {}.", parts.join("; "))
}

/// Where the agent's footage and exports are, for its job.
/// What is known of the person's own way with videos: what they said and
/// what a study of their own cuts found, as the jobs read it.
pub fn way_line(storage: &Storage) -> String {
    let items = storage.list_instructions("video");
    if items.is_empty() {
        return "HOW THEY MAKE VIDEOS: nothing learned yet; cut by the platform's rules and the skill.".to_string();
    }
    let tags = way_tags(&items.iter().map(|i| i.id.clone()).collect::<Vec<_>>());
    let lines: Vec<String> = items.iter().zip(&tags).map(|(i, t)| format!("[{t}] {}", i.text)).collect();
    format!("HOW THEY MAKE VIDEOS (their own way, from their cuts and their words; these beat the platform's defaults; the tag in brackets names a line when a study replaces it):\n- {}", lines.join("\n- "))
}

/// How a line of the person's own words on a cut begins (agents.rs writes
/// it). A study never takes such a line out.
pub const OWN_WORDS: &str = "On a cut Jelly made:";

/// A short name for each learned line, from its id, so a study can say
/// which old lines its new ones replace.
fn way_tags(ids: &[String]) -> Vec<String> {
    let short = |id: &str, n: usize| id.chars().filter(|c| c.is_ascii_alphanumeric()).take(n).collect::<String>().to_lowercase();
    ids.iter()
        .map(|id| {
            let four = short(id, 4);
            if ids.iter().filter(|o| short(o, 4) == four).count() > 1 { short(id, 8) } else { four }
        })
        .collect()
}

/// What a study's save does to the lines already kept (2026-11-12: a
/// second study added 21 lines to 14, some doubled, some "Now:" lines
/// arguing with older ones, and no way to take the old ones out). Old
/// lines named in `drop` go, except the person's own words; a new line
/// already kept word for word is not added twice. Gives the ids to
/// remove, the lines to add, and how many named lines were held back.
fn learn_plan(have: &[(String, String)], lines: &[String], drop: &[String]) -> (Vec<String>, Vec<String>, usize) {
    let tags = way_tags(&have.iter().map(|(id, _)| id.clone()).collect::<Vec<_>>());
    let named: Vec<String> = drop.iter().map(|d| d.trim().trim_matches(|c| c == '[' || c == ']').to_lowercase()).filter(|d| !d.is_empty()).collect();
    let mut gone = Vec::new();
    let mut held = 0usize;
    for ((id, text), tag) in have.iter().zip(&tags) {
        if !named.contains(tag) {
            continue;
        }
        if text.starts_with(OWN_WORDS) {
            held += 1;
        } else {
            gone.push(id.clone());
        }
    }
    let mut add: Vec<String> = Vec::new();
    for line in lines {
        let kept = have.iter().any(|(id, text)| text == line && !gone.contains(id));
        if !kept && !add.contains(line) {
            add.push(line.clone());
        }
    }
    (gone, add, held)
}

pub fn folders_line(goal: &str) -> String {
    ensure_dirs();
    clips_line_for(&clips_dir(), &footage_in(&clips_dir()), goal)
}

/// Folders listed clip by clip when the job's goal names none.
const FOLDERS_IN_FULL: usize = 6;

/// The footage for a job: by folder, each folder's clips in the order
/// they were recorded (the order is a record of what the person kept
/// working on), every clip as its path from the Clips folder. A folder
/// the goal names (by its own name, or one of its clips') is listed clip
/// by clip and the others only counted, so one video's job does not
/// carry every other video's files.
fn clips_line_for(root: &Path, groups: &[(String, Vec<Clip>)], goal: &str) -> String {
    let goal = goal.to_lowercase();
    let named = |folder: &str, v: &[Clip]| (!folder.is_empty() && goal.contains(&folder.to_lowercase())) || v.iter().any(|c| goal.contains(&c.rel.rsplit('/').next().unwrap_or(&c.rel).to_lowercase()));
    let any_named = groups.iter().any(|(f, v)| named(f, v));
    let total: usize = groups.iter().map(|(_, v)| v.len()).sum();
    let lines: Vec<String> = groups
        .iter()
        .enumerate()
        .map(|(i, (folder, v))| {
            let what = format!("{}{}, recorded {}", count_label(v.len()), length_label(v), recorded_label(v));
            let name = if folder.is_empty() { "in no folder".to_string() } else { format!("folder \"{folder}\"") };
            if if any_named { named(folder, v) } else { i < FOLDERS_IN_FULL } {
                let names: Vec<&str> = v.iter().map(|c| c.rel.as_str()).collect();
                format!("- {name} ({what}), in the order recorded: {}", names.join(", "))
            } else {
                format!("- {name} ({what}): another video's clips, not listed")
            }
        })
        .collect();
    format!(
        "CLIPS FOLDER {} ({}): {}\nEXPORTS FOLDER {}",
        root.display(),
        total,
        if lines.is_empty() { "empty".to_string() } else { format!("a folder holds one video's clips; a clip's full path is this folder plus its path below.\n{}", lines.join("\n")) },
        exports_dir().display()
    )
}

/// What bringing clips in gave, as the chat says it back.
#[derive(Debug, Clone, serde::Serialize)]
pub struct BroughtIn {
    /// The folder in Clips that now holds them ("" for none).
    pub folder: String,
    pub clips: usize,
    /// "about 9 min", or "" when the files do not say.
    pub about: String,
    /// "8 Nov", or "8 to 10 Nov".
    pub recorded: String,
}

/// More videos than one video's clips: a whole Movies folder dropped by
/// mistake is not copied.
const BRING_IN_MOST: usize = 300;

/// Clips the person dropped or picked, copied into the Clips folder so a
/// job finds them: people do not know where to keep their clips or how
/// to name them. One dropped folder keeps its
/// name; anything else is named by the day it was recorded. The same
/// clips a second time land in the same folder and are not copied again.
/// On this Mac's disk a copy is a clone: instant, and it takes no room
/// (1.9 GB in 1 ms, measured 2026-11-12).
#[cfg(test)]
fn bring_in_to(root: &Path, sources: &[PathBuf]) -> Result<BroughtIn, String> {
    bring_in_with(root, sources, &mut |_| {})
}

/// `counted` hears how many clips are coming before the first is copied,
/// so the chat can say "Bringing in 21 clips" while a slow disk copies.
fn bring_in_with(root: &Path, sources: &[PathBuf], counted: &mut dyn FnMut(usize)) -> Result<BroughtIn, String> {
    let nothing = "No video was found in what you dropped. Drop the clips themselves, or the folder that holds them.";
    // (path inside the new folder, where it is now)
    let mut found: Vec<(String, PathBuf)> = Vec::new();
    let one_folder = sources.len() == 1 && sources[0].is_dir();
    for src in sources {
        let name = src.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
        if src.is_dir() {
            let mut inside = Vec::new();
            videos_under(src, if one_folder { "" } else { name.as_str() }, CLIPS_DEPTH, &mut inside);
            found.extend(inside);
        } else if src.is_file() && is_video(src) {
            found.push((name, src.clone()));
        }
    }
    if found.is_empty() {
        return Err(nothing.to_string());
    }
    if found.len() > BRING_IN_MOST {
        return Err("That holds more videos than one video's clips. Drop the folder for one video.".to_string());
    }
    counted(found.len());
    let summary = |folder: &str| -> Result<BroughtIn, String> {
        let groups = footage_in(root);
        let clips = groups.iter().find(|(f, _)| f == folder).map(|(_, v)| v.clone()).unwrap_or_default();
        if clips.is_empty() {
            return Err(nothing.to_string());
        }
        Ok(BroughtIn { folder: folder.to_string(), clips: clips.len(), about: length_label(&clips).trim_start_matches(", ").to_string(), recorded: recorded_label(&clips) })
    };
    // Already in Clips: nothing to copy.
    if let Ok(rel) = found[0].1.strip_prefix(root) {
        let rel = rel.to_string_lossy();
        return summary(rel.split_once('/').map(|(f, _)| f).unwrap_or(""));
    }
    let base = if one_folder {
        sources[0].file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default()
    } else {
        let first = found.iter().map(|(_, p)| movie_facts(p).0.unwrap_or_else(|| modified_ms(p))).min().unwrap_or(0);
        format!("Clips {}", crate::episodes::clock_date(first))
    };
    let size = |p: &Path| std::fs::metadata(p).map(|m| m.len()).ok();
    // The folder of this name, unless it holds a different file under one
    // of these names: then "name 2", so nothing is ever written over.
    let folder = (1..100)
        .map(|n| if n == 1 { base.clone() } else { format!("{base} {n}") })
        .find(|name| found.iter().all(|(rel, src)| size(&root.join(name).join(rel)).is_none_or(|have| Some(have) == size(src))))
        .ok_or("Jelly could not make a folder for those clips.")?;
    for (rel, src) in &found {
        let to = root.join(&folder).join(rel);
        if to.exists() {
            continue;
        }
        let name = to.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
        // Under a hidden name until it is whole, so a job never reads half a clip.
        let part = to.with_file_name(format!(".{name}.part"));
        let copied = to.parent().map(std::fs::create_dir_all).unwrap_or(Ok(())).and_then(|_| std::fs::copy(src, &part)).and_then(|_| std::fs::rename(&part, &to));
        if let Err(e) = copied {
            let _ = std::fs::remove_file(&part);
            return Err(if e.kind() == std::io::ErrorKind::StorageFull {
                "There is not enough room on this Mac for those clips. Free some space, then drop them again.".to_string()
            } else {
                format!("Jelly could not bring in {name}. Check that it opens, then drop it again.")
            });
        }
    }
    summary(&folder)
}

/// The agent's helpers that hand its job the person's own way with videos
/// (`way_line`) or add to it.
pub fn reads_the_way(tool: &str) -> bool {
    tool == "__folders" || tool == "__learned"
}

/// An agent's call, as the Worker sends it: {tool, args}. The answer is
/// JSON: text, pictures, and whether the tool refused.
pub fn for_agent(storage: &Storage, tool: &str, args: &serde_json::Value) -> String {
    if !connected() {
        return serde_json::json!({ "error": "Edits is not connected on this Mac." }).to_string();
    }
    if !server_up() {
        if auto_open(storage) {
            if !launch() {
                return serde_json::json!({ "error": "Edits would not open on this Mac. Ask the person to open Edits and switch on its automation server." }).to_string();
            }
        } else {
            return serde_json::json!({ "error": "Edits is closed, and it is not allowed to open by itself. Ask the person to open Edits." }).to_string();
        }
    }
    // The agent's two helpers that are not Edits tools.
    if tool == "__folders" {
        // The folders and, since 2026-11-11, the person's own way with
        // videos, so every Edits job cuts the way they do.
        // The job's goal rides along so its own footage is the one listed in full.
        let goal = args.get("goal").and_then(|v| v.as_str()).unwrap_or("");
        // Clips a job was asked to cut are not news later.
        crate::clips_watch::asked_for(storage, goal);
        return serde_json::json!({ "text": format!("{}\n{}", folders_line(goal), way_line(storage)) }).to_string();
    }
    // A study job's result: rules learned from the person's own cut, kept
    // as video instructions (Memory > How you work, "How you make videos")
    // and read back by every later job: a skill learned from their own
    // edit.
    if tool == "__learned" {
        let list = |key: &str| -> Vec<String> {
            args.get(key).and_then(|l| l.as_array()).map(|a| a.iter().filter_map(|v| v.as_str()).map(|t| t.trim().to_string()).collect()).unwrap_or_default()
        };
        let lines: Vec<String> = list("lines").into_iter().filter(|t| t.len() >= 12).collect();
        let drop = list("drop");
        if lines.is_empty() && drop.is_empty() {
            return serde_json::json!({ "error": "lines must be a list of sentences; drop, a list of the tags of old lines they replace." }).to_string();
        }
        let have: Vec<(String, String)> = storage.list_instructions("video").into_iter().map(|i| (i.id, i.text)).collect();
        let (gone, add, held) = learn_plan(&have, &lines, &drop);
        for id in &gone {
            storage.remove_instruction(id);
        }
        for line in &add {
            storage.add_instruction("video", line);
        }
        println!("[edits] learned {} line(s) from the person's own cut ({} already there, {} old taken out, {} held)", add.len(), lines.len() - add.len(), gone.len(), held);
        return serde_json::json!({ "text": format!(
            "Saved {} line(s) under How you make videos; {} already there; {} old line(s) taken out{}.\n{}",
            add.len(),
            lines.len() - add.len(),
            gone.len(),
            if held > 0 { format!("; {held} kept because they are the person's own words") } else { String::new() },
            way_line(storage)
        ) }).to_string();
    }
    if tool == "__tools" {
        return match tool_lines() {
            Ok(lines) => {
                println!("[edits] tools listed: {} ({})", lines.len(), lines.iter().map(|l| l.split('(').next().unwrap_or("")).collect::<Vec<_>>().join(" "));
                serde_json::json!({ "text": lines.join("\n") }).to_string()
            }
            Err(e) => serde_json::json!({ "error": e }).to_string(),
        };
    }
    if tool == "__tool" {
        let name = args.get("name").and_then(|n| n.as_str()).unwrap_or("");
        return match tool_detail(name) {
            Ok(text) => serde_json::json!({ "text": text }).to_string(),
            Err(e) => serde_json::json!({ "error": e }).to_string(),
        };
    }
    match call(tool, args) {
        Ok(a) => {
            // What each call came to (never the pictures): the only record
            // of a run this side of the Worker.
            println!(
                "[edits] {tool} {} -> {}{}: {}",
                args.to_string().chars().take(160).collect::<String>(),
                if a.is_error { "ERROR" } else { "ok" },
                if a.images.is_empty() { String::new() } else { format!(" +{} picture(s)", a.images.len()) },
                a.text.replace('\n', " ").chars().take(200).collect::<String>()
            );
            let mut v = serde_json::json!({ "text": packed(&a.text), "is_error": a.is_error });
            if !a.images.is_empty() {
                let mut total = 0usize;
                let kept: Vec<serde_json::Value> = a
                    .images
                    .into_iter()
                    .take(6)
                    .take_while(|i| {
                        total += i.b64.len();
                        total < ANSWER_MAX
                    })
                    .map(|i| serde_json::json!({ "mime": i.mime, "b64": i.b64 }))
                    .collect();
                v["images"] = serde_json::Value::Array(kept);
            }
            v.to_string()
        }
        Err(e) => {
            println!("[edits] {tool}: {e}");
            serde_json::json!({ "error": e }).to_string()
        }
    }
}

// ---- Commands -----------------------------------------------------------------

#[derive(serde::Serialize)]
pub struct EditsStatus {
    pub connected: bool,
    pub running: bool,
    pub server: bool,
    pub auto_open: bool,
    pub clips_dir: String,
    pub exports_dir: String,
    /// The screen Edits is on (home, editor, loading), when it answers.
    pub screen: Option<String>,
    pub tools: Option<usize>,
    pub trouble: Option<String>,
}

#[tauri::command(async)]
pub fn edits_status(storage: tauri::State<Storage>) -> EditsStatus {
    ensure_dirs();
    let connected = connected();
    let server = connected && server_up();
    let (mut screen, mut tools, mut trouble) = (None, None, None);
    if server {
        match call("appState", &serde_json::json!({})) {
            Ok(a) if !a.is_error => {
                screen = serde_json::from_str::<serde_json::Value>(&a.text).ok().and_then(|v| v.get("screen").and_then(|s| s.as_str()).map(str::to_string)).or_else(|| Some(a.text.chars().take(40).collect()));
            }
            Ok(a) => trouble = Some(a.text),
            Err(e) => trouble = Some(e),
        }
        tools = tool_lines().ok().map(|l| l.len());
    }
    EditsStatus {
        connected,
        running: running(),
        server,
        auto_open: auto_open(&storage),
        clips_dir: clips_dir().display().to_string(),
        exports_dir: exports_dir().display().to_string(),
        screen,
        tools,
        trouble,
    }
}

/// Keeps the token after one call proves it works.
#[tauri::command(async)]
pub fn connect_edits(token: String) -> Result<EditsStatusLite, String> {
    let token = token.trim().to_string();
    if token.len() < 16 {
        return Err("That doesn't look like Edits' access token. Copy it from Edits > Settings > Automation.".into());
    }
    if !server_up() && !launch() {
        return Err("Edits isn't running, or its automation server is off. Open Edits, switch on Enable Automation Server, and try again.".into());
    }
    crate::keychain::set_item(&account_for(crate::storage::build_env()), &token)?;
    match call("appState", &serde_json::json!({})) {
        Ok(a) if !a.is_error => {
            ensure_dirs();
            println!("[edits] connected");
            Ok(EditsStatusLite { screen: a.text.chars().take(80).collect() })
        }
        Ok(a) => {
            crate::keychain::delete_item(&account_for(crate::storage::build_env()));
            Err(a.text)
        }
        Err(e) => {
            crate::keychain::delete_item(&account_for(crate::storage::build_env()));
            Err(e)
        }
    }
}

#[derive(serde::Serialize)]
pub struct EditsStatusLite {
    pub screen: String,
}

#[tauri::command(async)]
pub fn disconnect_edits() {
    crate::keychain::delete_item(&account_for(crate::storage::build_env()));
}

#[tauri::command(async)]
pub fn set_edits_auto_open(storage: tauri::State<Storage>, on: bool) {
    storage.set_string_setting(AUTO_OPEN, if on { "on" } else { "off" });
}

/// "Open Edits" on the agent's card: the app to the front.
#[tauri::command(async)]
pub fn open_edits() {
    #[cfg(not(windows))]
    let _ = std::process::Command::new("open").args(["-b", BUNDLE]).status();
    #[cfg(windows)]
    println!("[edits] there is no Edits app on Windows to open");
}

#[tauri::command(async)]
pub fn reveal_edits_clips() {
    ensure_dirs();
    #[cfg(not(windows))]
    let _ = std::process::Command::new("open").arg(clips_dir()).status();
    #[cfg(windows)]
    let _ = crate::win_shell::open(&clips_dir().to_string_lossy());
}

/// Bring-ins under way: the new-clips watcher stays quiet meanwhile, so
/// clips given on the chat are never offered a second time.
static BRINGING_IN: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

pub(crate) fn bringing_in() -> bool {
    BRINGING_IN.load(std::sync::atomic::Ordering::SeqCst) > 0
}

/// Clips dropped on the chat or picked from the Mac: brought into the
/// Clips folder, and what arrived said back. `agent` is the chat they
/// were given on: that agent hears about new clips from then on.
#[tauri::command(async)]
pub fn edits_bring_in(app: tauri::AppHandle, storage: tauri::State<Storage>, paths: Vec<String>, agent: Option<String>) -> Result<BroughtIn, String> {
    use std::sync::atomic::Ordering::SeqCst;
    use tauri::Emitter;
    struct Held;
    impl Drop for Held {
        fn drop(&mut self) {
            BRINGING_IN.fetch_sub(1, SeqCst);
        }
    }
    ensure_dirs();
    BRINGING_IN.fetch_add(1, SeqCst);
    let _held = Held;
    let got = bring_in_with(&clips_dir(), &paths.iter().map(PathBuf::from).collect::<Vec<_>>(), &mut |n| {
        let _ = app.emit("edits-bringing-in", n);
    })?;
    crate::clips_watch::given(&storage, &got.folder, agent.as_deref());
    Ok(got)
}

/// "Choose clips on this Mac": the Mac's own file window, for
/// videos or the folder that holds them. It opens in this app, so what
/// the person picks is theirs to give and nothing else is read.
#[tauri::command(async)]
pub fn edits_choose_clips(app: tauri::AppHandle) -> Vec<String> {
    // Windows' own file window, for videos, as many as the person picks.
    // It cannot offer files and folders in one window as the Mac's does;
    // it offers the videos, and a folder can still be dropped on the chat.
    #[cfg(windows)]
    {
        let _ = app;
        return crate::win_shell::choose(crate::win_shell::Choose::Files("Videos", &VIDEO), "Choose clips").unwrap_or_else(|e| {
            println!("[edits] {e}");
            Vec::new()
        });
    }
    #[cfg(not(windows))]
    {
    let (tx, rx) = std::sync::mpsc::channel();
    if app.run_on_main_thread(move || drop(tx.send(choose_panel()))).is_err() {
        return Vec::new();
    }
    // The window is open for as long as the person takes.
    crate::rt::block_on(async move { rx.recv().unwrap_or_default() })
    }
}

#[cfg(target_os = "macos")]
fn choose_panel() -> Vec<String> {
    use objc2_app_kit::{NSModalResponseOK, NSOpenPanel};
    use objc2_foundation::{MainThreadMarker, NSArray, NSString};
    let Some(mtm) = MainThreadMarker::new() else { return Vec::new() };
    // AppKit throws Objective-C exceptions, and one uncaught ends the app.
    let picked = objc2::exception::catch(std::panic::AssertUnwindSafe(|| {
        let panel = NSOpenPanel::openPanel(mtm);
        panel.setCanChooseFiles(true);
        panel.setCanChooseDirectories(true);
        panel.setAllowsMultipleSelection(true);
        // Only videos can be picked; a failure here just leaves every file pickable.
        let _ = objc2::exception::catch(std::panic::AssertUnwindSafe(|| {
            let kinds: Vec<_> = VIDEO.iter().map(|x| NSString::from_str(x)).collect();
            #[allow(deprecated)]
            panel.setAllowedFileTypes(Some(&NSArray::from_retained_slice(&kinds)));
        }));
        if panel.runModal() != NSModalResponseOK {
            return Vec::new();
        }
        panel.URLs().iter().filter_map(|u| u.path()).map(|p| p.to_string()).collect()
    }));
    picked.unwrap_or_else(|e| {
        println!("[edits] the file window threw: {}", e.map(|e| format!("{e:?}")).unwrap_or_else(|| "unknown exception".into()));
        Vec::new()
    })
}

/// Every clip's path from the Clips folder with its size, for the
/// new-clips watcher: no file is opened.
pub(crate) fn clip_sizes() -> Vec<(String, u64)> {
    let mut found = Vec::new();
    videos_under(&clips_dir(), "", CLIPS_DEPTH, &mut found);
    found.into_iter().map(|(rel, p)| (rel, std::fs::metadata(&p).map(|m| m.len()).unwrap_or(0))).collect()
}

/// One set of clips as the chat says it: a folder's, or the named clips
/// in no folder.
pub(crate) fn set_facts(folder: &str, names: &[String]) -> Option<BroughtIn> {
    facts_in(&clips_dir(), folder, names)
}

fn facts_in(root: &Path, folder: &str, names: &[String]) -> Option<BroughtIn> {
    let groups = footage_in(root);
    let clips: Vec<Clip> = groups.iter().find(|(f, _)| f == folder)?.1.iter().filter(|c| !folder.is_empty() || names.contains(&c.rel)).cloned().collect();
    if clips.is_empty() {
        return None;
    }
    Some(BroughtIn { folder: folder.to_string(), clips: clips.len(), about: length_label(&clips).trim_start_matches(", ").to_string(), recorded: recorded_label(&clips) })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_study_takes_out_the_lines_its_new_ones_replace_and_never_the_persons_words() {
        let have = vec![
            ("b5e1aaaa-0000".to_string(), "Instagram reel: captions sit at y 0.75.".to_string()),
            ("b5e1bbbb-0000".to_string(), "Instagram reel: the screen covers 64% of the piece.".to_string()),
            ("93d0cccc-0000".to_string(), format!("{OWN_WORDS} Change the captions to yellow")),
            ("7a11dddd-0000".to_string(), "Instagram reel: you open on the result line.".to_string()),
        ];
        let ids: Vec<String> = have.iter().map(|(id, _)| id.clone()).collect();
        // Two ids that begin alike get longer tags, so a tag names one line.
        assert_eq!(way_tags(&ids), vec!["b5e1aaaa", "b5e1bbbb", "93d0", "7a11"]);
        let lines = vec!["Instagram reel: captions sit at y 0.85.".to_string(), "Instagram reel: you open on the result line.".to_string(), "Instagram reel: captions sit at y 0.85.".to_string()];
        let (gone, add, held) = learn_plan(&have, &lines, &["[B5E1AAAA]".to_string(), "93d0".to_string(), "none".to_string()]);
        assert_eq!(gone, vec!["b5e1aaaa-0000"]);
        assert_eq!(add, vec!["Instagram reel: captions sit at y 0.85."]);
        assert_eq!(held, 1);
        // A line dropped and sent again in the same save is written again.
        let (gone, add, _) = learn_plan(&have, &["Instagram reel: you open on the result line.".to_string()], &["7a11".to_string()]);
        assert_eq!((gone.len(), add.len()), (1, 1));
    }

    #[test]
    fn a_long_answer_reaches_the_agent_whole() {
        let words: Vec<serde_json::Value> = (0..900).map(|i| serde_json::json!({ "start": i as f64 * 0.25, "end": i as f64 * 0.25 + 0.2, "text": "word" })).collect();
        let spread = serde_json::to_string_pretty(&serde_json::json!({ "ok": true, "words": words })).unwrap();
        assert!(spread.len() > 40_000);
        let got: serde_json::Value = serde_json::from_str(&packed(&spread)).expect("still a whole answer");
        assert_eq!(got["words"].as_array().unwrap().len(), 900);
        assert_eq!(packed("not json at all"), "not json at all");
    }

    /// A small movie file: its header says when it was recorded (seconds
    /// from 1970) and how long it runs.
    fn movie(path: &Path, recorded: u64, seconds: u32, long_header: bool, header_last: bool) {
        let made = recorded + 2_082_844_800;
        let mut mvhd = Vec::new();
        if long_header {
            mvhd.extend([1u8, 0, 0, 0]);
            mvhd.extend(made.to_be_bytes());
            mvhd.extend(made.to_be_bytes());
            mvhd.extend(600u32.to_be_bytes());
            mvhd.extend((seconds as u64 * 600).to_be_bytes());
        } else {
            mvhd.extend([0u8, 0, 0, 0]);
            mvhd.extend((made as u32).to_be_bytes());
            mvhd.extend((made as u32).to_be_bytes());
            mvhd.extend(600u32.to_be_bytes());
            mvhd.extend((seconds * 600).to_be_bytes());
        }
        mvhd.extend([0u8; 16]);
        let boxed = |kind: &[u8; 4], body: &[u8]| [&((body.len() as u32 + 8).to_be_bytes())[..], kind, body].concat();
        let moov = boxed(b"moov", &boxed(b"mvhd", &mvhd));
        let ftyp = boxed(b"ftyp", b"qt  \0\0\0\0");
        // The picture itself, with a 64-bit size as long clips carry.
        let mdat = [&1u32.to_be_bytes()[..], b"mdat", &24u64.to_be_bytes(), &[7u8; 8]].concat();
        let bytes = if header_last { [ftyp, mdat, moov].concat() } else { [ftyp, moov, mdat].concat() };
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, bytes).unwrap();
    }

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("sj-edits-{name}-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    const DAY: u64 = 86_400;
    // 8 Nov 2026, midday UTC: the same calendar day in every time zone a test runs in.
    const NOV_8: u64 = 1_794_139_200;

    #[test]
    fn a_clip_says_when_it_was_recorded_and_how_long_it_runs() {
        let dir = scratch("facts");
        for (name, long_header, header_last) in [("a.mov", false, false), ("b.mov", true, false), ("c.mp4", false, true), ("d.mov", true, true)] {
            let p = dir.join(name);
            movie(&p, NOV_8, 25, long_header, header_last);
            assert_eq!(movie_facts(&p), (Some(NOV_8 as i64 * 1000), Some(25.0)), "{name}");
        }
        // Not a movie, cut short, or a size that runs past the file: no facts, no panic.
        std::fs::write(dir.join("e.mov"), b"not a movie at all").unwrap();
        std::fs::write(dir.join("f.mov"), [0u8, 0, 0, 200, b'm', b'o', b'o', b'v', 1, 2]).unwrap();
        std::fs::write(dir.join("g.mov"), b"").unwrap();
        for name in ["e.mov", "f.mov", "g.mov", "missing.mov"] {
            assert_eq!(movie_facts(&dir.join(name)), (None, None), "{name}");
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn footage_is_read_by_folder_in_the_order_it_was_recorded_however_deep() {
        let root = scratch("footage");
        // Written in the wrong order on purpose: the file dates say c, a, b.
        movie(&root.join("Trip/b.mov"), NOV_8 + 120, 30, false, false);
        movie(&root.join("Trip/a.MOV"), NOV_8 + 60, 40, false, true);
        movie(&root.join("Trip/phone/DCIM/c.mp4"), NOV_8, 50, true, false);
        movie(&root.join("Launch/one.mov"), NOV_8 + 2 * DAY, 10, false, false);
        movie(&root.join("loose.mov"), NOV_8 - 5 * DAY, 5, false, false);
        movie(&root.join(".hidden/x.mov"), NOV_8, 5, false, false);
        std::fs::write(root.join("Trip/notes.txt"), b"x").unwrap();

        let groups = footage_in(&root);
        let folders: Vec<&str> = groups.iter().map(|(f, _)| f.as_str()).collect();
        assert_eq!(folders, ["Launch", "Trip", ""], "newest footage first");
        let trip: Vec<&str> = groups[1].1.iter().map(|c| c.rel.as_str()).collect();
        assert_eq!(trip, ["Trip/phone/DCIM/c.mp4", "Trip/a.MOV", "Trip/b.mov"]);
        assert_eq!(clip_files_in(&root).len(), 5);

        let line = clips_line_for(&root, &groups, "");
        assert!(line.starts_with(&format!("CLIPS FOLDER {} (5): ", root.display())), "{line}");
        assert!(line.contains("- folder \"Trip\" (3 clips, about 2 min, recorded 8 Nov), in the order recorded: Trip/phone/DCIM/c.mp4, Trip/a.MOV, Trip/b.mov"), "{line}");
        assert!(line.contains("- in no folder (1 clip, about 5 sec, recorded 3 Nov), in the order recorded: loose.mov"), "{line}");
        assert!(line.contains("\nEXPORTS FOLDER "), "{line}");

        let chat = footage_line(&groups);
        assert_eq!(chat, "FOOTAGE on this Mac, newest first, a folder for each video: folder \"Launch\" (1 clip, about 10 sec, recorded 10 Nov); folder \"Trip\" (3 clips, about 2 min, recorded 8 Nov); in no folder (1 clip, about 5 sec, recorded 3 Nov).");
        assert_eq!(footage_line(&[]), "FOOTAGE: none on this Mac yet.");
        assert!(clips_line_for(&root, &[], "").contains("(0): empty\n"));
        // A goal that names a folder, or one of its clips: that footage clip by clip, the rest counted.
        for goal in ["A 60 second reel from the clips in the folder \"trip\"", "Cut a reel from a.mov and b.mov"] {
            let line = clips_line_for(&root, &groups, goal);
            assert!(line.contains("- folder \"Trip\" (3 clips, about 2 min, recorded 8 Nov), in the order recorded: Trip/phone/DCIM/c.mp4, Trip/a.MOV, Trip/b.mov"), "{line}");
            assert!(line.contains("- folder \"Launch\" (1 clip, about 10 sec, recorded 10 Nov): another video's clips, not listed"), "{line}");
            assert!(line.contains("- in no folder (1 clip, about 5 sec, recorded 3 Nov): another video's clips, not listed"), "{line}");
            assert!(line.starts_with(&format!("CLIPS FOLDER {} (5): ", root.display())), "{line}");
        }
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn a_dropped_folder_keeps_its_name_and_a_second_drop_copies_nothing() {
        let root = scratch("bring-root");
        let from = scratch("bring-from");
        movie(&from.join("Dream Video/IMG_1.mov"), NOV_8, 60, false, false);
        movie(&from.join("Dream Video/takes/IMG_2.MOV"), NOV_8 + 60, 480, false, true);
        std::fs::write(from.join("Dream Video/script.txt"), b"x").unwrap();

        let got = bring_in_to(&root, &[from.join("Dream Video")]).unwrap();
        assert_eq!((got.folder.as_str(), got.clips, got.about.as_str(), got.recorded.as_str()), ("Dream Video", 2, "about 9 min", "8 Nov"));
        assert!(root.join("Dream Video/IMG_1.mov").is_file() && root.join("Dream Video/takes/IMG_2.MOV").is_file());
        assert!(!root.join("Dream Video/script.txt").exists(), "only videos come in");
        assert!(from.join("Dream Video/IMG_1.mov").is_file(), "the person's own files stay where they were");

        // The same folder again: same place, nothing new.
        let made = modified_ms(&root.join("Dream Video/IMG_1.mov"));
        let again = bring_in_to(&root, &[from.join("Dream Video")]).unwrap();
        assert_eq!((again.folder.as_str(), again.clips), ("Dream Video", 2));
        assert_eq!(modified_ms(&root.join("Dream Video/IMG_1.mov")), made);
        assert_eq!(std::fs::read_dir(&root).unwrap().count(), 1);

        // A clip added to the folder since then joins the others.
        movie(&from.join("Dream Video/IMG_3.mov"), NOV_8 + 120, 30, false, false);
        assert_eq!(bring_in_to(&root, &[from.join("Dream Video")]).unwrap().clips, 3);

        // Another folder of the same name with a different IMG_1: its own folder, nothing written over.
        let other = scratch("bring-other");
        movie(&other.join("Dream Video/IMG_1.mov"), NOV_8 + 9 * DAY, 60, true, false);
        let second = bring_in_to(&root, &[other.join("Dream Video")]).unwrap();
        assert_eq!((second.folder.as_str(), second.clips), ("Dream Video 2", 1));
        assert_eq!(movie_facts(&root.join("Dream Video/IMG_1.mov")).0, Some(NOV_8 as i64 * 1000));

        // A folder already in Clips is read where it is.
        let here = bring_in_to(&root, &[root.join("Dream Video")]).unwrap();
        assert_eq!((here.folder.as_str(), here.clips), ("Dream Video", 3));
        assert_eq!(std::fs::read_dir(&root).unwrap().count(), 2);
        for d in [root, from, other] {
            let _ = std::fs::remove_dir_all(d);
        }
    }

    #[test]
    fn loose_clips_get_a_folder_named_by_the_day_and_no_video_says_so() {
        let root = scratch("loose-root");
        let from = scratch("loose-from");
        movie(&from.join("b.mov"), NOV_8 + 300, 20, false, false);
        movie(&from.join("a.mp4"), NOV_8, 20, false, false);
        std::fs::write(from.join("song.mp3"), b"x").unwrap();

        let got = bring_in_to(&root, &[from.join("b.mov"), from.join("a.mp4"), from.join("song.mp3")]).unwrap();
        assert_eq!((got.folder.as_str(), got.clips, got.about.as_str()), ("Clips 8 Nov", 2, "about 40 sec"));
        assert!(root.join("Clips 8 Nov/a.mp4").is_file() && root.join("Clips 8 Nov/b.mov").is_file());
        // Nothing half-copied is left behind.
        assert!(std::fs::read_dir(root.join("Clips 8 Nov")).unwrap().flatten().all(|e| !e.file_name().to_string_lossy().starts_with('.')));

        let none = bring_in_to(&root, &[from.join("song.mp3"), from.join("gone.mov")]).unwrap_err();
        assert!(none.starts_with("No video was found"), "{none}");
        assert!(bring_in_to(&root, &[]).is_err());

        // The chat hears the count before anything is copied.
        let mut told = Vec::new();
        bring_in_with(&root, &[from.join("b.mov"), from.join("a.mp4")], &mut |n| told.push(n)).unwrap();
        assert_eq!(told, vec![2]);

        // What the new-clips watcher says of a folder, and of clips in none.
        movie(&root.join("IMG_9.mov"), NOV_8 + DAY, 58, false, false);
        let loose = facts_in(&root, "", &["IMG_9.mov".to_string()]).unwrap();
        assert_eq!((loose.clips, loose.about.as_str(), loose.recorded.as_str()), (1, "about 58 sec", "9 Nov"));
        assert!(facts_in(&root, "", &[]).is_none());
        assert_eq!(facts_in(&root, "Clips 8 Nov", &[]).unwrap().clips, 2);
        for d in [root, from] {
            let _ = std::fs::remove_dir_all(d);
        }
    }

    #[test]
    fn each_build_keeps_its_own_token_and_folders_sit_in_movies() {
        assert_eq!(account_for(None), "edits-token");
        assert_eq!(account_for(Some("staging")), "edits-token.staging");
        assert!(clips_dir().ends_with("Movies/Smart Jelly/Clips"));
        assert!(exports_dir().ends_with("Movies/Smart Jelly/Exports"));
    }

    #[test]
    fn an_mcp_answer_is_read_from_json_or_an_event_stream() {
        let plain = r#"{"jsonrpc":"2.0","id":2,"result":{"content":[{"type":"text","text":"{\"screen\":\"home\"}"}]}}"#;
        assert_eq!(mcp_body(plain).unwrap()["result"]["content"][0]["text"], "{\"screen\":\"home\"}");
        let sse = "event: message\ndata: {\"jsonrpc\":\"2.0\",\"id\":2,\"result\":{\"content\":[]}}\n\n";
        assert!(mcp_body(sse).unwrap()["result"]["content"].as_array().is_some());
        assert!(mcp_body("").is_none());
    }
}
