//! Settings › Connected apps: From your AI apps.
//!
//! * Skills: the person's own SKILL.md folders in Claude Code, Codex and
//!   Cursor, the same one found twice kept once. They are kept on this
//!   computer for Memory › Skills, and handed to the person's agents
//!   (`/v1/agents/your-skills`), which may follow one like another agent's.
//! * Tools: what they connected in those apps, brought into Connectors
//!   switched off (`connectors::add_brought`); keys go to the Keychain.
//!
//! Only what exists on this computer is read. Nothing here prints a key, a path or a file's words.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha2::Digest;
use tauri::{AppHandle, Emitter, Manager};

use crate::storage::Storage;

/// The skills brought in, as kept on this computer.
const SKILLS_KEY: &str = "brought_skills";
/// Whether the agents have the current set ("1"), else it is sent again.
const SKILLS_SENT_KEY: &str = "brought_skills_sent";
/// What the last "Bring them in" did, for the card's done state.
const DONE_KEY: &str = "brought_in_done";
const SKILL_FILE_MAX: u64 = 256 * 1024;
const SKILL_TEXT_MAX: usize = 16_000;

/// The computer, as people say it.
fn here() -> &'static str {
    crate::os_words::here()
}

fn home() -> PathBuf {
    dirs::home_dir().unwrap_or_else(|| PathBuf::from("/"))
}

fn codex_home() -> PathBuf {
    std::env::var_os("CODEX_HOME").map(PathBuf::from).unwrap_or_else(|| home().join(".codex"))
}

fn one_line(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn now_ms() -> i64 {
    crate::jobs::now_ms()
}

/// "A, B and C".
pub(crate) fn and_list(items: &[String]) -> String {
    match items.len() {
        0 => String::new(),
        1 => items[0].clone(),
        n => format!("{} and {}", items[..n - 1].join(", "), items[n - 1]),
    }
}

fn hash_hex(s: &str) -> String {
    sha2::Sha256::digest(s.as_bytes()).iter().map(|b| format!("{b:02x}")).collect()
}

// ---- skills ------------------------------------------------------------------------------------------

/// One skill of the person's own, from another AI app.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct BroughtSkill {
    pub id: String,
    pub title: String,
    /// What it is for, from its description.
    pub when: String,
    pub text: String,
    /// The apps it was found in, first first.
    pub from: Vec<String>,
    pub updated_ms: i64,
}

/// A field of a SKILL.md's frontmatter: a plain or quoted value, or a
/// folded one on the lines under it.
pub(crate) fn front(md: &str, key: &str) -> String {
    let md = md.trim_start_matches('\u{feff}');
    let Some(rest) = md.strip_prefix("---") else { return String::new() };
    let head = rest.split("\n---").next().unwrap_or("");
    let lines: Vec<&str> = head.lines().collect();
    for (i, l) in lines.iter().enumerate() {
        let Some(v) = l.strip_prefix(&format!("{key}:")) else { continue };
        let v = v.trim();
        if v.is_empty() || v == ">" || v == "|" || v == ">-" || v == "|-" {
            let more: Vec<&str> = lines[i + 1..].iter().take_while(|x| x.starts_with(' ') || x.starts_with('\t')).map(|x| x.trim()).collect();
            return more.join(" ");
        }
        return match v.strip_prefix('"').and_then(|x| x.strip_suffix('"')).or_else(|| v.strip_prefix('\'').and_then(|x| x.strip_suffix('\''))) {
            Some(inner) => inner.replace("\\\"", "\"").replace("\\\\", "\\"),
            None => v.to_string(),
        };
    }
    String::new()
}

/// The file without its frontmatter.
pub(crate) fn body_of(md: &str) -> String {
    let md = md.trim_start_matches('\u{feff}');
    match md.strip_prefix("---") {
        Some(rest) => rest.find("\n---").map(|i| rest[i + 4..].trim_start_matches(['-', '\r']).trim().to_string()).unwrap_or_else(|| md.trim().to_string()),
        None => md.trim().to_string(),
    }
}

/// "find-skills" as a person reads it: "Find skills".
pub(crate) fn in_words(name: &str) -> String {
    let t = one_line(&name.replace(['-', '_'], " "));
    let mut c = t.chars();
    match c.next() {
        Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
        None => String::new(),
    }
}

