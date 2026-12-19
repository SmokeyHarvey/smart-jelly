//! Connectors: the person connects any MCP server and Jelly's agents use
//! its tools themselves.
//!
//! A connector is a service's own tools, reached at its remote MCP server
//! URL. The person adds one by name and URL (or from a card an agent shows
//! in its chat), signs in on the service's own page, and every agent can
//! then use its tools through this Mac. Each tool is "allow", "ask" or
//! "never": a tool the service marks as read-only starts on allow, every
//! other tool starts on ask.
//!
//! What is kept: the list (name, URL, tools, choices) in settings; the
//! sign-in the service gave, in the Keychain, one item per connector.
//! Nothing here is printed: no token, no tool arguments, no answers.

use crate::storage::Storage;
use base64::Engine;
use serde::{Deserialize, Serialize};
use sha2::Digest;
use std::collections::HashMap;
use std::io::{Read, Write};
use tauri::{AppHandle, Emitter, Manager};

const LIST_KEY: &str = "connectors";
const ANSWER_MAX: usize = 12_000;
/// How long the browser sign-in may take before the wait ends.
const SIGN_IN_WAIT: std::time::Duration = std::time::Duration::from_secs(300);
/// The port a person's own OAuth client is registered with.
const OWN_CLIENT_PORT: u16 = 33_418;
const PROTOCOL: &str = "2025-06-18";

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct Tool {
    pub name: String,
    /// What a person reads: the service's title for it, else its name in words.
    pub title: String,
    pub about: String,
    pub read_only: bool,
    /// The names of what it takes, the required ones marked with a star.
    #[serde(default)]
    pub takes: Vec<String>,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct Connector {
    pub id: String,
    pub name: String,
    pub url: String,
    pub connected: bool,
    #[serde(default)]
    pub tools: Vec<Tool>,
    /// The person's choice per tool: "allow" | "ask" | "never".
    #[serde(default)]
    pub perms: HashMap<String, String>,
    /// The person's own OAuth client, when they gave one (Advanced settings).
    #[serde(default)]
    pub client_id: String,
    /// Brought in from another AI app on this computer and not turned on
    /// yet (tools arrive switched off).
    /// Agents do not see it until the person presses Connect.
    #[serde(default)]
    pub off: bool,
    /// The app it was brought from ("Claude Code"), else empty.
    #[serde(default)]
    pub from: String,
    /// A tool that runs on this computer instead of at an address: the
    /// program and what it is started with, as that app had it.
    #[serde(default)]
    pub command: String,
    #[serde(default)]
    pub args: Vec<String>,
    /// The agents that may use it: an app is connected once, then the
    /// person chooses which agents may use it. None: one added
    /// before the choice existed, which every agent keeps. A new one starts
    /// with none. Jelly itself always may.
    #[serde(default)]
    pub agents: Option<Vec<String>>,
    /// The catalogue entry it is (`HOSTED`), else empty. Read from the
    /// address each time the list is read.
    #[serde(default)]
    pub hosted: String,
}

/// A service on Connected apps whose own hosted connector Smart Jelly can
/// sign in to. Checked 2026-11-26 against each
/// service's sign-in documents: `key` ones need the person's own app ID and
/// secret. Each address is allowed by name in jobs.rs. Clueso was added
/// on 2026-11-28 (a video editing agent Jelly's agents can work with);
/// its sign-in registers Smart Jelly itself, so no key.
pub struct Hosted {
    pub id: &'static str,
    pub name: &'static str,
    pub url: &'static str,
    pub key: bool,
    /// With no account, where the person makes a token of their own that
    /// the service's connector takes in place of a sign-in; empty when it
    /// takes none. Owner, 2026-12-12: open releases ship no company client,
    /// "provide every app connection which has automation/mcp/api option open".
    pub token: &'static str,
}

/// GitHub's connector takes a personal access token as its sign-in (GitHub's
/// own documentation for its remote server).
const GITHUB_TOKEN: &str = "Make one on GitHub under Settings, Developer settings, Personal access tokens, and give it the repositories it may use.";

pub const HOSTED: &[Hosted] = &[
    Hosted { id: "notion", name: "Notion", url: "https://mcp.notion.com/mcp", key: false, token: "" },
    Hosted { id: "linear", name: "Linear", url: "https://mcp.linear.app/mcp", key: false, token: "" },
    Hosted { id: "atlassian", name: "Atlassian", url: "https://mcp.atlassian.com/v2/mcp", key: false, token: "" },
    Hosted { id: "sentry", name: "Sentry", url: "https://mcp.sentry.dev/mcp", key: false, token: "" },
    Hosted { id: "supabase", name: "Supabase", url: "https://mcp.supabase.com/mcp", key: false, token: "" },
    Hosted { id: "cloudflare", name: "Cloudflare", url: "https://mcp.cloudflare.com/mcp", key: false, token: "" },
    Hosted { id: "stripe", name: "Stripe", url: "https://mcp.stripe.com", key: false, token: "" },
    Hosted { id: "intercom", name: "Intercom", url: "https://mcp.intercom.com/mcp", key: false, token: "" },
    Hosted { id: "canva", name: "Canva", url: "https://mcp.canva.com/mcp", key: false, token: "" },
    Hosted { id: "clueso", name: "Clueso", url: "https://connect.clueso.io/mcp", key: false, token: "" },
    Hosted { id: "github", name: "GitHub", url: "https://api.githubcopilot.com/mcp/", key: true, token: GITHUB_TOKEN },
    Hosted { id: "asana", name: "Asana", url: "https://mcp.asana.com/v2/mcp", key: true, token: "" },
    Hosted { id: "hubspot", name: "HubSpot", url: "https://mcp.hubspot.com", key: true, token: "" },
];

fn hosted_id(url: &str) -> &'static str {
    let bare = |u: &str| u.trim().trim_end_matches('/').to_ascii_lowercase();
    HOSTED.iter().find(|h| bare(h.url) == bare(url)).map(|h| h.id).unwrap_or("")
}

/// Whether an agent may use this connector. An empty id is Jelly itself.
pub fn allowed(c: &Connector, agent: &str) -> bool {
    agent.is_empty() || c.agents.as_ref().map_or(true, |a| a.iter().any(|x| x == agent))
}

/// What the Keychain holds for one connector.
#[derive(Serialize, Deserialize, Clone, Debug, Default)]
struct Secrets {
    #[serde(default)]
    access: String,
    #[serde(default)]
    refresh: String,
    /// Epoch seconds; 0 when the service did not say.
    #[serde(default)]
    expires_at: i64,
    #[serde(default)]
    token_endpoint: String,
    #[serde(default)]
    client_id: String,
    #[serde(default)]
    client_secret: String,
}

fn keychain_account(id: &str) -> String {
    format!("connector-{id}")
}

fn secrets(id: &str) -> Secrets {
    crate::keychain::get_item(&keychain_account(id)).and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
}

fn save_secrets(id: &str, s: &Secrets) -> Result<(), String> {
    crate::keychain::set_item(&keychain_account(id), &serde_json::to_string(s).unwrap_or_default())
}

/// The keys a tool brought from another AI app carries (its settings for
/// the program, its request headers): in the Keychain like every sign-in,
/// an item of their own so a sign-in never writes over them, and never
/// printed.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct Keys {
    #[serde(default)]
    pub env: HashMap<String, String>,
    #[serde(default)]
    pub headers: HashMap<String, String>,
}

fn keys_account(id: &str) -> String {
    format!("connector-{id}-keys")
}

fn keys(id: &str) -> Keys {
    crate::keychain::get_item(&keys_account(id)).and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
}

pub fn list(storage: &Storage) -> Vec<Connector> {
    let mut all: Vec<Connector> = serde_json::from_str(&storage.get_string_setting(LIST_KEY, "[]")).unwrap_or_default();
    for c in &mut all {
        c.hosted = hosted_id(&c.url).to_string();
    }
    all
}

fn save(storage: &Storage, all: &[Connector]) {
    storage.set_string_setting(LIST_KEY, &serde_json::to_string(all).unwrap_or_else(|_| "[]".into()));
}

/// The choice for a tool: the person's, else by what the service says the
/// tool does (reading is allowed, anything else asks first).
pub fn perm_of(c: &Connector, tool: &Tool) -> &'static str {
    match c.perms.get(&tool.name).map(String::as_str) {
        Some("allow") => "allow",
        Some("never") => "never",
        Some("ask") => "ask",
        _ if tool.read_only => "allow",
        _ => "ask",
    }
}

// ---- the protocol --------------------------------------------------------------------------------

#[derive(Debug)]
enum RpcError {
    /// The service wants a sign-in; carries its WWW-Authenticate line.
    SignIn(String),
    Other(String),
}

struct Session {
    url: String,
    token: String,
    id: Option<String>,
    next: u64,
    /// Headers a brought tool carries.
    headers: Vec<(String, String)>,
    /// A tool that runs on this computer.
    pipe: Option<Pipe>,
}

/// A tool that runs on this computer (the
/// tools set up in Claude Code, Codex and Cursor), spoken to over its own
/// input and output, one message a line. Stopped when the call is over.
struct Pipe {
    child: std::process::Child,
    stdin: std::process::ChildStdin,
    lines: futures::channel::mpsc::UnboundedReceiver<String>,
}