/// One SKILL.md as a skill, or None when it holds nothing to follow.
pub(crate) fn skill_of(folder: &str, md: &str, app: &str) -> Option<BroughtSkill> {
    let body = body_of(md);
    if body.chars().count() < 20 {
        return None;
    }
    let name = front(md, "name");
    let title: String = in_words(if name.trim().is_empty() { folder } else { name.trim() }).chars().take(80).collect();
    if title.is_empty() {
        return None;
    }
    let when: String = one_line(&front(md, "description")).chars().take(200).collect();
    Some(BroughtSkill {
        id: format!("imp-{}", &hash_hex(&format!("{}|{app}", title.to_lowercase()))[..12]),
        title: title.clone(),
        when: if when.is_empty() { title } else { when },
        text: body.chars().take(SKILL_TEXT_MAX).collect(),
        from: vec![app.to_string()],
        updated_ms: 0,
    })
}

/// Where each app keeps the person's own skills: one folder per skill.
fn skill_roots() -> Vec<(&'static str, PathBuf)> {
    vec![("Claude Code", home().join(".claude").join("skills")), ("Codex", codex_home().join("skills")), ("Cursor", home().join(".cursor").join("skills"))]
}

/// The skill folders in one root: `<root>/<name>/SKILL.md`, hidden ones
/// (an app's own) left out.
fn skill_files(root: &Path) -> Vec<(String, PathBuf, i64)> {
    let Ok(dir) = std::fs::read_dir(root) else { return Vec::new() };
    let mut out: Vec<(String, PathBuf, i64)> = dir
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().to_string();
            let file = e.path().join("SKILL.md");
            let meta = std::fs::metadata(&file).ok().filter(|m| m.is_file() && m.len() <= SKILL_FILE_MAX)?;
            let ms = meta.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_millis() as i64).unwrap_or(0);
            (!name.starts_with('.')).then_some((name, file, ms))
        })
        .collect();
    out.sort();
    out
}

/// The same skill found in several apps is kept once, naming each app.
pub(crate) fn dedupe_skills(found: Vec<BroughtSkill>) -> Vec<BroughtSkill> {
    let mut out: Vec<BroughtSkill> = Vec::new();
    for s in found {
        let same = |x: &BroughtSkill| x.text.trim() == s.text.trim() && x.title.eq_ignore_ascii_case(&s.title);
        if let Some(x) = out.iter_mut().find(|x| same(x)) {
            for a in &s.from {
                if !x.from.contains(a) {
                    x.from.push(a.clone());
                }
            }
            x.updated_ms = x.updated_ms.max(s.updated_ms);
        } else if !out.iter().any(|x| x.id == s.id) {
            out.push(s);
        }
    }
    out
}

fn found_skills() -> Vec<BroughtSkill> {
    let mut all = Vec::new();
    for (app, root) in skill_roots() {
        for (folder, file, ms) in skill_files(&root) {
            if let Some(mut s) = std::fs::read_to_string(&file).ok().and_then(|md| skill_of(&folder, &md, app)) {
                s.updated_ms = ms;
                all.push(s);
            }
        }
    }
    dedupe_skills(all)
}

/// The skills brought in, kept on this computer.
pub fn kept_skills(storage: &Storage) -> Vec<BroughtSkill> {
    serde_json::from_str(&storage.get_string_setting(SKILLS_KEY, "[]")).unwrap_or_default()
}

// ---- tools -------------------------------------------------------------------------------------------

/// Whether a tool is Smart Jelly itself (it is in those apps' lists too).
fn is_jelly(name: &str, v: &serde_json::Value) -> bool {
    let n = name.to_lowercase();
    let cmd = v.get("command").and_then(|c| c.as_str()).unwrap_or("").to_lowercase();
    let url = v.get("url").and_then(|c| c.as_str()).unwrap_or("").to_lowercase();
    n.contains("smart-jelly") || n.contains("smart jelly") || n.contains("jellysync") || cmd.contains("jellysync") || cmd.contains("smart jelly") || url.contains("smartjelly")
}

fn string_map(v: Option<&serde_json::Value>) -> HashMap<String, String> {
    v.and_then(|m| m.as_object()).map(|m| m.iter().filter_map(|(k, x)| x.as_str().map(|s| (k.clone(), s.to_string()))).collect()).unwrap_or_default()
}

/// One entry of an app's tool list as a brought tool, or None when it is
/// not one Smart Jelly can use from this computer: a program that is not
/// here, an address that is not secure, or the older streaming kind.
pub(crate) fn tool_of(name: &str, v: &serde_json::Value, app: &str, base: &Path) -> Option<crate::connectors::Brought> {
    if is_jelly(name, v) || v.get("disabled").and_then(|d| d.as_bool()) == Some(true) || v.get("enabled").and_then(|d| d.as_bool()) == Some(false) {
        return None;
    }
    let kind = v.get("type").or_else(|| v.get("transport")).and_then(|t| t.as_str()).unwrap_or("").to_lowercase();
    let keys = crate::connectors::Keys { env: string_map(v.get("env")), headers: string_map(v.get("headers").or_else(|| v.get("http_headers"))) };
    if let Some(url) = v.get("url").or_else(|| v.get("serverUrl")).and_then(|u| u.as_str()) {
        if kind == "sse" {
            return None;
        }
        let parsed = reqwest::Url::parse(url.trim()).ok()?;
        let local = matches!(parsed.host_str(), Some("127.0.0.1") | Some("localhost"));
        if parsed.scheme() != "https" && !local {
            return None;
        }
        return Some(crate::connectors::Brought { name: name.to_string(), from: app.to_string(), url: url.trim().to_string(), keys, ..Default::default() });
    }
    let command = v.get("command").and_then(|c| c.as_str())?;
    let program = crate::connectors::find_program(command, Some(base))?;
    let args = v.get("args").and_then(|a| a.as_array()).map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect()).unwrap_or_default();
    Some(crate::connectors::Brought { name: name.to_string(), from: app.to_string(), command: program.to_string_lossy().to_string(), args, keys, ..Default::default() })
}

/// A TOML string, unquoted: "a", 'a', or a bare word.
fn toml_str(v: &str) -> Option<String> {
    let v = v.trim();
    if let Some(inner) = v.strip_prefix('"').and_then(|x| x.strip_suffix('"')) {
        return Some(inner.replace("\\\"", "\"").replace("\\\\", "\\"));
    }
    if let Some(inner) = v.strip_prefix('\'').and_then(|x| x.strip_suffix('\'')) {
        return Some(inner.to_string());
    }
    None
}

/// Splits "a", "b, c" at the commas outside quotes.
fn toml_items(inner: &str) -> Vec<String> {
    let (mut out, mut cur, mut q) = (Vec::new(), String::new(), None::<char>);
    for ch in inner.chars() {
        match (q, ch) {
            (None, '"' | '\'') => {
                q = Some(ch);
                cur.push(ch);
            }
            (Some(open), c) if c == open => {
                q = None;
                cur.push(c);
            }
            (None, ',') => out.push(std::mem::take(&mut cur)),
            _ => cur.push(ch),
        }
    }
    out.push(cur);
    out.into_iter().map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect()
}

/// Codex's tool list out of its config.toml: each `[mcp_servers.NAME]`
/// with its command, args, url, env and headers, as JSON like the other
/// apps' lists. Only what that section needs is read.
pub(crate) fn codex_tools(toml: &str) -> Vec<(String, serde_json::Value)> {
    let mut out: Vec<(String, serde_json::Value)> = Vec::new();
    let mut at: Option<(usize, Option<String>)> = None;
    for raw in toml.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some(sec) = line.strip_prefix('[').and_then(|x| x.strip_suffix(']')) {
            at = None;
            let Some(rest) = sec.trim().strip_prefix("mcp_servers.") else { continue };
            let (name, sub) = match rest.split_once('.') {
                Some((n, s)) => (n.trim_matches('"').to_string(), Some(s.to_string())),
                None => (rest.trim_matches('"').to_string(), None),
            };
            let i = match out.iter().position(|(n, _)| *n == name) {
                Some(i) => i,
                None => {
                    out.push((name, serde_json::json!({})));
                    out.len() - 1
                }
            };
            at = Some((i, sub));
            continue;
        }
        let Some((i, sub)) = at.as_ref() else { continue };
        let Some((k, v)) = line.split_once('=') else { continue };
        let (k, v) = (k.trim().trim_matches('"'), v.trim());
        let entry = &mut out[*i].1;
        match sub.as_deref() {
            Some(table @ ("env" | "http_headers" | "headers")) => {
                if let Some(s) = toml_str(v) {
                    let key = if table == "env" { "env" } else { "headers" };
                    entry[key][k] = serde_json::json!(s);
                }
            }
            Some(_) => {}
            None => {
                if let Some(s) = toml_str(v) {
                    entry[k] = serde_json::json!(s);
                } else if let Some(inner) = v.strip_prefix('[').and_then(|x| x.strip_suffix(']')) {
                    entry[k] = serde_json::json!(toml_items(inner).iter().filter_map(|x| toml_str(x)).collect::<Vec<_>>());
                } else if let Some(inner) = v.strip_prefix('{').and_then(|x| x.strip_suffix('}')) {
                    for pair in toml_items(inner) {
                        if let Some((pk, pv)) = pair.split_once('=') {
                            if let Some(s) = toml_str(pv) {
                                entry[k][pk.trim().trim_matches('"')] = serde_json::json!(s);
                            }
                        }
                    }
                } else if v == "false" || v == "true" {
                    entry[k] = serde_json::json!(v == "true");
                }
            }
        }
    }
    out
}