impl Drop for Pipe {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Where programs are looked for: the app's own PATH and the folders
/// people's tools are usually put in, which an app opened from the Dock
/// does not have.
pub fn search_dirs() -> Vec<std::path::PathBuf> {
    let home = dirs::home_dir().unwrap_or_default();
    let mut out: Vec<std::path::PathBuf> = std::env::var_os("PATH").map(|p| std::env::split_paths(&p).collect()).unwrap_or_default();
    #[cfg(not(windows))]
    out.extend(["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin", "/bin"].iter().map(std::path::PathBuf::from));
    #[cfg(windows)]
    out.extend(dirs::data_dir().map(|d| d.join("npm")));
    out.extend([".local/bin", ".bun/bin", ".cargo/bin", ".volta/bin", ".deno/bin"].iter().map(|d| home.join(d)));
    let mut seen = std::collections::HashSet::new();
    out.retain(|d| seen.insert(d.clone()));
    out
}

/// The program a tool is started with, found on this computer: a full
/// path, a path from `base`, or a name in `search_dirs`. None when it is
/// not here.
pub fn find_program(command: &str, base: Option<&std::path::Path>) -> Option<std::path::PathBuf> {
    let c = command.trim();
    if c.is_empty() {
        return None;
    }
    let p = std::path::Path::new(c);
    let tries: Vec<&str> = if cfg!(windows) { vec!["", ".exe", ".cmd", ".bat"] } else { vec![""] };
    let found = |q: &std::path::Path| tries.iter().map(|e| if e.is_empty() { q.to_path_buf() } else { q.with_extension(&e[1..]) }).find(|x| x.is_file());
    if p.is_absolute() {
        return found(p);
    }
    if c.contains('/') || c.contains('\\') {
        return base.and_then(|b| found(&b.join(p)));
    }
    search_dirs().iter().find_map(|d| found(&d.join(c)))
}

fn start_pipe(c: &Connector, k: &Keys) -> Result<Pipe, RpcError> {
    use std::process::Stdio;
    let program = find_program(&c.command, None).ok_or_else(|| RpcError::Other("the tool is not on this computer any more".into()))?;
    let path = std::env::join_paths(search_dirs()).unwrap_or_default();
    let mut cmd = std::process::Command::new(program);
    cmd.args(&c.args).env("PATH", path).envs(&k.env).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null());
    if let Some(h) = dirs::home_dir() {
        cmd.current_dir(h);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    let mut child = cmd.spawn().map_err(|_| RpcError::Other("the tool did not start".into()))?;
    let (Some(stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else {
        let _ = child.kill();
        return Err(RpcError::Other("the tool did not start".into()));
    };
    let (tx, lines) = futures::channel::mpsc::unbounded();
    std::thread::spawn(move || {
        use std::io::BufRead;
        for line in std::io::BufReader::new(stdout).lines().map_while(Result::ok) {
            if tx.unbounded_send(line).is_err() {
                break;
            }
        }
    });
    Ok(Pipe { child, stdin, lines })
}

async fn pipe_rpc(p: &mut Pipe, body: &serde_json::Value, id: u64, notify: bool) -> Result<serde_json::Value, RpcError> {
    use futures::StreamExt;
    p.stdin.write_all(format!("{body}\n").as_bytes()).and_then(|_| p.stdin.flush()).map_err(|_| RpcError::Other("the tool stopped".into()))?;
    if notify {
        return Ok(serde_json::Value::Null);
    }
    let until = tokio::time::Instant::now() + std::time::Duration::from_secs(60);
    loop {
        let line = tokio::time::timeout_at(until, p.lines.next()).await.map_err(|_| RpcError::Other("the tool did not answer in time".into()))?;
        let Some(line) = line else { return Err(RpcError::Other("the tool stopped".into())) };
        if let Some(v) = reply_for(&line, id) {
            if let Some(e) = v.get("error") {
                return Err(RpcError::Other(e.get("message").and_then(|m| m.as_str()).unwrap_or("the tool reported a problem").chars().take(300).collect()));
            }
            return Ok(v.get("result").cloned().unwrap_or(serde_json::Value::Null));
        }
    }
}

fn client() -> reqwest::Client {
    reqwest::Client::builder().timeout(std::time::Duration::from_secs(60)).build().unwrap_or_else(|_| reqwest::Client::new())
}

/// The answer to request `id` out of a reply that is either plain JSON or
/// an event stream of `data:` lines.
pub fn reply_for(body: &str, id: u64) -> Option<serde_json::Value> {
    let fits = |v: &serde_json::Value| v.get("id").and_then(|i| i.as_u64()) == Some(id) && (v.get("result").is_some() || v.get("error").is_some());
    if let Ok(v) = serde_json::from_str::<serde_json::Value>(body.trim()) {
        return match v {
            serde_json::Value::Array(items) => items.into_iter().find(|i| fits(i)),
            one if fits(&one) => Some(one),
            _ => None,
        };
    }
    body.lines().filter_map(|l| l.strip_prefix("data:")).filter_map(|d| serde_json::from_str::<serde_json::Value>(d.trim()).ok()).find(|v| fits(v))
}

async fn rpc(http: &reqwest::Client, s: &mut Session, method: &str, params: serde_json::Value, notify: bool) -> Result<serde_json::Value, RpcError> {
    s.next += 1;
    let id = s.next;
    let mut body = serde_json::json!({ "jsonrpc": "2.0", "method": method, "params": params });
    if !notify {
        body["id"] = serde_json::json!(id);
    }
    if let Some(p) = s.pipe.as_mut() {
        return pipe_rpc(p, &body, id, notify).await;
    }
    let mut req = http.post(&s.url).header("content-type", "application/json").header("accept", "application/json, text/event-stream").header("mcp-protocol-version", PROTOCOL);
    if !s.token.is_empty() {
        req = req.header("authorization", format!("Bearer {}", s.token));
    }
    if let Some(sid) = &s.id {
        req = req.header("mcp-session-id", sid);
    }
    for (k, v) in &s.headers {
        req = req.header(k.as_str(), v.as_str());
    }
    let resp = req.body(body.to_string()).send().await.map_err(|_| RpcError::Other("the service did not answer".into()))?;
    let status = resp.status();
    if status.as_u16() == 401 {
        let www = resp.headers().get("www-authenticate").and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
        return Err(RpcError::SignIn(www));
    }
    if let Some(sid) = resp.headers().get("mcp-session-id").and_then(|v| v.to_str().ok()) {
        s.id = Some(sid.to_string());
    }
    if notify {
        return Ok(serde_json::Value::Null);
    }
    if !status.is_success() {
        return Err(RpcError::Other("the service refused the request".into()));
    }
    let text = resp.text().await.map_err(|_| RpcError::Other("the service's answer was cut short".into()))?;
    let v = reply_for(&text, id).ok_or_else(|| RpcError::Other("the service's answer could not be read".into()))?;
    if let Some(e) = v.get("error") {
        return Err(RpcError::Other(e.get("message").and_then(|m| m.as_str()).unwrap_or("the service reported a problem").chars().take(300).collect()));
    }
    Ok(v.get("result").cloned().unwrap_or(serde_json::Value::Null))
}

async fn open_session(http: &reqwest::Client, url: &str, token: &str) -> Result<Session, RpcError> {
    start_session(http, Session { url: url.to_string(), token: token.to_string(), id: None, next: 0, headers: Vec::new(), pipe: None }).await
}

/// A session with one connector: at its address with the headers it
/// carries, or with its program started on this computer.
async fn open_for(http: &reqwest::Client, c: &Connector, token: &str) -> Result<Session, RpcError> {
    let k = keys(&c.id);
    let pipe = if c.command.is_empty() { None } else { Some(start_pipe(c, &k)?) };
    start_session(http, Session { url: c.url.clone(), token: token.to_string(), id: None, next: 0, headers: k.headers.into_iter().collect(), pipe }).await
}

async fn start_session(http: &reqwest::Client, mut s: Session) -> Result<Session, RpcError> {
    rpc(http, &mut s, "initialize", serde_json::json!({ "protocolVersion": PROTOCOL, "capabilities": {}, "clientInfo": { "name": "Smart Jelly", "version": env!("CARGO_PKG_VERSION") } }), false).await?;
    let _ = rpc(http, &mut s, "notifications/initialized", serde_json::json!({}), true).await;
    Ok(s)
}

/// "create_draft" as a person reads it: "Create draft".
fn in_words(name: &str) -> String {
    let t = name.replace(['_', '-', '.'], " ");
    let mut c = t.trim().chars();
    match c.next() {
        Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
        None => String::new(),
    }
}

/// The tools out of one `tools/list` answer.
pub fn tools_from(result: &serde_json::Value) -> Vec<Tool> {
    result
        .get("tools")
        .and_then(|t| t.as_array())
        .map(|items| {
            items
                .iter()
                .filter_map(|t| {
                    let name = t.get("name")?.as_str()?.to_string();
                    let notes = t.get("annotations");
                    let title = notes.and_then(|a| a.get("title")).or_else(|| t.get("title")).and_then(|v| v.as_str()).map(str::to_string).filter(|s| !s.trim().is_empty()).unwrap_or_else(|| in_words(&name));
                    let required: Vec<&str> = t.pointer("/inputSchema/required").and_then(|r| r.as_array()).map(|r| r.iter().filter_map(|v| v.as_str()).collect()).unwrap_or_default();
                    let takes = t.pointer("/inputSchema/properties").and_then(|p| p.as_object()).map(|p| p.keys().take(16).map(|k| if required.contains(&k.as_str()) { format!("{k}*") } else { k.clone() }).collect()).unwrap_or_default();
                    Some(Tool {
                        title: title.chars().take(60).collect(),
                        about: t.get("description").and_then(|v| v.as_str()).unwrap_or("").split_whitespace().collect::<Vec<_>>().join(" ").chars().take(240).collect(),
                        read_only: notes.and_then(|a| a.get("readOnlyHint")).and_then(|v| v.as_bool()).unwrap_or(false),
                        takes,
                        name,
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

async fn all_tools(http: &reqwest::Client, s: &mut Session) -> Result<Vec<Tool>, RpcError> {
    let mut out = Vec::new();
    let mut cursor: Option<String> = None;
    for _ in 0..5 {
        let params = cursor.as_ref().map(|c| serde_json::json!({ "cursor": c })).unwrap_or_else(|| serde_json::json!({}));
        let r = rpc(http, s, "tools/list", params, false).await?;
        out.extend(tools_from(&r));
        cursor = r.get("nextCursor").and_then(|c| c.as_str()).map(str::to_string);
        if cursor.is_none() {
            break;
        }
    }
    out.truncate(120);
    Ok(out)
}

/// The words of a `tools/call` answer.
pub fn answer_text(result: &serde_json::Value) -> String {
    let mut parts: Vec<String> = result
        .get("content")
        .and_then(|c| c.as_array())
        .map(|items| items.iter().filter_map(|i| i.get("text").and_then(|t| t.as_str()).map(str::to_string)).collect())
        .unwrap_or_default();
    if parts.is_empty() {
        if let Some(s) = result.get("structuredContent") {
            parts.push(s.to_string());
        }
    }
    let text = parts.join("\n");
    let text = if result.get("isError").and_then(|e| e.as_bool()).unwrap_or(false) { format!("The service said this did not work: {text}") } else { text };
    text.chars().take(ANSWER_MAX).collect()
}

// ---- signing in ----------------------------------------------------------------------------------

/// `resource_metadata="…"` out of a WWW-Authenticate line.
pub fn resource_metadata_in(www: &str) -> Option<String> {
    let at = www.find("resource_metadata=")? + "resource_metadata=".len();
    let rest = www[at..].trim_start_matches('"');
    let end = rest.find(['"', ',', ' ']).unwrap_or(rest.len());
    Some(rest[..end].to_string()).filter(|s| !s.is_empty())
}

/// `scope="…"` out of a WWW-Authenticate line: what the service says the
/// sign-in must cover.
pub fn scope_in(www: &str) -> Option<String> {
    let at = www.find("scope=\"")? + "scope=\"".len();
    let end = www[at..].find('"')?;
    Some(www[at..at + end].to_string()).filter(|s| !s.trim().is_empty())
}

/// Whether the service signs people in at all: it says so in a note of
/// its own. Some let anyone read the list of tools and ask for the
/// sign-in only when a tool is used (live 2026-11-13, Product Hunt: it
/// showed Connected with nobody signed in, and every tool said signed out).
async fn wants_sign_in(http: &reqwest::Client, url: &str) -> bool {
    let Ok(base) = reqwest::Url::parse(url) else { return false };
    let path = base.path().trim_end_matches('/').to_string();
    for p in [format!("/.well-known/oauth-protected-resource{path}"), "/.well-known/oauth-protected-resource".to_string()] {
        if let Some(v) = base.join(&p).ok().map(|u| get_json(http, u)) {
            if v.await.is_some_and(|v| v.get("authorization_servers").and_then(|a| a.as_array()).is_some_and(|a| !a.is_empty())) {
                return true;
            }
        }
    }
    false
}

/// The code challenge for a verifier (S256).
pub fn challenge_for(verifier: &str) -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(sha2::Sha256::digest(verifier.as_bytes()))
}

fn random_token() -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(rand::random::<[u8; 32]>())
}

fn form(pairs: &[(&str, &str)]) -> String {
    let mut u = reqwest::Url::parse("http://127.0.0.1/").expect("a fixed address");
    u.query_pairs_mut().extend_pairs(pairs.iter().filter(|(_, v)| !v.is_empty()));
    u.query().unwrap_or("").to_string()
}

async fn get_json(http: &reqwest::Client, url: reqwest::Url) -> Option<serde_json::Value> {
    let r = http.get(url).header("accept", "application/json").send().await.ok()?;
    if !r.status().is_success() {
        return None;
    }
    r.json().await.ok()
}

struct Endpoints {
    authorize: String,
    token: String,
    register: Option<String>,
    scopes: String,
}

/// Where the service signs people in, found the way the protocol says:
/// the resource's own note, then its sign-in server's.
async fn endpoints(http: &reqwest::Client, url: &str, www: &str) -> Result<Endpoints, String> {
    let base = reqwest::Url::parse(url).map_err(|_| "That address is not a web address.".to_string())?;
    let path = base.path().trim_end_matches('/').to_string();
    let mut resource: Option<serde_json::Value> = None;
    let mut tries: Vec<reqwest::Url> = Vec::new();
    if let Some(u) = resource_metadata_in(www).and_then(|m| base.join(&m).ok()) {
        tries.push(u);
    }
    tries.extend(base.join(&format!("/.well-known/oauth-protected-resource{path}")).ok());
    tries.extend(base.join("/.well-known/oauth-protected-resource").ok());
    for u in tries {
        if let Some(v) = get_json(http, u).await {
            resource = Some(v);
            break;
        }
    }
    let issuer = resource
        .as_ref()
        .and_then(|r| r.pointer("/authorization_servers/0"))
        .and_then(|v| v.as_str())
        .and_then(|s| reqwest::Url::parse(s).ok())
        .unwrap_or_else(|| base.join("/").unwrap_or_else(|_| base.clone()));
    let scopes = scope_in(www).unwrap_or_else(|| resource.as_ref().and_then(|r| r.get("scopes_supported")).and_then(|s| s.as_array()).map(|s| s.iter().filter_map(|v| v.as_str()).collect::<Vec<_>>().join(" ")).unwrap_or_default());
    let ipath = issuer.path().trim_end_matches('/').to_string();
    let mut meta: Option<serde_json::Value> = None;
    for p in [format!("/.well-known/oauth-authorization-server{ipath}"), format!("{ipath}/.well-known/oauth-authorization-server"), format!("{ipath}/.well-known/openid-configuration")] {
        if let Some(v) = issuer.join(&p).ok().map(|u| get_json(http, u)) {
            if let Some(v) = v.await {
                meta = Some(v);
                break;
            }
        }
    }
    let s = |k: &str| meta.as_ref().and_then(|m| m.get(k)).and_then(|v| v.as_str()).map(str::to_string);
    let fallback = |p: &str| issuer.join(p).map(|u| u.to_string()).unwrap_or_default();
    Ok(Endpoints {
        authorize: s("authorization_endpoint").unwrap_or_else(|| fallback("/authorize")),
        token: s("token_endpoint").unwrap_or_else(|| fallback("/token")),
        register: s("registration_endpoint").or_else(|| meta.is_none().then(|| fallback("/register"))),
        scopes,
    })
}

/// `code` and `state` out of the browser's request line to the local page.
pub fn callback_in(request: &str) -> Option<(String, String)> {
    let line = request.lines().next()?;
    let target = line.split_whitespace().nth(1)?;
    let u = reqwest::Url::parse(&format!("http://127.0.0.1{target}")).ok()?;
    let get = |k: &str| u.query_pairs().find(|(n, _)| n == k).map(|(_, v)| v.to_string());
    Some((get("code")?, get("state").unwrap_or_default()))
}

/// The sign-ins waiting on the browser, by connector. Pressing Connect
/// again starts over: the older wait ends and frees its port, so a person
/// who closed the sign-in tab is never stuck for five minutes.
fn waiting() -> &'static std::sync::Mutex<HashMap<String, std::sync::Arc<std::sync::atomic::AtomicBool>>> {
    static W: std::sync::OnceLock<std::sync::Mutex<HashMap<String, std::sync::Arc<std::sync::atomic::AtomicBool>>>> = std::sync::OnceLock::new();
    W.get_or_init(Default::default)
}

/// The key a wait is kept under: the connector, or the one fixed port
/// every person's own app returns to, which only one wait can hold.
fn wait_key(id: &str, own: bool) -> String {
    if own { "own-client".to_string() } else { id.to_string() }
}

/// Ends the earlier wait under this key, if any, and returns the new
/// wait's stop flag.
fn start_wait(key: &str) -> std::sync::Arc<std::sync::atomic::AtomicBool> {
    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    if let Some(old) = waiting().lock().unwrap().insert(key.to_string(), stop.clone()) {
        old.store(true, std::sync::atomic::Ordering::SeqCst);
    }
    stop
}

fn end_wait(key: &str, stop: &std::sync::Arc<std::sync::atomic::AtomicBool>) {
    let mut w = waiting().lock().unwrap();
    if w.get(key).is_some_and(|s| std::sync::Arc::ptr_eq(s, stop)) {
        w.remove(key);
    }
}

/// The local port the browser comes back to. The fixed one may still be
/// held for a moment by a wait that was just ended.
async fn bind_return_port(own: bool) -> Option<std::net::TcpListener> {
    if !own {
        return std::net::TcpListener::bind(("127.0.0.1", 0)).ok();
    }
    for _ in 0..20 {
        if let Ok(l) = std::net::TcpListener::bind(("127.0.0.1", OWN_CLIENT_PORT)) {
            return Some(l);
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    None
}

/// What an ended wait says; the screen has already started the new one.
pub const SIGN_IN_STARTED_AGAIN: &str = "The sign-in started again in your browser.";

/// Waits for the browser to come back from the service's sign-in.
fn wait_for_code(listener: std::net::TcpListener, state: &str, stop: &std::sync::atomic::AtomicBool) -> Result<String, String> {
    listener.set_nonblocking(true).map_err(|_| "The sign-in could not be watched for.".to_string())?;
    let until = std::time::Instant::now() + SIGN_IN_WAIT;
    while std::time::Instant::now() < until {
        if stop.load(std::sync::atomic::Ordering::SeqCst) {
            return Err(SIGN_IN_STARTED_AGAIN.into());
        }
        match listener.accept() {
            Ok((mut stream, _)) => {
                let _ = stream.set_nonblocking(false);
                let _ = stream.set_read_timeout(Some(std::time::Duration::from_secs(5)));
                let mut buf = [0u8; 8192];
                let n = stream.read(&mut buf).unwrap_or(0);
                let got = callback_in(&String::from_utf8_lossy(&buf[..n]));
                let ok = got.as_ref().is_some_and(|(_, s)| s == state);
                let page = if ok { "You are signed in. You can close this tab and go back to Smart Jelly." } else { "That did not finish. Go back to Smart Jelly and press Connect again." };
                let body = format!("<!doctype html><meta charset=\"utf-8\"><title>Smart Jelly</title><body style=\"font:16px -apple-system,system-ui,sans-serif;padding:48px;color:#0d0d0d\">{page}</body>");
                let _ = stream.write_all(format!("HTTP/1.1 200 OK\r\ncontent-type: text/html; charset=utf-8\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}", body.len()).as_bytes());
                // Anything else on the port (a favicon) is answered and passed over.
                match got {
                    Some((code, s)) if s == state => return Ok(code),
                    Some(_) => return Err("The sign-in did not finish. Press Connect to try again.".into()),
                    None => continue,
                }
            }
            Err(_) => std::thread::sleep(std::time::Duration::from_millis(150)),
        }
    }
    Err("The sign-in was not finished in time. Press Connect to try again.".into())
}

/// The whole sign-in for one connector: finds where, registers Smart Jelly
/// when the person gave no client of their own, opens the service's page
/// and waits for it to come back. Returns what to keep.
async fn sign_in(http: &reqwest::Client, c: &Connector, www: &str) -> Result<Secrets, String> {
    let ends = endpoints(http, &c.url, www).await?;
    let kept = secrets(&c.id);
    let own = !c.client_id.is_empty();
    let key = wait_key(&c.id, own);
    let stop = start_wait(&key);
    let listener = match bind_return_port(own).await {
        Some(l) => l,
        None => {
            end_wait(&key, &stop);
            return Err(crate::os_words::by_os!("The sign-in could not start on this Mac. Press Connect to try again.", "The sign-in could not start on this computer. Press Connect to try again.").into());
        }
    };
    let port = listener.local_addr().map(|a| a.port()).unwrap_or(OWN_CLIENT_PORT);
    let redirect = format!("http://127.0.0.1:{port}/callback");
    let (client_id, client_secret) = if own {
        (c.client_id.clone(), kept.client_secret.clone())
    } else {
        let reg = ends.register.clone().ok_or_else(|| "This service needs your own app ID and secret. Add them under Advanced settings.".to_string())?;
        let ask = serde_json::json!({ "client_name": "Smart Jelly", "redirect_uris": [redirect], "grant_types": ["authorization_code", "refresh_token"], "response_types": ["code"], "token_endpoint_auth_method": "none" });
        let r = http.post(&reg).header("content-type", "application/json").body(ask.to_string()).send().await.map_err(|_| "The service's sign-in did not answer.".to_string())?;
        if !r.status().is_success() {
            return Err("This service needs your own app ID and secret. Add them under Advanced settings.".into());
        }
        let v: serde_json::Value = r.json().await.map_err(|_| "The service's sign-in answer could not be read.".to_string())?;
        (v.get("client_id").and_then(|i| i.as_str()).unwrap_or("").to_string(), v.get("client_secret").and_then(|i| i.as_str()).unwrap_or("").to_string())
    };
    if client_id.is_empty() {
        return Err("The service did not let Smart Jelly sign in.".into());
    }
    let verifier = format!("{}{}", random_token(), random_token());
    let state = random_token();
    let mut page = reqwest::Url::parse(&ends.authorize).map_err(|_| "The service's sign-in page could not be found.".to_string())?;
    page.query_pairs_mut().extend_pairs(
        [("response_type", "code"), ("client_id", client_id.as_str()), ("redirect_uri", redirect.as_str()), ("code_challenge", challenge_for(&verifier).as_str()), ("code_challenge_method", "S256"), ("state", state.as_str()), ("resource", c.url.as_str()), ("scope", ends.scopes.as_str())]
            .iter()
            .filter(|(_, v)| !v.is_empty()),
    );
    #[cfg(not(windows))]
    std::process::Command::new("open").arg(page.as_str()).spawn().map_err(|_| "The browser could not be opened.".to_string())?;
    #[cfg(windows)]
    crate::win_shell::open(page.as_str()).map_err(|_| "The browser could not be opened.".to_string())?;
    let st = state.clone();
    let flag = stop.clone();
    let got = tauri::async_runtime::spawn_blocking(move || wait_for_code(listener, &st, &flag)).await;
    end_wait(&key, &stop);
    let code = got.map_err(|_| "The sign-in stopped.".to_string())??;
    let body = form(&[("grant_type", "authorization_code"), ("code", &code), ("redirect_uri", &redirect), ("client_id", &client_id), ("client_secret", &client_secret), ("code_verifier", &verifier), ("resource", &c.url)]);
    let mut s = token_call(http, &ends.token, body).await?;
    s.token_endpoint = ends.token;
    s.client_id = client_id;
    s.client_secret = client_secret;
    Ok(s)
}

async fn token_call(http: &reqwest::Client, endpoint: &str, body: String) -> Result<Secrets, String> {
    let r = http.post(endpoint).header("content-type", "application/x-www-form-urlencoded").header("accept", "application/json").body(body).send().await.map_err(|_| "The service's sign-in did not answer.".to_string())?;
    if !r.status().is_success() {
        return Err("The service did not accept the sign-in. Press Connect to try again.".into());
    }
    let v: serde_json::Value = r.json().await.map_err(|_| "The service's sign-in answer could not be read.".to_string())?;
    let access = v.get("access_token").and_then(|t| t.as_str()).unwrap_or("").to_string();
    if access.is_empty() {
        return Err("The service did not accept the sign-in. Press Connect to try again.".into());
    }
    let lasts = v.get("expires_in").and_then(|e| e.as_i64()).unwrap_or(0);
    Ok(Secrets { access, refresh: v.get("refresh_token").and_then(|t| t.as_str()).unwrap_or("").to_string(), expires_at: if lasts > 0 { crate::jobs::now_ms() / 1000 + lasts } else { 0 }, ..Default::default() })
}

/// A sign-in that still works: renewed when the service gave a way to.
async fn fresh_token(http: &reqwest::Client, id: &str, force: bool) -> Option<String> {
    let s = secrets(id);
    if s.access.is_empty() {
        return None;
    }
    let stale = force || (s.expires_at > 0 && s.expires_at - 60 < crate::jobs::now_ms() / 1000);
    if !stale {
        return Some(s.access);
    }
    if s.refresh.is_empty() || s.token_endpoint.is_empty() {
        return if force { None } else { Some(s.access) };
    }
    let body = form(&[("grant_type", "refresh_token"), ("refresh_token", &s.refresh), ("client_id", &s.client_id), ("client_secret", &s.client_secret)]);
    let new = token_call(http, &s.token_endpoint, body).await.ok()?;
    let kept = Secrets { refresh: if new.refresh.is_empty() { s.refresh.clone() } else { new.refresh.clone() }, token_endpoint: s.token_endpoint.clone(), client_id: s.client_id.clone(), client_secret: s.client_secret.clone(), ..new };
    let _ = save_secrets(id, &kept);
    Some(kept.access)
}

// ---- what the app does ---------------------------------------------------------------------------

fn changed(app: &AppHandle) {
    let _ = app.emit("connectors-changed", ());
}

fn put(storage: &Storage, c: Connector) -> Vec<Connector> {
    let mut all = list(storage);
    match all.iter_mut().find(|x| x.id == c.id) {
        Some(slot) => *slot = c,
        None => all.push(c),
    }
    save(storage, &all);
    all
}

/// Reads the tools with whatever sign-in is kept. `Err(SignIn)` when the
/// service wants one.
async fn read_tools(http: &reqwest::Client, c: &Connector) -> Result<Vec<Tool>, RpcError> {
    let token = fresh_token(http, &c.id, false).await.unwrap_or_default();
    let mut s = open_for(http, c, &token).await?;
    all_tools(http, &mut s).await
}

// ---- added by the person with no account: a token, a program --------------------------------

/// How a token the person pastes is sent: a line "Name: value" as that
/// header, a value that already says Bearer as it is, anything else as a
/// bearer token. None when nothing was pasted.
pub fn header_for(token: &str) -> Option<(String, String)> {
    let t = token.trim();
    if t.is_empty() {
        return None;
    }
    if let Some((name, value)) = t.split_once(':') {
        let name = name.trim();
        let is_name = !name.is_empty() && name.len() <= 64 && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
        if is_name && !value.trim().is_empty() && !name.eq_ignore_ascii_case("bearer") {
            return Some((name.to_string(), value.trim().to_string()));
        }
    }
    let lower = t.to_ascii_lowercase();
    if lower.starts_with("bearer ") || lower.starts_with("basic ") {
        return Some(("Authorization".into(), t.to_string()));
    }
    Some(("Authorization".into(), format!("Bearer {t}")))
}

/// What a program is started with: `NAME=value` settings, separated by
/// spaces or lines, a value with spaces in quotes.
pub fn env_from(text: &str) -> Result<HashMap<String, String>, String> {
    let mut out = HashMap::new();
    for line in text.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')) {
        for word in split_command(line).into_iter().filter(|w| w != "export") {
            let bad = || "Write each setting as NAME=value, with a space between them.".to_string();
            let (k, v) = word.split_once('=').ok_or_else(bad)?;
            if k.is_empty() || !k.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
                return Err(bad());
            }
            out.insert(k.to_string(), v.to_string());
        }
    }
    Ok(out)
}

/// A command line split into its words as a shell would, with quotes
/// keeping spaces together.
pub fn split_command(line: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quote: Option<char> = None;
    let mut started = false;
    let mut chars = line.trim().chars();
    while let Some(c) = chars.next() {
        match (quote, c) {
            (Some(q), c) if c == q => quote = None,
            (Some('"'), '\\') => {
                if let Some(n) = chars.next() {
                    cur.push(n);
                }
            }
            (Some(_), c) => cur.push(c),
            (None, '"') | (None, '\'') => {
                quote = Some(c);
                started = true;
            }
            (None, '\\') => {
                if let Some(n) = chars.next() {
                    cur.push(n);
                    started = true;
                }
            }
            (None, c) if c.is_whitespace() => {
                if started || !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                    started = false;
                }
            }
            (None, c) => {
                cur.push(c);
                started = true;
            }
        }
    }
    if started || !cur.is_empty() {
        out.push(cur);
    }
    out
}

/// A bare host typed as a connector's address is read as https, as a
/// browser's address bar does.
const HTTPS: &str = "https://";

/// Where a connector the person adds is reached.
#[derive(Debug, PartialEq)]
pub enum Reached {
    /// A remote server, by its web address.
    Address(String),
    /// A program on this computer and what it is started with.
    Command(String, Vec<String>),
}

/// What the person typed in the address box: a web address (a bare host
/// means https), else a command that starts a server on this computer
/// ("npx -y some-server").
pub fn reached_by(input: &str) -> Result<Reached, String> {
    let t = input.trim();
    let empty = || "Paste the connector's address, or the command that starts it.".to_string();
    if t.is_empty() {
        return Err(empty());
    }
    if t.contains("://") {
        return Ok(Reached::Address(t.to_string()));
    }
    let one_word = !t.contains(char::is_whitespace);
    if one_word && (t.starts_with("localhost") || t.starts_with("127.0.0.1")) { return Ok(Reached::Address(format!("http://{t}"))); }
    let first = t.chars().next().unwrap_or(' ');
    if one_word && t.contains('.') && first.is_ascii_alphanumeric() && !t.contains('\\') {
        return Ok(Reached::Address(format!("{HTTPS}{t}")));
    }
    let mut words = split_command(t);
    if words.is_empty() {
        return Err(empty());
    }
    let program = words.remove(0);
    Ok(Reached::Command(program, words))
}

/// The keys an added connector carries, in the Keychain under its own item.
fn save_keys(id: &str, k: &Keys) -> Result<(), String> {
    if k.env.is_empty() && k.headers.is_empty() {
        return Ok(());
    }
    crate::keychain::set_item(&keys_account(id), &serde_json::to_string(k).unwrap_or_default())
}

/// A connector the person added: an address with a token of theirs, or,
/// with no account, a program on this computer with its settings. Read
/// once before it is kept, so one that does not answer is never listed.
/// With neither, the usual add (a sign-in on the service's own page).
pub(crate) async fn add_own(app: AppHandle, name: String, input: String, token: String, env: String) -> Result<Vec<Connector>, String> {
    let name: String = name.trim().chars().take(60).collect();
    if name.is_empty() {
        return Err("Give the connector a name.".into());
    }
    let storage = app.state::<Storage>();
    let mut keys = Keys::default();
    if let Some((k, v)) = header_for(&token) {
        keys.headers.insert(k, v);
    }
    let mut c = Connector { id: uuid::Uuid::new_v4().to_string(), name, agents: Some(Vec::new()), ..Default::default() };
    match reached_by(&input)? {
        Reached::Address(url) => {
            if keys.headers.is_empty() {
                return add(app.clone(), c.name, url, String::new(), String::new()).await;
            }
            let parsed = reqwest::Url::parse(&url).map_err(|_| "That is not a web address. Paste the connector address the service gives.".to_string())?;
            let local = matches!(parsed.host_str(), Some("127.0.0.1") | Some("localhost"));
            if parsed.scheme() != "https" && !local {
                return Err("The address must be a secure one (it starts with https).".into());
            }
            if let Some(have) = list(&storage).into_iter().find(|x| x.url == url) {
                return Err(format!("{} is already in your connectors.", have.name));
            }
            c.url = url;
        }
        Reached::Command(program, args) => {
            // A program runs on this computer: only with no account (the
            // main app keeps the connectors it always had).
            if !crate::own_ai::server_off() {
                return Err("That is not a web address. Paste the connector address the service gives.".into());
            }
            if find_program(&program, None).is_none() {
                return Err(format!("{program} is not on this {}. Install it first, or check the command.", crate::os_words::by_os!("Mac", "computer")));
            }
            if let Some(have) = list(&storage).into_iter().find(|x| x.command == program && x.args == args) {
                return Err(format!("{} is already in your connectors.", have.name));
            }
            keys.env = env_from(&env)?;
            c.command = program;
            c.args = args;
        }
    }
    save_keys(&c.id, &keys)?;
    let http = client();
    match read_tools(&http, &c).await {
        Ok(tools) => {
            c.tools = tools;
            c.connected = true;
        }
        Err(e) => {
            crate::keychain::delete_item(&keys_account(&c.id));
            return Err(match (e, c.command.is_empty()) {
                (RpcError::SignIn(_), _) => format!("{} did not accept that token. Check it, or make a new one.", c.name),
                (RpcError::Other(_), true) => "That address did not answer as a connector. Check the address and the token.".into(),
                (RpcError::Other(_), false) => format!("{} did not start as a connector. Check the command and its settings.", c.name),
            });
        }
    }
    let all = put(&storage, c);
    changed(&app);
    Ok(all)
}

pub(crate) async fn add(app: AppHandle, name: String, url: String, client_id: String, client_secret: String) -> Result<Vec<Connector>, String> {
    let name: String = name.trim().chars().take(60).collect();
    let url = url.trim().to_string();
    if name.is_empty() {
        return Err("Give the connector a name.".into());
    }
    let parsed = reqwest::Url::parse(&url).map_err(|_| "That is not a web address. Paste the connector address the service gives.".to_string())?;
    let local = matches!(parsed.host_str(), Some("127.0.0.1") | Some("localhost"));
    if parsed.scheme() != "https" && !local {
        return Err("The address must be a secure one (it starts with https).".into());
    }
    let storage = app.state::<Storage>();
    if let Some(have) = list(&storage).into_iter().find(|c| c.url == url) {
        return Err(format!("{} is already in your connectors.", have.name));
    }
    // No agent may use a new one until the person switches it on for them.
    let mut c = Connector { id: uuid::Uuid::new_v4().to_string(), name, url, client_id: client_id.trim().to_string(), agents: Some(Vec::new()), ..Default::default() };
    if !client_secret.trim().is_empty() {
        save_secrets(&c.id, &Secrets { client_secret: client_secret.trim().to_string(), ..Default::default() })?;
    }
    // A service with no sign-in is connected at once; one that wants a
    // sign-in waits for Connect. Anything else is not a connector.
    let http = client();
    match read_tools(&http, &c).await {
        Ok(tools) => {
            c.connected = !wants_sign_in(&http, &c.url).await;
            c.tools = tools;
        }
        Err(RpcError::SignIn(_)) => {}
        Err(RpcError::Other(_)) => return Err("That address did not answer as a connector. Check the address the service gives.".into()),
    }
    let all = put(&storage, c);
    changed(&app);
    Ok(all)
}

async fn connect(app: AppHandle, id: String) -> Result<Vec<Connector>, String> {
    let storage = app.state::<Storage>();
    let mut c = list(&storage).into_iter().find(|c| c.id == id).ok_or("That connector isn't here any more.")?;
    let http = client();
    // A tool brought from another AI app that runs on this computer, or
    // carries its own keys, needs no sign-in: Connect turns it on.
    if !c.command.is_empty() || !keys(&c.id).headers.is_empty() {
        let why = match (c.from.is_empty(), c.command.is_empty()) {
            (false, _) => format!("{} did not start on this computer. Check it still works in {}.", c.name, c.from),
            // Added here by the person: their command, or their token.
            (true, false) => format!("{} did not start on this computer. Check the command still works.", c.name),
            (true, true) => format!("{} did not accept its token. Disconnect it and add it again with a new one.", c.name),
        };
        c.tools = read_tools(&http, &c).await.map_err(|_| why)?;
        c.connected = true;
        c.off = false;
        let all = put(&storage, c);
        changed(&app);
        return Ok(all);
    }
    // Signed in before the tools are read, when the service signs people
    // in and nothing is kept: its open list is not a sign-in.
    let first = if secrets(&c.id).access.is_empty() && wants_sign_in(&http, &c.url).await { Err(RpcError::SignIn(String::new())) } else { read_tools(&http, &c).await };
    let tools = match first {
        Ok(t) => t,
        Err(RpcError::Other(_)) => return Err("The service did not answer. Try again in a minute.".into()),
        Err(RpcError::SignIn(www)) => {
            let s = sign_in(&http, &c, &www).await?;
            save_secrets(&c.id, &s)?;
            read_tools(&http, &c).await.map_err(|_| "You are signed in, but the service did not show its tools. Press Connect again.".to_string())?
        }
    };
    c.tools = tools;
    c.connected = true;
    c.off = false;
    let all = put(&storage, c);
    changed(&app);
    Ok(all)
}

/// A tool set up in another AI app on this computer.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Brought {
    pub name: String,
    pub from: String,
    pub url: String,
    pub command: String,
    pub args: Vec<String>,
    pub keys: Keys,
}

/// Whether a brought tool is this connector: the same address, or the
/// same program started the same way.
fn same(c: &Connector, b: &Brought) -> bool {
    (!b.url.is_empty() && c.url == b.url) || (!b.command.is_empty() && c.command == b.command && c.args == b.args)
}

/// Brought tools into the list, switched off ("they arrive switched off;
/// turn on what you want"). One already here is left as it is. Their keys
/// go to the Keychain. Returns how many of them are in the list now.
pub(crate) fn add_brought(storage: &Storage, tools: Vec<Brought>) -> usize {
    let mut all = list(storage);
    let mut here = 0;
    for b in tools {
        if all.iter().any(|c| same(c, &b)) {
            here += 1;
            continue;
        }
        let mut name: String = b.name.trim().chars().take(60).collect();
        if all.iter().any(|c| c.name.eq_ignore_ascii_case(&name)) {
            name = format!("{name} ({})", b.from);
        }
        let c = Connector { id: uuid::Uuid::new_v4().to_string(), name, url: b.url, off: true, from: b.from, command: b.command, args: b.args, agents: Some(Vec::new()), ..Default::default() };
        if (!b.keys.env.is_empty() || !b.keys.headers.is_empty()) && crate::keychain::set_item(&keys_account(&c.id), &serde_json::to_string(&b.keys).unwrap_or_default()).is_err() {
            continue;
        }
        all.push(c);
        here += 1;
    }
    save(storage, &all);
    here
}

#[tauri::command(async)]
pub fn connectors_list(storage: tauri::State<'_, Storage>) -> Vec<Connector> {
    list(&storage)
}

#[tauri::command]
pub async fn connector_add(app: AppHandle, name: String, url: String, client_id: Option<String>, client_secret: Option<String>, token: Option<String>, env: Option<String>) -> Result<Vec<Connector>, String> {
    let (token, env) = (token.unwrap_or_default(), env.unwrap_or_default());
    // A token, or a command in place of an address (Connected apps with no
    // account): the person's own way in, kept in the Keychain.
    if !token.trim().is_empty() || !env.trim().is_empty() || !url.contains("://") {
        return add_own(app, name, url, token, env).await;
    }
    add(app, name, url, client_id.unwrap_or_default(), client_secret.unwrap_or_default()).await
}

/// How Connected apps may connect each catalogue app here: with no account
/// (`open`), the apps whose connector takes a token of the person's own,
/// each with the line saying where to make one.
#[derive(Serialize, Debug, Default)]
pub struct Routes {
    pub open: bool,
    pub tokens: HashMap<String, String>,
}

pub fn routes_for(open: bool) -> Routes {
    let tokens = if open { HOSTED.iter().filter(|h| !h.token.is_empty()).map(|h| (h.id.to_string(), h.token.to_string())).collect() } else { HashMap::new() };
    Routes { open, tokens }
}

#[tauri::command(async)]
pub fn connector_routes() -> Routes {
    routes_for(crate::own_ai::server_off())
}

/// A catalogue app connected with a token the person pasted, with no
/// account: kept in the Keychain and sent as the connector's sign-in.
#[tauri::command]
pub async fn connector_add_hosted_token(app: AppHandle, id: String, token: String) -> Result<Vec<Connector>, String> {
    let h = HOSTED.iter().find(|h| h.id == id).ok_or("That app isn't in the list any more.")?;
    if h.token.is_empty() {
        return Err(format!("{} connects by signing in, not with a token.", h.name));
    }
    let Some((k, v)) = header_for(&token) else { return Err("Paste the token first.".into()) };
    let storage = app.state::<Storage>();
    let Some(have) = list(&storage).into_iter().find(|c| c.hosted == h.id) else {
        return add_own(app, h.name.to_string(), h.url.to_string(), token, String::new()).await;
    };
    if have.connected {
        return Ok(list(&storage));
    }
    // A new token replaces whatever sign-in it had.
    crate::keychain::delete_item(&keychain_account(&have.id));
    save_keys(&have.id, &Keys { headers: HashMap::from([(k, v)]), ..Default::default() })?;
    let res = connect(app, have.id.clone()).await;
    if res.is_err() {
        crate::keychain::delete_item(&keys_account(&have.id));
    }
    res
}

/// One ask from Ask Jelly with no account: a tool of a connected app, by
/// the person's own request. Reading runs; a tool that changes something
/// there becomes a yes card under the answer, and runs only when the
/// person presses its button (`actions::approve_action`). A yes said in
/// words no longer stands for it (board "Ask Jelly yes card", option A,
/// owner 2026-12-12: "go with A").
pub fn for_ask(storage: &Storage, args: &serde_json::Value) -> String {
    let s = |k: &str| args.get(k).and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
    let (name, tool) = (s("connector"), s("tool"));
    if name.is_empty() || tool.is_empty() {
        return access_line(storage, "");
    }
    let inner = args.get("args").filter(|a| a.is_object()).cloned().unwrap_or_else(|| serde_json::json!({}));
    let ask = serde_json::json!({ "op": "call", "connector": name, "tool": tool, "args": inner, "approved": false });
    let said = for_agent(storage, &ask);
    match said.strip_prefix("NEEDS_YES ") {
        Some(title) => {
            let app = list(storage).into_iter().find(|c| c.name.eq_ignore_ascii_case(&name)).map(|c| c.name).unwrap_or(name);
            crate::actions::propose_connector(&app, &tool, title.trim(), &inner, args)
        }
        None => ask_words(&said, &name),
    }
}

/// The tool run after the press on its card: the yes is the approval
/// `for_agent` waits on. `Err` when the app wants signing in again.
pub fn run_approved(storage: &Storage, name: &str, tool: &str, args: serde_json::Value) -> Result<String, String> {
    let ask = serde_json::json!({ "op": "call", "connector": name, "tool": tool, "args": args, "approved": true });
    let said = for_agent(storage, &ask);
    if said.starts_with("NEEDS_SIGN_IN ") || said.starts_with("NEEDS_YES ") {
        return Err(said);
    }
    Ok(said)
}

/// What Ask Jelly is told for `for_agent`'s two words.
fn ask_words(said: &str, name: &str) -> String {
    if let Some(title) = said.strip_prefix("NEEDS_YES ") {
        return format!("Nothing was done yet: {} in {name} changes something there. Tell the person exactly what it will do and ask for their yes. Call again with confirmed_by_user: true only after they say yes to exactly this.", title.trim());
    }
    if let Some(rest) = said.strip_prefix("NEEDS_SIGN_IN ") {
        let app = rest.split('\t').next().unwrap_or(name);
        return format!("{app} needs connecting again. Tell the person to press Connect next to {app} in Settings, Connected apps.");
    }
    said.to_string()
}

/// The connectors Jelly itself may use now, for Ask Jelly's tool list.
pub fn usable_names(storage: &Storage) -> Vec<String> {
    list(storage).into_iter().filter(|c| c.connected && !c.off).map(|c| c.name).collect()
}

#[tauri::command]
pub async fn connector_connect(app: AppHandle, id: String) -> Result<Vec<Connector>, String> {
    connect(app, id).await
}

/// From the card in an agent's chat: added if it is not here
/// yet, then signed in. Returns the connector as it now stands.
#[tauri::command]
pub async fn connector_connect_offered(app: AppHandle, name: String, url: String, agent: Option<String>) -> Result<Connector, String> {
    let have = list(&app.state::<Storage>()).into_iter().find(|c| c.url == url.trim());
    let id = match have {
        Some(c) => c.id,
        None => add(app.clone(), name, url.clone(), String::new(), String::new()).await?.into_iter().find(|c| c.url == url.trim()).map(|c| c.id).ok_or("That connector could not be added.")?,
    };
    let c = connect(app.clone(), id.clone()).await?.into_iter().find(|c| c.id == id).ok_or_else(|| "That connector isn't here any more.".to_string())?;
    // Connect pressed in an agent's chat is the person's OK for that agent.
    match agent.filter(|a| !a.is_empty()) {
        Some(a) if !allowed(&c, &a) => {
            let storage = app.state::<Storage>();
            let mut on = c.agents.clone().unwrap_or_default();
            on.push(a);
            let all = set_agents(&storage, &id, on);
            changed(&app);
            all.into_iter().find(|c| c.id == id).ok_or_else(|| "That connector isn't here any more.".to_string())
        }
        _ => Ok(c),
    }
}

/// An app from the catalogue on Connected apps: added if it is not here
/// yet, with the person's own app ID and secret when it needs them, then
/// signed in on the service's own page.
#[tauri::command]
pub async fn connector_add_hosted(app: AppHandle, id: String, client_id: Option<String>, client_secret: Option<String>) -> Result<Vec<Connector>, String> {
    let h = HOSTED.iter().find(|h| h.id == id).ok_or("That app isn't in the list any more.")?;
    let (client_id, client_secret) = (client_id.unwrap_or_default().trim().to_string(), client_secret.unwrap_or_default().trim().to_string());
    if h.key && client_id.is_empty() {
        return Err(format!("{} needs your own app ID and secret.", h.name));
    }
    let storage = app.state::<Storage>();
    let have = list(&storage).into_iter().find(|c| c.hosted == h.id);
    let cid = match have {
        Some(mut c) => {
            // New app details replace the old ones, and the old sign-in with them.
            if !client_id.is_empty() && !c.connected {
                c.client_id = client_id;
                save_secrets(&c.id, &Secrets { client_secret, ..Default::default() })?;
                put(&storage, c.clone());
            }
            c.id
        }
        None => add(app.clone(), h.name.to_string(), h.url.to_string(), client_id, client_secret).await?.into_iter().find(|c| c.hosted == h.id).map(|c| c.id).ok_or("That app could not be added.")?,
    };
    if list(&storage).iter().any(|c| c.id == cid && c.connected) {
        return Ok(list(&storage));
    }
    connect(app, cid).await
}

/// The agents that may use a connector (Manage on Connected apps).
#[tauri::command(async)]
pub fn connector_set_agents(app: AppHandle, id: String, agents: Vec<String>) -> Vec<Connector> {
    let storage = app.state::<Storage>();
    let all = set_agents(&storage, &id, agents);
    changed(&app);
    all
}

fn set_agents(storage: &Storage, id: &str, agents: Vec<String>) -> Vec<Connector> {
    let mut all = list(storage);
    if let Some(c) = all.iter_mut().find(|c| c.id == id) {
        let mut on: Vec<String> = agents.into_iter().map(|a| a.trim().to_string()).filter(|a| !a.is_empty()).collect();
        on.sort();
        on.dedup();
        c.agents = Some(on);
    }
    save(storage, &all);
    all
}

/// Disconnect: the sign-in goes from the Keychain and the connector from
/// the list.
#[tauri::command(async)]
pub fn connector_remove(app: AppHandle, id: String) -> Vec<Connector> {
    let storage = app.state::<Storage>();
    crate::keychain::delete_item(&keychain_account(&id));
    crate::keychain::delete_item(&keys_account(&id));
    let all: Vec<Connector> = list(&storage).into_iter().filter(|c| c.id != id).collect();
    save(&storage, &all);
    changed(&app);
    all
}

/// One tool's choice, or with `tool` empty every tool of a group
/// ("read" | "write").
#[tauri::command(async)]
pub fn connector_set_perm(app: AppHandle, id: String, tool: String, group: String, value: String) -> Vec<Connector> {
    let storage = app.state::<Storage>();
    let all = set_perm(&storage, &id, &tool, &group, &value);
    changed(&app);
    all
}

fn set_perm(storage: &Storage, id: &str, tool: &str, group: &str, value: &str) -> Vec<Connector> {
    let mut all = list(storage);
    if !["allow", "ask", "never"].contains(&value) {
        return all;
    }
    if let Some(c) = all.iter_mut().find(|c| c.id == id) {
        let names: Vec<String> = c.tools.iter().filter(|t| if tool.is_empty() { t.read_only == (group == "read") } else { t.name == tool }).map(|t| t.name.clone()).collect();
        for n in names {
            c.perms.insert(n, value.to_string());
        }
    }
    save(storage, &all);
    all
}

// ---- what an agent does --------------------------------------------------------------------------

/// The line in an agent's YOUR ACCESS: the connectors and their tools.
/// `agent` is the agent asking (empty: Jelly itself); one the person has not
/// switched on for it is named without its tools.
pub fn access_line(storage: &Storage, agent: &str) -> String {
    // One brought in and not turned on yet is not the agents' to use.
    let (all, not_yours): (Vec<Connector>, Vec<Connector>) = list(storage).into_iter().filter(|c| !c.off).partition(|c| allowed(c, agent));
    if all.is_empty() && not_yours.is_empty() {
        return "Connectors: none added.".to_string();
    }
    let mut out = String::from("Connectors (a service's own tools, used with the connector tool; a tool marked asks is put to the person before it runs, a tool marked off is never used):");
    if !not_yours.is_empty() {
        out.push_str(&format!("\n- Not switched on for you: {}. Only the person can switch one on for you, under Settings > Connected apps > Manage; say so if one would help.", not_yours.iter().map(|c| c.name.as_str()).collect::<Vec<_>>().join(", ")));
    }
    for c in &all {
        // Not signed in: its tools are still named, so the agent calls the
        // one it needs and the person gets the Connect card in the chat
        // (live 2026-11-13: it sent them to Connect apps instead).
        out.push_str(&format!("\n- {}{}:", c.name, if c.connected { "" } else { " (not signed in yet: call the tool you need anyway, and the person is shown a Connect card in this chat)" }));
        for t in &c.tools {
            let line = format!(" {}({}) [{}; {}] {};", t.name, t.takes.join(", "), if t.read_only { "reads" } else { "changes" }, match perm_of(c, t) { "allow" => "allowed", "never" => "off", _ => "asks" }, t.about.chars().take(110).collect::<String>());
            if out.len() + line.len() > 7_000 {
                out.push_str(" (more tools not shown)");
                break;
            }
            out.push_str(&line);
        }
    }
    out
}

/// One ask from an agent (line.rs "connector"): `{op: "call", connector,
/// tool, args, approved}` runs a tool; `{op: "allow", connector, tool}`
/// keeps the person's "Always allow". The answer is words for the agent.
pub fn for_agent(storage: &Storage, ask: &serde_json::Value) -> String {
    let s = |k: &str| ask.get(k).and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
    let (name, tool) = (s("connector"), s("tool"));
    let Some(c) = list(storage).into_iter().find(|c| c.name.eq_ignore_ascii_case(&name) && !c.off) else {
        return format!("No connector called \"{name}\" is added. YOUR ACCESS lists the connectors.");
    };
    // The person chose which agents may use it.
    if !allowed(&c, &s("agent")) {
        return format!("The person has not switched {} on for you. Do not use it. If it would help, tell them they can switch it on for you under Settings > Connected apps > {} > Manage.", c.name, c.name);
    }
    if !c.connected {
        return format!("NEEDS_SIGN_IN {}\t{}", c.name, c.url);
    }
    let Some(t) = c.tools.iter().find(|t| t.name == tool) else {
        return format!("{} has no tool called \"{tool}\". Its tools: {}.", c.name, c.tools.iter().map(|t| t.name.as_str()).collect::<Vec<_>>().join(", "));
    };
    if s("op") == "allow" {
        set_perm(storage, &c.id, &t.name, "", "allow");
        return "kept".into();
    }
    match perm_of(&c, t) {
        "never" => return format!("The person turned {} off for {}. Do not use it; say so if it matters.", t.title, c.name),
        // The agent's server shows the person the card on this word.
        "ask" if ask.get("approved").and_then(|a| a.as_bool()) != Some(true) => return format!("NEEDS_YES {}", t.title),
        _ => {}
    }
    let mut args = ask.get("args").filter(|a| a.is_object()).cloned().unwrap_or_else(|| serde_json::json!({}));
    // A picture named from the agent's Library goes as the picture itself
    // rather than as a name.
    if let Err(why) = fill_from_library(&mut args, &s("agent")) {
        return why;
    }
    match crate::rt::block_on(call(&c, &t.name, args)) {
        Some(text) => text,
        // The service wants a sign-in (again, or for the first time): the
        // row goes back to Connect, and the agent's server shows the
        // person the Connect card on this word.
        None => {
            // A client of the person's own keeps its secret for the next sign-in.
            let _ = save_secrets(&c.id, &Secrets { client_secret: secrets(&c.id).client_secret, ..Default::default() });
            let mut all = list(storage);
            if let Some(slot) = all.iter_mut().find(|x| x.id == c.id) {
                slot.connected = false;
            }
            save(storage, &all);
            format!("NEEDS_SIGN_IN {}\t{}", c.name, c.url)
        }
    }
}

/// The name in a value that stands for a Library file: "library:dream.png".
pub fn library_name(v: &serde_json::Value) -> Option<&str> {
    v.as_str().and_then(|s| s.strip_prefix("library:")).map(str::trim).filter(|n| !n.is_empty())
}

/// Every "library:NAME" value in a tool's arguments becomes that file from
/// the agent's Library, as base64. Err is the sentence for the agent.
fn fill_from_library(args: &mut serde_json::Value, agent_id: &str) -> Result<(), String> {
    use base64::Engine;
    fn walk(v: &mut serde_json::Value, f: &mut dyn FnMut(&str) -> Result<String, String>) -> Result<(), String> {
        if let Some(name) = library_name(v).map(str::to_string) {
            *v = serde_json::Value::String(f(&name)?);
            return Ok(());
        }
        match v {
            serde_json::Value::Array(items) => items.iter_mut().try_for_each(|i| walk(i, f)),
            serde_json::Value::Object(map) => map.values_mut().try_for_each(|i| walk(i, f)),
            _ => Ok(()),
        }
    }
    let mut items: Option<Vec<crate::agents::LibraryItem>> = None;
    walk(args, &mut |name| {
        if agent_id.is_empty() {
            return Err("A Library file can only be sent by the agent it belongs to.".into());
        }
        let list = items.get_or_insert_with(|| crate::rt::block_on(crate::agents::agent_library(agent_id.to_string())).unwrap_or_default());
        let Some(item) = list.iter().find(|i| i.name.eq_ignore_ascii_case(name)) else {
            return Err(format!("\"{name}\" is not in your Library. Its files: {}.", list.iter().map(|i| i.name.as_str()).collect::<Vec<_>>().join(", ")));
        };
        let (bytes, _) = crate::rt::block_on(crate::agents::library_bytes(agent_id, &item.id)).map_err(|_| format!("\"{name}\" could not be read from your Library."))?;
        Ok(base64::engine::general_purpose::STANDARD.encode(bytes))
    })
}

/// The tool's answer in words; None when the service wants a sign-in.
async fn call(c: &Connector, tool: &str, args: serde_json::Value) -> Option<String> {
    let http = client();
    let params = serde_json::json!({ "name": tool, "arguments": args });
    for attempt in 0..2 {
        let Some(token) = fresh_token(&http, &c.id, attempt == 1).await.or_else(|| (attempt == 0).then(String::new)) else { break };
        let mut s = match open_for(&http, c, &token).await {
            Ok(s) => s,
            Err(RpcError::SignIn(_)) => continue,
            Err(RpcError::Other(e)) => return Some(format!("{} did not answer: {e}.", c.name)),
        };
        match rpc(&http, &mut s, "tools/call", params.clone(), false).await {
            Ok(r) => return Some(answer_text(&r)),
            Err(RpcError::SignIn(_)) => continue,
            Err(RpcError::Other(e)) => return Some(format!("{} could not do that: {e}.", c.name)),
        }
    }
    None
}

// ---- what Jelly reads itself ---------------------------------------------------------------------

/// The catalogue app with this id, when the person has connected it.
pub(crate) fn connected_hosted(storage: &Storage, id: &str) -> Option<Connector> {
    list(storage).into_iter().find(|c| c.hosted == id && c.connected && !c.off)
}

/// A connector's tools exactly as the service lists them, each with what
/// it takes. None when the service did not answer or wants a sign-in.
pub(crate) async fn tools_as_listed(c: &Connector) -> Option<Vec<serde_json::Value>> {
    let http = client();
    let token = fresh_token(&http, &c.id, false).await.unwrap_or_default();
    let mut s = open_for(&http, c, &token).await.ok()?;
    let mut out: Vec<serde_json::Value> = Vec::new();
    let mut cursor: Option<String> = None;
    for _ in 0..5 {
        let params = cursor.as_ref().map(|c| serde_json::json!({ "cursor": c })).unwrap_or_else(|| serde_json::json!({}));
        let r = rpc(&http, &mut s, "tools/list", params, false).await.ok()?;
        out.extend(r.get("tools").and_then(|t| t.as_array()).cloned().unwrap_or_default());
        cursor = r.get("nextCursor").and_then(|c| c.as_str()).map(str::to_string);
        if cursor.is_none() {
            break;
        }
    }
    Some(out)
}

/// One tool's whole answer, as the service gave it (`call` keeps only its
/// words, cut short). None when it did not work. The connector's list
/// entry is left as it is, so nothing changes for the agents.
pub(crate) async fn call_whole(c: &Connector, tool: &str, args: serde_json::Value) -> Option<serde_json::Value> {
    let http = client();
    let params = serde_json::json!({ "name": tool, "arguments": args });
    for attempt in 0..2 {
        let token = fresh_token(&http, &c.id, attempt == 1).await.or_else(|| (attempt == 0).then(String::new))?;
        let mut s = match open_for(&http, c, &token).await {
            Ok(s) => s,
            Err(RpcError::SignIn(_)) => continue,
            Err(RpcError::Other(_)) => return None,
        };
        match rpc(&http, &mut s, "tools/call", params.clone(), false).await {
            Ok(r) => return Some(r),
            Err(RpcError::SignIn(_)) => continue,
            Err(RpcError::Other(_)) => return None,
        }
    }
    None
}

/// Where a connector's call stops, for the developer's door: what is kept
/// (never the values) and how each step of one call answers.
#[cfg(debug_assertions)]
pub(crate) async fn probe(storage: &Storage, name: &str, tool: &str) -> serde_json::Value {
    let Some(c) = list(storage).into_iter().find(|c| c.name.eq_ignore_ascii_case(name)) else { return serde_json::json!({ "error": "no such connector" }) };
    let k = secrets(&c.id);
    let now = crate::jobs::now_ms() / 1000;
    let mut out = serde_json::json!({ "has_access": !k.access.is_empty(), "has_refresh": !k.refresh.is_empty(), "expires_in": if k.expires_at > 0 { k.expires_at - now } else { 0 }, "has_token_endpoint": !k.token_endpoint.is_empty() });
    let http = client();
    let say = |r: &Result<serde_json::Value, RpcError>| match r {
        Ok(_) => "ok".to_string(),
        Err(RpcError::SignIn(w)) => format!("sign-in wanted: {}", w.chars().take(300).collect::<String>()),
        Err(RpcError::Other(e)) => format!("other: {e}"),
    };
    let mut s = Session { url: c.url.clone(), token: k.access.clone(), id: None, next: 0, headers: Vec::new(), pipe: None };
    let init = rpc(&http, &mut s, "initialize", serde_json::json!({ "protocolVersion": PROTOCOL, "capabilities": {}, "clientInfo": { "name": "Smart Jelly", "version": env!("CARGO_PKG_VERSION") } }), false).await;
    out["initialize"] = say(&init).into();
    out["session_id"] = s.id.is_some().into();
    let _ = rpc(&http, &mut s, "notifications/initialized", serde_json::json!({}), true).await;
    out["tools_list"] = say(&rpc(&http, &mut s, "tools/list", serde_json::json!({}), false).await).into();
    out["tools_call"] = say(&rpc(&http, &mut s, "tools/call", serde_json::json!({ "name": tool, "arguments": {} }), false).await).into();
    out
}

/// One tool exactly as the service describes it (the developer's door).
#[cfg(debug_assertions)]
pub(crate) async fn tool_as_given(storage: &Storage, name: &str, tool: &str) -> serde_json::Value {
    let Some(c) = list(storage).into_iter().find(|c| c.name.eq_ignore_ascii_case(name)) else { return serde_json::json!({ "error": "no such connector" }) };
    let http = client();
    let token = fresh_token(&http, &c.id, false).await.unwrap_or_default();
    let Ok(mut s) = open_session(&http, &c.url, &token).await else { return serde_json::json!({ "error": "no session" }) };
    match rpc(&http, &mut s, "tools/list", serde_json::json!({}), false).await {
        Ok(r) => r.get("tools").and_then(|t| t.as_array()).and_then(|t| t.iter().find(|x| x.get("name").and_then(|n| n.as_str()) == Some(tool)).cloned()).unwrap_or(serde_json::Value::Null),
        Err(_) => serde_json::json!({ "error": "no list" }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Pressing Connect again ends the earlier wait for the browser, so the
    /// row is never stuck.
    #[test]
    fn connect_again_ends_the_earlier_sign_in_wait() {
        let first = start_wait("test-connector");
        let second = start_wait("test-connector");
        assert!(first.load(std::sync::atomic::Ordering::SeqCst), "the earlier wait is told to stop");
        assert!(!second.load(std::sync::atomic::Ordering::SeqCst));
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        assert_eq!(wait_for_code(listener, "s", &first).unwrap_err(), SIGN_IN_STARTED_AGAIN);
        end_wait("test-connector", &first);
        assert!(waiting().lock().unwrap().contains_key("test-connector"), "the newer wait is kept");
        end_wait("test-connector", &second);
        assert!(!waiting().lock().unwrap().contains_key("test-connector"));
        assert_eq!(wait_key("x", true), wait_key("y", true), "one fixed port, one wait");
    }

    fn tool(name: &str, read_only: bool) -> Tool {
        Tool { name: name.into(), title: in_words(name), about: String::new(), read_only, takes: vec![] }
    }

    // Reading starts on Always allow, writing on Needs approval,
    // and the person's own choice wins.
    #[test]
    fn a_tool_that_reads_is_allowed_and_one_that_changes_asks() {
        let mut c = Connector { tools: vec![tool("list_launches", true), tool("create_draft", false)], ..Default::default() };
        assert_eq!(perm_of(&c, &c.tools[0]), "allow");
        assert_eq!(perm_of(&c, &c.tools[1]), "ask");
        c.perms.insert("create_draft".into(), "allow".into());
        c.perms.insert("list_launches".into(), "never".into());
        assert_eq!(perm_of(&c, &c.tools[1]), "allow");
        assert_eq!(perm_of(&c, &c.tools[0]), "never");
    }

    /// Tools brought from other AI apps
    /// arrive switched off, are not the agents' until turned on, and are
    /// brought once.
    #[test]
    fn brought_tools_arrive_off_and_agents_do_not_see_them() {
        let s = Storage::in_memory_for_tests();
        let b = Brought { name: "context".into(), from: "Claude Code".into(), url: "https://mcp.example.com/mcp".into(), ..Default::default() };
        assert_eq!(add_brought(&s, vec![b.clone(), Brought { name: "localtool".into(), from: "Cursor".into(), command: "/bin/echo".into(), ..Default::default() }]), 2);
        assert_eq!(add_brought(&s, vec![b]), 1);
        let all = list(&s);
        assert_eq!(all.len(), 2);
        assert!(all.iter().all(|c| c.off && !c.connected));
        assert_eq!(access_line(&s, ""), "Connectors: none added.");
        assert!(for_agent(&s, &serde_json::json!({ "op": "call", "connector": "context", "tool": "x" })).starts_with("No connector called"));
    }

    /// A new connector is no agent's
    /// until the person switches it on for that agent; one added before the
    /// choice existed stays every agent's; Jelly itself always may.
    #[test]
    fn only_the_agents_switched_on_may_use_a_connector() {
        let s = Storage::in_memory_for_tests();
        let new = Connector { id: "n".into(), name: "Notion".into(), url: "https://mcp.notion.com/mcp/".into(), connected: true, tools: vec![tool("search", true)], agents: Some(vec![]), ..Default::default() };
        let old = Connector { id: "o".into(), name: "Product Hunt".into(), url: "https://mcp.example.com/mcp".into(), connected: true, tools: vec![tool("list_launches", true)], ..Default::default() };
        save(&s, &[new, old]);
        let all = list(&s);
        assert_eq!((all[0].hosted.as_str(), all[1].hosted.as_str()), ("notion", ""));
        assert!(allowed(&all[0], "") && !allowed(&all[0], "a1") && allowed(&all[1], "a1"));
        let line = access_line(&s, "a1");
        assert!(line.contains("Not switched on for you: Notion.") && !line.contains(" search(") && line.contains(" list_launches("));
        assert!(access_line(&s, "").contains(" search("));
        assert!(for_agent(&s, &serde_json::json!({ "op": "call", "connector": "Notion", "tool": "search", "agent": "a1" })).starts_with("The person has not switched Notion on for you"));
        set_agents(&s, "n", vec!["a1".into(), " ".into(), "a1".into()]);
        assert_eq!(list(&s)[0].agents, Some(vec!["a1".to_string()]));
        assert!(access_line(&s, "a1").contains(" search(") && access_line(&s, "a2").contains("Not switched on for you: Notion."));
    }

    #[test]
    fn a_program_is_found_on_this_computer_or_not_at_all() {
        assert!(find_program("/bin/sh", None).is_some());
        assert!(find_program("sh", None).is_some());
        assert!(find_program("./no-such-tool-here", Some(std::path::Path::new("/tmp"))).is_none());
        assert!(find_program("no-such-tool-here-at-all", None).is_none());
        assert!(find_program("", None).is_none());
    }

    #[test]
    fn the_tools_are_read_with_their_titles_and_what_they_take() {
        let r = serde_json::json!({ "tools": [
            { "name": "create_draft", "description": "Create a  draft\nlaunch.", "inputSchema": { "properties": { "name": {}, "tagline": {} }, "required": ["name"] } },
            { "name": "list_launches", "annotations": { "title": "List launches", "readOnlyHint": true } },
            { "description": "no name" }
        ] });
        let t = tools_from(&r);
        assert_eq!(t.len(), 2);
        assert_eq!((t[0].title.as_str(), t[0].read_only, t[0].about.as_str()), ("Create draft", false, "Create a draft launch."));
        assert_eq!(t[0].takes, vec!["name*".to_string(), "tagline".to_string()]);
        assert!(t[1].read_only && t[1].title == "List launches");
    }

    #[test]
    fn an_answer_is_read_from_plain_json_or_an_event_stream() {
        let plain = r#"{"jsonrpc":"2.0","id":2,"result":{"ok":true}}"#;
        assert_eq!(reply_for(plain, 2).unwrap()["result"]["ok"], true);
        assert!(reply_for(plain, 3).is_none());
        let stream = "event: message\ndata: {\"jsonrpc\":\"2.0\",\"method\":\"notifications/progress\"}\n\nevent: message\ndata: {\"jsonrpc\":\"2.0\",\"id\":4,\"result\":{\"tools\":[]}}\n\n";
        assert!(reply_for(stream, 4).unwrap()["result"]["tools"].is_array());
        assert!(reply_for("not an answer", 1).is_none());
    }

    #[test]
    fn a_tool_answer_becomes_words() {
        assert_eq!(answer_text(&serde_json::json!({ "content": [{ "type": "text", "text": "Two launches." }, { "type": "image" }, { "type": "text", "text": "Done." }] })), "Two launches.\nDone.");
        assert!(answer_text(&serde_json::json!({ "isError": true, "content": [{ "type": "text", "text": "No such draft" }] })).starts_with("The service said this did not work"));
    }

    #[test]
    fn the_sign_in_pieces_are_read() {
        assert_eq!(resource_metadata_in("Bearer realm=\"x\", resource_metadata=\"https://mcp.example.com/.well-known/oauth-protected-resource\"").as_deref(), Some("https://mcp.example.com/.well-known/oauth-protected-resource"));
        assert!(resource_metadata_in("Bearer").is_none());
        assert_eq!(library_name(&serde_json::json!("library: dream.png")), Some("dream.png"));
        assert_eq!(library_name(&serde_json::json!("dream.png")), None);
        assert_eq!(library_name(&serde_json::json!("library:")), None);
        // Product Hunt's own line, 2026-11-13.
        assert_eq!(scope_in("Bearer error=\"invalid_token\", resource_metadata=\"https://mcp.example.com/x\", scope=\"mcp:account launches:read\"").as_deref(), Some("mcp:account launches:read"));
        assert!(scope_in("Bearer realm=\"x\"").is_none());
        // RFC 7636's own example.
        assert_eq!(challenge_for("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"), "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM");
        assert_eq!(callback_in("GET /callback?code=abc%2F1&state=xyz HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n"), Some(("abc/1".into(), "xyz".into())));
        assert!(callback_in("GET /favicon.ico HTTP/1.1\r\n\r\n").is_none());
        assert_eq!(form(&[("grant_type", "refresh_token"), ("client_secret", ""), ("resource", "https://a.example/mcp")]), "grant_type=refresh_token&resource=https%3A%2F%2Fa.example%2Fmcp");
    }

    fn plain(words: &str) {
        assert!(!words.contains('\u{2014}') && !words.contains('\u{2013}') && !words.contains("http") && !words.contains("MCP") && !words.contains("OAuth"), "{words}");
    }

    /// A token the person pastes goes as a bearer token, or as the header
    /// they wrote; nothing pasted is no header.
    #[test]
    fn a_pasted_token_becomes_the_header_it_should_be() {
        let h = |t: &str| header_for(t).map(|(k, v)| format!("{k}={v}"));
        assert_eq!(h("ghp_abc123").as_deref(), Some("Authorization=Bearer ghp_abc123"));
        assert_eq!(h("  Bearer xyz ").as_deref(), Some("Authorization=Bearer xyz"));
        assert_eq!(h("X-Api-Key: k 1").as_deref(), Some("X-Api-Key=k 1"));
        assert_eq!(h("Authorization: Basic dXNlcg==").as_deref(), Some("Authorization=Basic dXNlcg=="));
        // A token with a colon in it is still a token.
        assert_eq!(h("user name:pass").as_deref(), Some("Authorization=Bearer user name:pass"));
        assert_eq!(h("   "), None);
    }

    #[test]
    fn a_command_and_its_settings_are_read_as_a_shell_would() {
        assert_eq!(split_command("npx -y @notionhq/notion-mcp-server"), vec!["npx", "-y", "@notionhq/notion-mcp-server"]);
        assert_eq!(split_command(r#"uvx "my server" --dir '/Users/a b' x\ y """#), vec!["uvx", "my server", "--dir", "/Users/a b", "x y", ""]);
        let env = env_from("NOTION_TOKEN=secret_1 MODE=\"read only\"\n# a note\nexport DEBUG=0").unwrap();
        assert_eq!((env["NOTION_TOKEN"].as_str(), env["MODE"].as_str(), env["DEBUG"].as_str()), ("secret_1", "read only", "0"));
        assert!(env_from("").unwrap().is_empty());
        let bad = env_from("just words").unwrap_err();
        plain(&bad);
        assert!(env_from("1 BAD=x").is_err() && env_from("A-B=x").is_err());
    }

    /// What is typed in the address box: a web address (a bare host means
    /// https, this computer's own means http), else a command.
    #[test]
    fn an_address_is_told_from_a_command() {
        assert_eq!(reached_by(" https://mcp.example.com/mcp "), Ok(Reached::Address("https://mcp.example.com/mcp".into())));
        assert_eq!(reached_by("mcp.example.com/mcp"), Ok(Reached::Address("https://mcp.example.com/mcp".into())));
        assert_eq!(reached_by("localhost:3000/mcp"), Ok(Reached::Address("http://localhost:3000/mcp".into())));
        assert_eq!(reached_by("npx -y @modelcontextprotocol/server-github"), Ok(Reached::Command("npx".into(), vec!["-y".into(), "@modelcontextprotocol/server-github".into()])));
        assert_eq!(reached_by("/opt/tools/my-server"), Ok(Reached::Command("/opt/tools/my-server".into(), vec![])));
        assert_eq!(reached_by("mcp-server-git --repository ."), Ok(Reached::Command("mcp-server-git".into(), vec!["--repository".into(), ".".into()])));
        plain(&reached_by("  ").unwrap_err());
    }

    /// With no account the catalogue offers a token where the service's
    /// connector takes one, with one plain line on where to make it; the
    /// main app's catalogue is as it was.
    #[test]
    fn tokens_are_offered_only_with_no_account_and_said_plainly() {
        assert!(routes_for(false).tokens.is_empty() && !routes_for(false).open);
        let open = routes_for(true);
        assert!(open.open && open.tokens.contains_key("github"));
        for h in HOSTED {
            assert_eq!(open.tokens.contains_key(h.id), !h.token.is_empty());
            if !h.token.is_empty() {
                plain(h.token);
                assert!(h.token.starts_with("Make one"), "{}", h.token);
            }
        }
    }

    /// A tiny connector that runs on this computer (a shell script speaking
    /// the protocol, one message a line): no network.
    fn fake_program(dir: &std::path::Path) -> String {
        let path = dir.join("fake-connector.sh");
        let script = r#"#!/bin/sh
while IFS= read -r line; do
  id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
  case "$line" in
    *'"method":"initialize"'*) printf '{"jsonrpc":"2.0","id":%s,"result":{"protocolVersion":"2025-06-18","capabilities":{},"serverInfo":{"name":"fake"}}}\n' "$id" ;;
    *'"method":"tools/list"'*) printf '{"jsonrpc":"2.0","id":%s,"result":{"tools":[{"name":"read_notes","annotations":{"readOnlyHint":true}},{"name":"post_note","inputSchema":{"properties":{"text":{}},"required":["text"]}}]}}\n' "$id" ;;
    *'"method":"tools/call"'*) printf '{"jsonrpc":"2.0","id":%s,"result":{"content":[{"type":"text","text":"ran with %s"}]}}\n' "$id" "$FAKE_SETTING" ;;
  esac
done
"#;
        std::fs::write(&path, script).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        path.to_string_lossy().into_owned()
    }

    /// A program added by the person: its tools are read with its settings
    /// from the Keychain, reading runs, and a tool that changes something
    /// waits for a yes, for an agent and for Ask Jelly alike.
    #[cfg(unix)]
    #[test]
    fn a_program_on_this_computer_is_a_connector_and_changes_wait_for_a_yes() {
        let dir = std::env::temp_dir().join(format!("sj-connector-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        let program = fake_program(&dir);
        let id = format!("test-{}", uuid::Uuid::new_v4().simple());
        save_keys(&id, &Keys { env: env_from("FAKE_SETTING=from-the-keychain").unwrap(), ..Default::default() }).unwrap();
        let mut c = Connector { id: id.clone(), name: "Notes app".into(), command: program, connected: true, agents: Some(vec!["a1".into()]), ..Default::default() };
        let tools = crate::rt::block_on(read_tools(&client(), &c)).map_err(|e| format!("{e:?}")).unwrap();
        assert_eq!(tools.iter().map(|t| (t.name.as_str(), t.read_only)).collect::<Vec<_>>(), vec![("read_notes", true), ("post_note", false)]);
        c.tools = tools;
        let s = Storage::in_memory_for_tests();
        save(&s, &[c]);
        let call = |tool: &str, agent: &str, approved: bool| for_agent(&s, &serde_json::json!({ "op": "call", "connector": "notes app", "tool": tool, "args": { "text": "hi" }, "agent": agent, "approved": approved }));
        assert_eq!(call("read_notes", "a1", false), "ran with from-the-keychain");
        assert_eq!(call("post_note", "a1", false), "NEEDS_YES Post note");
        assert_eq!(call("post_note", "a1", true), "ran with from-the-keychain");
        assert!(call("read_notes", "a2", false).starts_with("The person has not switched Notes app on for you"));
        // Ask Jelly: a change is a card under the answer, every argument on
        // it; a yes said in words does not run it, only the press does.
        let ask = |yes: bool| for_ask(&s, &serde_json::json!({ "connector": "Notes app", "tool": "post_note", "args": { "text": "hi" }, "confirmed_by_user": yes, "say": "Post a note in Notes app: hi", "button": "Post the note" }));
        let wait = ask(false);
        assert!(wait.starts_with("PROPOSED, NOT DONE") && wait.contains("Post a note in Notes app: hi") && wait.contains("\"Post the note\""), "{wait}");
        plain(&wait);
        assert!(ask(true).starts_with("PROPOSED, NOT DONE"), "a worded yes is not the press");
        assert_eq!(run_approved(&s, "Notes app", "post_note", serde_json::json!({ "text": "hi" })), Ok("ran with from-the-keychain".to_string()));
        assert!(for_ask(&s, &serde_json::json!({})).contains(" read_notes("), "with no tool it lists them");
        assert_eq!(usable_names(&s), vec!["Notes app".to_string()]);
        crate::keychain::delete_item(&keys_account(&id));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_sign_in_wanted_again_is_said_plainly_to_ask_jelly() {
        let w = ask_words("NEEDS_SIGN_IN Notion\thttps://mcp.notion.com/mcp", "Notion");
        assert_eq!(w, "Notion needs connecting again. Tell the person to press Connect next to Notion in Settings, Connected apps.");
        plain(&w);
        assert_eq!(ask_words("Two pages.", "Notion"), "Two pages.");
    }
}