fn read_json(path: &Path) -> Option<serde_json::Value> {
    serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()
}

fn json_servers(v: Option<&serde_json::Value>) -> Vec<(String, serde_json::Value)> {
    v.and_then(|m| m.as_object()).map(|m| m.iter().map(|(k, x)| (k.clone(), x.clone())).collect()).unwrap_or_default()
}

fn found_tools() -> Vec<crate::connectors::Brought> {
    let mut raw: Vec<(&str, PathBuf, Vec<(String, serde_json::Value)>)> = Vec::new();
    // Claude Code: its own list and each project's.
    if let Some(v) = read_json(&home().join(".claude.json")) {
        let mut list = json_servers(v.get("mcpServers"));
        if let Some(projects) = v.get("projects").and_then(|p| p.as_object()) {
            for p in projects.values() {
                list.extend(json_servers(p.get("mcpServers")));
            }
        }
        raw.push(("Claude Code", home(), list));
    }
    let cursor = home().join(".cursor");
    if let Some(v) = read_json(&cursor.join("mcp.json")) {
        raw.push(("Cursor", cursor, json_servers(v.get("mcpServers"))));
    }
    if let Ok(t) = std::fs::read_to_string(codex_home().join("config.toml")) {
        raw.push(("Codex", codex_home(), codex_tools(&t)));
    }
    let mut out: Vec<crate::connectors::Brought> = Vec::new();
    for (app, base, list) in raw {
        for (name, v) in list {
            let Some(t) = tool_of(&name, &v, app, &base) else { continue };
            let same = out.iter().any(|x| (!t.url.is_empty() && x.url == t.url) || (!t.command.is_empty() && x.command == t.command && x.args == t.args));
            if !same {
                out.push(t);
            }
        }
    }
    out
}

// ---- what the card shows -----------------------------------------------------------------------------

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Default)]
pub struct BroughtDone {
    pub skills: usize,
    pub tools: usize,
    /// The apps they came from.
    pub from: Vec<String>,
    pub at_ms: i64,
    /// Whether the agents have the skills yet.
    pub shared: bool,
}

#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct BringInView {
    pub here: String,
    pub skills: usize,
    pub skills_from: Vec<String>,
    pub tools: usize,
    pub tools_from: Vec<String>,
    pub done: Option<BroughtDone>,
}

fn apps_of<'a>(items: impl Iterator<Item = &'a str>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for a in items {
        if !out.iter().any(|x| x == a) {
            out.push(a.to_string());
        }
    }
    out
}

fn view(storage: &Storage) -> BringInView {
    let skills = found_skills();
    let tools = found_tools();
    BringInView {
        here: here().into(),
        skills_from: apps_of(skills.iter().flat_map(|s| s.from.iter().map(String::as_str))),
        skills: skills.len(),
        tools_from: apps_of(tools.iter().map(|t| t.from.as_str())),
        tools: tools.len(),
        done: serde_json::from_str(&storage.get_string_setting(DONE_KEY, "")).ok(),
    }
}

// ---- talking to Smart Jelly's server -----------------------------------------------------------------

async fn call(method: reqwest::Method, path: &str, body: Option<serde_json::Value>) -> Result<serde_json::Value, String> {
    let token = crate::backend::session_token().ok_or(crate::own_ai::or_account("Sign in to Smart Jelly first."))?;
    let http = reqwest::Client::builder().timeout(std::time::Duration::from_secs(60)).build().unwrap_or_default();
    let mut req = http.request(method, format!("{}/v1/agents{path}", crate::backend::proxy_base_public())).bearer_auth(token);
    if let Some(b) = body {
        req = req.json(&b);
    }
    let res = req.send().await.map_err(crate::agents::net_err)?;
    let status = res.status();
    let v: serde_json::Value = res.json().await.unwrap_or_default();
    if status.is_success() {
        return Ok(v);
    }
    println!("[bring_in] server answered {status}");
    // The server's own words for people (a plan's limit), never a code.
    match v.get("error").and_then(|e| e.as_str()) {
        Some(m) if status.is_client_error() && !m.contains("://") && m.chars().next().is_some_and(char::is_uppercase) => Err(m.to_string()),
        _ => Err("Smart Jelly couldn't reach its server just now. Try again in a moment.".into()),
    }
}

/// The skills as the agents get them: each once, named by its first app.
fn wire_skills(skills: &[BroughtSkill]) -> serde_json::Value {
    serde_json::json!({ "skills": skills.iter().map(|s| serde_json::json!({ "id": s.id, "title": s.title, "when": s.when, "text": s.text, "from": s.from.first().cloned().unwrap_or_default(), "updated_at": chrono::DateTime::from_timestamp_millis(s.updated_ms.max(1)).map(|t| t.to_rfc3339()).unwrap_or_default() })).collect::<Vec<_>>() })
}

/// Hands the kept skills to the agents; remembers whether it worked.
fn share_skills(storage: &Storage) -> bool {
    // No account: the agents on this computer read the kept skills at each
    // run (local_skills.rs `brought_for_prompt`); nothing goes anywhere, and
    // nothing is left to send again later.
    if crate::own_ai::server_off() {
        storage.set_string_setting(SKILLS_SENT_KEY, "1");
        return true;
    }
    let body = wire_skills(&kept_skills(storage));
    let ok = crate::rt::block_on(call(reqwest::Method::PUT, "/your-skills", Some(body))).is_ok();
    storage.set_string_setting(SKILLS_SENT_KEY, if ok { "1" } else { "" });
    ok
}

/// Called when Memory › Skills is read: skills the agents do not have yet
/// are sent again, off the screen's path.
pub fn share_if_behind(app: &AppHandle) {
    static TRYING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    let storage = app.state::<Storage>();
    if storage.get_string_setting(SKILLS_SENT_KEY, "1") == "1" || TRYING.swap(true, std::sync::atomic::Ordering::SeqCst) {
        return;
    }
    let app = app.clone();
    std::thread::spawn(move || {
        let storage = app.state::<Storage>();
        if share_skills(&storage) {
            let _ = app.emit("skills-changed", serde_json::json!({ "id": "brought", "ok": true }));
        }
        TRYING.store(false, std::sync::atomic::Ordering::SeqCst);
    });
}

// ---- commands ----------------------------------------------------------------------------------------

/// The card: what is on this computer to bring in, and what was.
#[tauri::command(async)]
pub fn bring_in_view(app: AppHandle) -> BringInView {
    view(&app.state::<Storage>())
}

/// "Bring them in": the skills to Memory › Skills and the agents, the
/// tools to Connectors switched off.
#[tauri::command(async)]
pub fn bring_in_now(app: AppHandle, skills: bool, tools: bool) -> Result<BringInView, String> {
    let storage = app.state::<Storage>();
    let mut done = BroughtDone { at_ms: now_ms(), ..Default::default() };
    let mut from: Vec<String> = Vec::new();
    if skills {
        let found = found_skills();
        from.extend(found.iter().flat_map(|s| s.from.clone()));
        done.skills = found.len();
        storage.set_string_setting(SKILLS_KEY, &serde_json::to_string(&found).unwrap_or_else(|_| "[]".into()));
        done.shared = share_skills(&storage);
        let _ = app.emit("skills-changed", serde_json::json!({ "id": "brought", "ok": true }));
    } else {
        done.shared = storage.get_string_setting(SKILLS_SENT_KEY, "1") == "1";
    }
    if tools {
        let found = found_tools();
        from.extend(found.iter().map(|t| t.from.clone()));
        done.tools = crate::connectors::add_brought(&storage, found);
        let _ = app.emit("connectors-changed", ());
    }
    done.from = apps_of(from.iter().map(String::as_str));
    println!("[bring_in] {} skill(s), {} tool(s)", done.skills, done.tools);
    storage.set_string_setting(DONE_KEY, &serde_json::to_string(&done).unwrap_or_default());
    Ok(view(&storage))
}

#[cfg(test)]
mod tests {
    use super::*;

    const SKILL: &str = "---\nname: find-skills\ndescription: Helps users discover and install agent skills when they ask \"how do I do X\".\n---\n\n# Find Skills\n\nThis skill helps you discover skills.\n";

    #[test]
    fn a_skill_md_becomes_a_skill() {
        let s = skill_of("find-skills", SKILL, "Codex").unwrap();
        assert_eq!(s.title, "Find skills");
        assert!(s.when.starts_with("Helps users discover"));
        assert!(s.text.starts_with("# Find Skills"));
        assert!(!s.text.contains("description:"));
        assert_eq!(s.from, vec!["Codex".to_string()]);
        assert!(skill_of("x", "---\nname: x\n---\n", "Codex").is_none());
        // A folded description is read whole.
        assert_eq!(front("---\nname: a\ndescription: >\n  One line\n  and two.\n---\nbody", "description"), "One line and two.");
    }

    /// The same skill in Codex and Cursor is kept once.
    #[test]
    fn the_same_skill_in_two_apps_is_kept_once() {
        let a = skill_of("find-skills", SKILL, "Codex").unwrap();
        let b = skill_of("find-skills", SKILL, "Cursor").unwrap();
        let c = skill_of("deploy", "---\nname: deploy\n---\nShip it the way the team does, step by step.", "Claude Code").unwrap();
        let all = dedupe_skills(vec![c, a, b]);
        assert_eq!(all.len(), 2);
        assert_eq!(all[1].from, vec!["Codex".to_string(), "Cursor".to_string()]);
        assert_eq!(and_list(&all[1].from), "Codex and Cursor");
        assert_eq!(and_list(&["A".into(), "B".into(), "C".into()]), "A, B and C");
    }

    #[test]
    fn codex_tools_are_read_from_its_settings() {
        let t = "model = \"x\"\n[mcp_servers.localtool]\ncommand = \"/bin/sh\"\nargs = [\"-c\", \"echo, hi\"]\n\n[mcp_servers.localtool.env]\nKEY = \"v\"\n\n[mcp_servers.docs]\nurl = \"https://mcp.example.com/mcp\"\nhttp_headers = { Authorization = \"Bearer k\" }\n[other]\nx = 1\n";
        let got = codex_tools(t);
        assert_eq!(got.len(), 2);
        assert_eq!(got[0].0, "localtool");
        assert_eq!(got[0].1["args"], serde_json::json!(["-c", "echo, hi"]));
        assert_eq!(got[0].1["env"]["KEY"], "v");
        assert_eq!(got[1].1["url"], "https://mcp.example.com/mcp");
        let tool = tool_of("docs", &got[1].1, "Codex", Path::new("/")).unwrap();
        assert_eq!(tool.keys.headers.get("Authorization").map(String::as_str), Some("Bearer k"));
        let prog = tool_of("localtool", &got[0].1, "Codex", Path::new("/")).unwrap();
        assert_eq!(prog.command, "/bin/sh");
        assert_eq!(prog.keys.env.get("KEY").map(String::as_str), Some("v"));
    }

    /// Smart Jelly itself, a program not on this computer, a plain address
    /// and the older streaming kind are not brought in.
    #[test]
    fn only_tools_smart_jelly_can_use_here_are_brought() {
        let base = Path::new("/");
        assert!(tool_of("smart-jelly", &serde_json::json!({ "command": "/bin/sh" }), "Cursor", base).is_none());
        assert!(tool_of("x", &serde_json::json!({ "command": "/usr/local/bin/jellysync-mcp" }), "Cursor", base).is_none());
        assert!(tool_of("x", &serde_json::json!({ "command": "./Not Here.app/run" }), "Codex", base).is_none());
        assert!(tool_of("x", &serde_json::json!({ "url": "http://mcp.example.com" }), "Cursor", base).is_none());
        assert!(tool_of("x", &serde_json::json!({ "type": "sse", "url": "https://mcp.example.com/sse" }), "Cursor", base).is_none());
        assert!(tool_of("x", &serde_json::json!({ "type": "http", "url": "https://mcp.example.com/mcp" }), "Claude Code", base).is_some());
    }
}
