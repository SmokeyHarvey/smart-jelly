//! The person's own Supermemory, connected the way Calendly is, so they
//! can use Smart Jelly with the account they already have.
//!
//! One button: Smart Jelly registers itself with Supermemory's sign-in (it
//! takes any app, with no secret), the browser opens Supermemory's own
//! page, where the person picks the workspace, read only or read and
//! write, and which memories, and the answer comes back to a port on this
//! Mac. The login lives in the Keychain, per build; nothing passes through
//! Smart Jelly's servers.
//!
//! Then three things:
//! * Search when you ask: Ask Jelly and Talk ask their Supermemory too, in
//!   parallel with Jelly's own memory (`memory_search::search`).
//! * Your documents: every 15 minutes what their Supermemory holds,
//!   including what its own connectors bring in (Notion, mail), is read to
//!   this Mac and indexed in parts (`storage_supermemory.rs`).
//! * Keep a copy (off until they turn it on): the people, notes, meeting
//!   notes, open loops and routines Jelly has learned are saved to their
//!   Supermemory under Jelly's own ids; what is gone from Jelly is removed
//!   there too. Raw screen text is never sent.

use crate::storage::{NoteHit, SmDoc, Storage};
use std::io::{BufRead, BufReader, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener};
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::time::Duration;
use tauri::{AppHandle, Emitter, Manager};

const KEYCHAIN_ACCOUNT: &str = "supermemory-tokens";
const AUTH: &str = "https://api.supermemory.ai/api/auth/oauth2";
const API: &str = "https://api.supermemory.ai";
const MCP: &str = "https://mcp.supermemory.ai/mcp";
const SCOPE: &str = "openid profile email offline_access";
const EVERY: Duration = Duration::from_secs(15 * 60);
const LAST_SYNC: &str = "supermemory_last_sync";
const TROUBLE: &str = "supermemory_trouble";
/// "Keep a copy in your Supermemory": off until turned on.
pub const COPY_SETTING: &str = "supermemory_copy";
/// Where the copy goes when the login reaches every memory. Never read
/// back as documents: it is Jelly's own memory already.
const COPY_NAMESPACE: &str = "smart-jelly";
/// How long a question waits for their Supermemory before answering
/// without it.
pub const LIVE_WAIT: Duration = Duration::from_millis(2_500);
/// Speed, for someone with a large memory: documents are read 100 at a time with their text, not
/// one request each; indexed in batches right after, not 20 every five
/// minutes; and the copy is sent 100 at a time. 10,000 documents: minutes.
const PAGE: usize = 100;
/// Pages read per namespace per pass: 20,000 documents.
const PAGES_PER_PASS: usize = 200;
/// Every fourth pass (an hour) also lists every document, to drop the ones
/// deleted in Supermemory; the other passes read only what is new.
const SWEEP_EVERY: u32 = 4;
const INDEX_BATCH: usize = 50;
/// The most one pass spends indexing; the rest goes on in the next.
const INDEX_BUDGET: Duration = Duration::from_secs(10 * 60);
/// New copy items per request, and how long one may take: Supermemory
/// takes a while to accept a batch for memory (100 items ran past 30 s on
/// 2026-11-07).
const COPY_BATCH: usize = 25;
const COPY_WAIT: Duration = Duration::from_secs(120);
/// Changed items are replaced one request each; the rest wait a pass.
const REPLACE_PER_PASS: usize = 60;
/// Marks an item whose batch never answered: it may be there, so it is
/// replaced next time, never added a second time.
const UNCONFIRMED: &str = "unconfirmed";

/// A pass is running (read, index, copy).
static SYNCING: AtomicBool = AtomicBool::new(false);
/// Documents are being read: what the card says "Reading" for.
static READING: AtomicBool = AtomicBool::new(false);
static PASSES: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
/// 0 not known yet, 1 connected, 2 not: so a search does not read the
/// Keychain every time.
static CONNECTED: AtomicU8 = AtomicU8::new(0);

#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, Default)]
struct Tokens {
    access_token: String,
    refresh_token: String,
    expires_at: i64,
    client_id: String,
    email: String,
    name: String,
    /// "write" or "read", as they chose on Supermemory's page.
    permission: String,
    /// "full" for all memories; otherwise only `spaces`.
    scope: String,
    spaces: Vec<String>,
}

impl Tokens {
    fn may_write(&self) -> bool {
        self.permission == "write"
    }
    fn all_memories(&self) -> bool {
        self.scope.is_empty() || self.scope == "full"
    }
}

/// Each build keeps its own login: the refresh token works once
/// (measured 2026-11-07), so a shared one would be used up by the other.
fn account_for(env: Option<&str>) -> String {
    match env {
        Some(e) => format!("{KEYCHAIN_ACCOUNT}.{e}"),
        None => KEYCHAIN_ACCOUNT.to_string(),
    }
}

fn account() -> String {
    account_for(crate::storage::build_env())
}

fn load() -> Option<Tokens> {
    crate::keychain::get_item(&account()).and_then(|s| serde_json::from_str(&s).ok())
}

fn save(t: &Tokens) -> Result<(), String> {
    crate::keychain::set_item(&account(), &serde_json::to_string(t).map_err(|e| e.to_string())?)?;
    CONNECTED.store(1, Ordering::SeqCst);
    Ok(())
}

fn forget_login() {
    crate::keychain::delete_item(&account());
    CONNECTED.store(2, Ordering::SeqCst);
}

pub fn connected() -> bool {
    match CONNECTED.load(Ordering::SeqCst) {
        1 => true,
        2 => false,
        _ => {
            let yes = load().is_some_and(|t| !t.refresh_token.is_empty());
            CONNECTED.store(if yes { 1 } else { 2 }, Ordering::SeqCst);
            yes
        }
    }
}

/// The login is dead: only connecting again brings it back.
const LOGIN_GONE: &str = "Supermemory needs connecting again. Your memory is still here.";
const READ_ONLY_NOW: &str = "Your Supermemory lets Jelly read only, so the copy is off. Connect again with Read and write to keep one.";

fn login_is_gone(status: u16, error: &str) -> bool {
    status == 401 || (status == 400 && error == "invalid_grant")
}

/// What a person reads: never a status code or Supermemory's own wording.
fn plain(error: &str) -> String {
    if error.starts_with("Supermemory said") {
        "Supermemory didn't answer properly just now. Jelly will try again.".into()
    } else if error.starts_with("couldn't reach Supermemory") {
        "Couldn't reach Supermemory just now. Jelly will try again.".into()
    } else {
        error.to_string()
    }
}

fn now_ms() -> i64 {
    crate::jobs::now_ms()
}

fn iso_ms(s: &str) -> Option<i64> {
    chrono::DateTime::parse_from_rfc3339(s).ok().map(|d| d.timestamp_millis())
}

// ---- HTTP -------------------------------------------------------------------

async fn post_form_async(url: &str, form: &[(&str, &str)]) -> Result<serde_json::Value, String> {
    let body = form.iter().map(|(k, v)| format!("{k}={}", crate::google_auth::enc(v))).collect::<Vec<_>>().join("&");
    let res = reqwest::Client::new()
        .post(url)
        .header("content-type", "application/x-www-form-urlencoded")
        .body(body)
        .timeout(Duration::from_secs(30))
        .send()
        .await
        .map_err(|e| format!("couldn't reach Supermemory: {e}"))?;
    let status = res.status();
    let v: serde_json::Value = res.json().await.unwrap_or(serde_json::Value::Null);
    if !status.is_success() {
        let why = v.get("error_description").or_else(|| v.get("error")).and_then(|e| e.as_str()).unwrap_or("unknown error");
        println!("[supermemory] said {status}: {why}");
        if login_is_gone(status.as_u16(), v.get("error").and_then(|e| e.as_str()).unwrap_or("")) {
            return Err(LOGIN_GONE.to_string());
        }
        return Err(format!("Supermemory said {status}: {why}"));
    }
    Ok(v)
}

fn post_form(url: &str, form: &[(&str, &str)]) -> Result<serde_json::Value, String> {
    crate::rt::block_on(post_form_async(url, form))
}

/// One call to the API with the login: (status, body). A 401 is the caller's
/// to judge, since it may only mean the hour ran out.
async fn call(method: reqwest::Method, path: &str, token: &str, body: Option<&serde_json::Value>, timeout: Duration) -> Result<(u16, serde_json::Value), String> {
    let mut req = reqwest::Client::new().request(method, format!("{API}{path}")).bearer_auth(token).timeout(timeout);
    if let Some(b) = body {
        req = req.json(b);
    }
    let res = req.send().await.map_err(|e| format!("couldn't reach Supermemory: {e}"))?;
    let status = res.status().as_u16();
    let v: serde_json::Value = res.json().await.unwrap_or(serde_json::Value::Null);
    if status >= 400 {
        let why = v.get("message").or_else(|| v.get("error")).map(|e| e.to_string()).unwrap_or_default();
        println!("[supermemory] {path} said {status}: {}", why.chars().take(200).collect::<String>());
    }
    Ok((status, v))
}

/// A call that must work: a 401 renews the login once and tries again.
fn api(method: reqwest::Method, path: &str, body: Option<serde_json::Value>) -> Result<(u16, serde_json::Value), String> {
    api_within(method, path, body, Duration::from_secs(30))
}

fn api_within(method: reqwest::Method, path: &str, body: Option<serde_json::Value>, wait: Duration) -> Result<(u16, serde_json::Value), String> {
    let t = access(false)?;
    let (status, v) = crate::rt::block_on(call(method.clone(), path, &t.access_token, body.as_ref(), wait))?;
    if status != 401 {
        return Ok((status, v));
    }
    let t = access(true)?;
    crate::rt::block_on(call(method, path, &t.access_token, body.as_ref(), wait))
}

fn ok_or_said(path: &str, (status, v): (u16, serde_json::Value)) -> Result<serde_json::Value, String> {
    if status == 401 {
        return Err(LOGIN_GONE.into());
    }
    if status >= 400 {
        return Err(format!("Supermemory said {status} for {path}"));
    }
    Ok(v)
}

/// A working access token, renewed when it is about to run out or `force`.
fn access(force: bool) -> Result<Tokens, String> {
    // One renewal at a time: each refresh token works once, and the next
    // one must be kept before anything else renews.
    static RENEWING: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _one = RENEWING.lock().unwrap_or_else(|e| e.into_inner());
    let mut t = load().ok_or("Supermemory isn't connected.")?;
    if !force && t.expires_at - 60_000 > now_ms() {
        return Ok(t);
    }
    let v = post_form(&format!("{AUTH}/token"), &[("grant_type", "refresh_token"), ("refresh_token", &t.refresh_token), ("client_id", &t.client_id), ("resource", MCP)])?;
    let access_token = v.get("access_token").and_then(|x| x.as_str()).unwrap_or("").to_string();
    if access_token.is_empty() {
        return Err(LOGIN_GONE.into());
    }
    t.access_token = access_token;
    if let Some(r) = v.get("refresh_token").and_then(|x| x.as_str()).filter(|r| !r.is_empty()) {
        t.refresh_token = r.to_string();
    }
    t.expires_at = now_ms() + v.get("expires_in").and_then(|x| x.as_i64()).unwrap_or(3600) * 1000;
    save(&t)?;
    Ok(t)
}

// ---- Who they are, through Supermemory's MCP server -------------------------

/// The first JSON object in a tool's text answer (it may be followed by
/// another, the conversation id).
fn first_json(text: &str) -> Option<serde_json::Value> {
    serde_json::Deserializer::from_str(text.trim()).into_iter::<serde_json::Value>().next()?.ok()
}

/// The body of an MCP answer, sent as JSON or as one server-sent event.
fn mcp_body(raw: &str) -> Option<serde_json::Value> {
    if let Ok(v) = serde_json::from_str::<serde_json::Value>(raw) {
        return Some(v);
    }
    raw.lines().filter_map(|l| l.strip_prefix("data:")).map(str::trim).filter(|l| !l.is_empty()).filter_map(|l| serde_json::from_str(l).ok()).last()
}

/// The account, its access (read or write) and its scope, as Supermemory's
/// own `who_am_i` tool reports them.
async fn who_am_i(token: &str) -> Result<serde_json::Value, String> {
    let client = reqwest::Client::new();
    let post = |body: serde_json::Value, sid: Option<String>| {
        let mut r = client
            .post(MCP)
            .bearer_auth(token)
            .header("accept", "application/json, text/event-stream")
            .timeout(Duration::from_secs(20))
            .json(&body);
        if let Some(s) = sid {
            r = r.header("mcp-session-id", s);
        }
        r.send()
    };
    let init = serde_json::json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "smart-jelly", "version": env!("CARGO_PKG_VERSION")}}});
    let res = post(init, None).await.map_err(|e| format!("couldn't reach Supermemory: {e}"))?;
    let sid = res.headers().get("mcp-session-id").and_then(|h| h.to_str().ok()).map(str::to_string);
    let _ = res.text().await;
    let _ = post(serde_json::json!({"jsonrpc": "2.0", "method": "notifications/initialized"}), sid.clone()).await;
    let res = post(serde_json::json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {"name": "who_am_i", "arguments": {}}}), sid)
        .await
        .map_err(|e| format!("couldn't reach Supermemory: {e}"))?;
    let raw = res.text().await.unwrap_or_default();
    let body = mcp_body(&raw).ok_or("Supermemory said nothing about the account")?;
    let text = body["result"]["content"].as_array().and_then(|c| c.iter().find_map(|x| x["text"].as_str())).unwrap_or("");
    first_json(text).ok_or_else(|| "Supermemory said nothing about the account".into())
}

fn apply_who(t: &mut Tokens, who: &serde_json::Value) {
    let s = |v: &serde_json::Value| v.as_str().unwrap_or("").to_string();
    t.email = s(&who["email"]);
    t.name = s(&who["name"]);
    t.permission = who["scope"]["permission"].as_str().unwrap_or("read").to_string();
    t.scope = who["scope"]["type"].as_str().unwrap_or("full").to_string();
    t.spaces = who["assignedSpaces"]
        .as_array()
        .map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string).or_else(|| x["namespace"].as_str().map(str::to_string)).or_else(|| x["key"].as_str().map(str::to_string))).collect())
        .unwrap_or_default();
}

// ---- Connecting -------------------------------------------------------------

/// The page the browser lands on, back from Supermemory: like Calendly's,
/// it takes the code out of the address bar and closes itself if it may.
fn landing_page(title: &str, line: &str) -> String {
    let esc = |t: &str| t.replace('&', "&amp;").replace('<', "&lt;");
    format!(
        "<!doctype html><meta charset=utf-8><title>Smart Jelly</title>\
<body style=\"font:16px -apple-system,sans-serif;display:grid;place-items:center;height:90vh;margin:0;background:#ffffff;color:#0d0d0d\">\
<div style=\"text-align:center\"><h2 style=\"margin:0 0 8px\">{}</h2><p id=\"l\" style=\"margin:0;color:#6e6e6e\">{}</p></div>\
<script>history.replaceState(null,'','/supermemory');window.close();\
setTimeout(function(){{window.close();document.getElementById('l').textContent='You can close this tab.';}},1000);</script>",
        esc(title),
        esc(line)
    )
}

fn bring_forward(app: &AppHandle) {
    crate::commands::reveal_main_view(app, "today");
    let _ = app.emit("navigate", "settings:supermemory");
    // On Windows showing the window already brings it to the front
    // (dock.rs); only the Mac needs the app itself activated.
    #[cfg(target_os = "macos")]
    let _ = app.run_on_main_thread(|| {
        if let Some(mtm) = objc2::MainThreadMarker::new() {
            #[allow(deprecated)]
            objc2_app_kit::NSApplication::sharedApplication(mtm).activateIgnoringOtherApps(true);
        }
    });
}

/// What Smart Jelly tells Supermemory about itself, for the name and icon
/// on Supermemory's page. Registered afresh on every Connect: the return
/// address carries this connection's own port.
fn registration(redirect_uri: &str) -> serde_json::Value {
    serde_json::json!({
        "client_name": "Smart Jelly",
        "client_uri": crate::signin::SITE,
        "logo_uri": format!("{}/assets/img/logo-512.png", crate::signin::SITE),
        "redirect_uris": [redirect_uri],
        "grant_types": ["authorization_code", "refresh_token"],
        "response_types": ["code"],
        "token_endpoint_auth_method": "none",
        "scope": SCOPE,
    })
}

fn authorize_url(client_id: &str, redirect_uri: &str, state: &str, challenge: &str) -> String {
    let e = crate::google_auth::enc;
    format!(
        "{AUTH}/authorize?response_type=code&client_id={}&redirect_uri={}&scope={}&state={}&code_challenge={}&code_challenge_method=S256&resource={}&prompt=consent",
        e(client_id),
        e(redirect_uri),
        e(SCOPE),
        e(state),
        e(challenge),
        e(MCP)
    )
}

/// Opens Supermemory's page, waits for the answer on a loopback port, and
/// keeps the login. Blocking: run off the UI thread.
fn connect_blocking(open: impl FnOnce(&str) -> Result<(), String>) -> Result<Tokens, String> {
    let listener = TcpListener::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, 0))).map_err(|e| format!("could not open a local port for Supermemory: {e}"))?;
    let port = listener.local_addr().map_err(|e| e.to_string())?.port();
    let redirect_uri = format!("http://127.0.0.1:{port}/supermemory");
    let client_id = crate::rt::block_on(async {
        let res = reqwest::Client::new()
            .post(format!("{AUTH}/register"))
            .json(&registration(&redirect_uri))
            .timeout(Duration::from_secs(20))
            .send()
            .await
            .map_err(|e| format!("couldn't reach Supermemory: {e}"))?;
        let status = res.status();
        let v: serde_json::Value = res.json().await.unwrap_or(serde_json::Value::Null);
        match v["client_id"].as_str() {
            Some(id) if status.is_success() => Ok(id.to_string()),
            _ => Err(format!("Supermemory said {status} to the registration")),
        }
    })?;
    let (verifier, challenge) = crate::google_auth::pkce();
    let state = {
        use rand::RngCore;
        let mut r = [0u8; 16];
        rand::thread_rng().fill_bytes(&mut r);
        crate::google_auth::b64url_encode(&r)
    };
    open(&authorize_url(&client_id, &redirect_uri, &state, &challenge))?;
    let code = wait_for_reply(listener, &state)?;
    let v = post_form(
        &format!("{AUTH}/token"),
        &[("grant_type", "authorization_code"), ("code", &code), ("redirect_uri", &redirect_uri), ("client_id", &client_id), ("code_verifier", &verifier), ("resource", MCP)],
    )?;
    let s = |k: &str| v.get(k).and_then(|x| x.as_str()).unwrap_or("").to_string();
    let mut t = Tokens {
        access_token: s("access_token"),
        refresh_token: s("refresh_token"),
        expires_at: now_ms() + v.get("expires_in").and_then(|x| x.as_i64()).unwrap_or(3600) * 1000,
        client_id,
        permission: "read".into(),
        scope: "full".into(),
        ..Default::default()
    };
    if t.access_token.is_empty() || t.refresh_token.is_empty() {
        return Err("Supermemory didn't send a login back. Try connecting again.".into());
    }
    match crate::rt::block_on(who_am_i(&t.access_token)) {
        Ok(who) => apply_who(&mut t, &who),
        Err(e) => println!("[supermemory] who_am_i: {e}"),
    }
    save(&t)?;
    println!("[supermemory] connected {} ({}, {})", t.email, t.permission, t.scope);
    Ok(t)
}

/// Accepts connections until Supermemory sends the browser back, for five
/// minutes at most. Returns the code.
fn wait_for_reply(listener: TcpListener, state: &str) -> Result<String, String> {
    listener.set_nonblocking(true).map_err(|e| e.to_string())?;
    let deadline = std::time::Instant::now() + Duration::from_secs(300);
    loop {
        if std::time::Instant::now() > deadline {
            return Err("Supermemory didn't answer within five minutes. Try connecting again.".into());
        }
        let (mut stream, peer) = match listener.accept() {
            Ok(x) => x,
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(150));
                continue;
            }
            Err(e) => return Err(format!("the reply from Supermemory couldn't be read: {e}")),
        };
        if !peer.ip().is_loopback() {
            continue;
        }
        let _ = stream.set_nonblocking(false);
        let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
        let mut line = String::new();
        if BufReader::new(stream.try_clone().map_err(|e| e.to_string())?).read_line(&mut line).is_err() {
            continue;
        }
        let target = line.split_whitespace().nth(1).unwrap_or_default().to_string();
        let Some(query) = target.strip_prefix("/supermemory?") else {
            let _ = stream.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
            continue;
        };
        let mut got = std::collections::HashMap::new();
        for pair in query.split('&') {
            if let Some((k, v)) = pair.split_once('=') {
                got.insert(k.to_string(), crate::google_auth::dec(v));
            }
        }
        let page = |stream: &mut std::net::TcpStream, body: &str| {
            let _ = stream.write_all(
                format!("HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).as_bytes(),
            );
        };
        if got.get("state").map(String::as_str) != Some(state) {
            page(&mut stream, &landing_page("Not connected", "That reply wasn't the one Smart Jelly asked for. Try again from the app."));
            return Err("the reply from Supermemory didn't match this request".into());
        }
        if let Some(e) = got.get("error") {
            let why = if e == "access_denied" { "You chose not to connect. Nothing was shared." } else { "Supermemory said no." };
            page(&mut stream, &landing_page("Not connected", why));
            return Err(why.to_string());
        }
        let code = got.get("code").cloned().unwrap_or_default();
        if code.is_empty() {
            page(&mut stream, &landing_page("Not connected", "Supermemory's reply was incomplete. Try again from the app."));
            return Err("Supermemory's reply was incomplete".into());
        }
        page(&mut stream, &landing_page("Supermemory connected", "Back to Smart Jelly\u{2026}"));
        return Ok(code);
    }
}

// ---- Reading their documents ------------------------------------------------

/// The namespaces this login reaches, newest first, less the one the copy
/// is written to.
fn namespaces(t: &Tokens) -> Result<(Vec<String>, bool), String> {
    let mut out = Vec::new();
    let mut complete = false;
    for page in 1..=5 {
        let path = format!("/ns?limit=100&page={page}");
        let v = ok_or_said(&path, api(reqwest::Method::GET, &path, None)?)?;
        for n in v["namespaces"].as_array().cloned().unwrap_or_default() {
            // Never a space Jelly writes to, on this or another build.
            if let Some(ns) = n["namespace"].as_str().filter(|ns| !ns.starts_with(COPY_NAMESPACE)) {
                out.push(ns.to_string());
            }
        }
        if !v["pagination"]["hasMore"].as_bool().unwrap_or(false) {
            complete = true;
            break;
        }
    }
    let copy = copy_namespace(t);
    out.retain(|n| Some(n.as_str()) != copy.as_deref());
    Ok((out, complete))
}

/// Leaves Jelly's own copy out of what Supermemory tells Jelly: every
/// copy item is tagged `source: smart-jelly` (`copy_doc`), and Supermemory
/// builds a profile across everything in a space, so without this a fact
/// Jelly sent up came back as "what their Supermemory knows" (seen
/// 2026-11-08: Jelly's own "address you as sir" returned as theirs).
fn not_ours() -> serde_json::Value {
    serde_json::json!({ "field": "source", "operator": "neq", "value": "smart-jelly" })
}

/// Where the copy is written: their all-memories namespace for Jelly, or
/// the first space they let Jelly into.
fn copy_namespace(t: &Tokens) -> Option<String> {
    if t.all_memories() {
        Some(COPY_NAMESPACE.to_string())
    } else {
        t.spaces.first().cloned()
    }
}

/// A listed document worth reading, or None (still processing, no id).
fn listed(d: &serde_json::Value) -> Option<(String, i64)> {
    if d["system"]["status"].as_str().is_some_and(|s| s != "done") {
        return None;
    }
    let id = d["id"].as_str()?.to_string();
    let updated = d["system"]["updatedAt"].as_str().and_then(iso_ms).or_else(|| d["system"]["createdAt"].as_str().and_then(iso_ms)).unwrap_or(0);
    Some((id, updated))
}

/// A fetched document as Jelly keeps it, or None when there is nothing to
/// keep or it is never to be read (banking, crypto, secrets).
pub fn doc_from(namespace: &str, d: &serde_json::Value, updated_ms: i64) -> Option<SmDoc> {
    let id = d["id"].as_str()?.to_string();
    let title = d["title"].as_str().unwrap_or("").trim().to_string();
    let content = d["content"].as_str().unwrap_or("").trim().to_string();
    let content = if content.is_empty() { d["summary"].as_str().unwrap_or("").trim().to_string() } else { content };
    if content.is_empty() {
        return None;
    }
    if crate::guard::is_never_read_event(Some(&title), &content) {
        return None;
    }
    Some(SmDoc {
        namespace: namespace.to_string(),
        doc_id: id,
        title,
        kind: d["type"].as_str().unwrap_or("").to_string(),
        url: d["url"].as_str().map(str::to_string).filter(|u| u.starts_with("http")),
        updated_ms,
        text: crate::scrub::scrub(&content).text,
    })
}

fn list_page(ns: &str, page: usize, with_text: bool) -> Result<serde_json::Value, String> {
    let path = format!("/ns/{ns}/list/documents?limit={PAGE}&page={page}&sort=updatedAt&order=desc");
    let body = if with_text { serde_json::json!({ "include": { "content": true } }) } else { serde_json::json!({}) };
    ok_or_said(&path, api(reqwest::Method::POST, &path, Some(body))?)
}

/// New and changed documents, newest first, read with their text a page at
/// a time; a page that reaches one already kept is the last, since all
/// older ones are kept too. On a sweep, every document is listed (without
/// text) so the ones deleted in Supermemory are dropped here.
fn read_documents(app: &AppHandle, t: &Tokens) -> Result<usize, String> {
    let storage = app.state::<Storage>();
    let pass = now_ms();
    let sweep = PASSES.fetch_add(1, Ordering::SeqCst) % SWEEP_EVERY == 0;
    let (spaces, all_listed) = namespaces(t)?;
    let mut read = 0;
    let mut dropped: Vec<String> = Vec::new();
    for ns in spaces.iter().take(25) {
        for page in 1..=PAGES_PER_PASS {
            let v = list_page(ns, page, true)?;
            let mut reached_kept = false;
            for d in v["documents"].as_array().cloned().unwrap_or_default() {
                let Some((id, updated)) = listed(&d) else { continue };
                if storage.supermemory_doc_updated(ns, &id) == Some(updated) {
                    storage.touch_supermemory_doc(ns, &id, pass);
                    reached_kept = true;
                    continue;
                }
                if let Some(sd) = doc_from(ns, &d, updated) {
                    storage.upsert_supermemory_doc(&sd, pass);
                    read += 1;
                }
            }
            if reached_kept || !v["pagination"]["hasMore"].as_bool().unwrap_or(false) {
                break;
            }
        }
        if sweep {
            let mut complete = false;
            for page in 1..=PAGES_PER_PASS {
                let v = list_page(ns, page, false)?;
                for d in v["documents"].as_array().cloned().unwrap_or_default() {
                    // Any status: a document being reprocessed is still there.
                    if let Some(id) = d["id"].as_str() {
                        storage.touch_supermemory_doc(ns, id, pass);
                    }
                }
                if !v["pagination"]["hasMore"].as_bool().unwrap_or(false) {
                    complete = true;
                    break;
                }
            }
            // Only a namespace listed to its end can say what is gone.
            if complete {
                dropped.extend(storage.drop_unseen_supermemory_docs(ns, pass));
            }
        }
    }
    if all_listed {
        for ns in storage.supermemory_namespaces() {
            if !spaces.contains(&ns) {
                dropped.extend(storage.drop_unseen_supermemory_docs(&ns, i64::MAX));
            }
        }
    }
    if !dropped.is_empty() {
        let vectors = app.state::<crate::vector_store::VectorStore>();
        for id in &dropped {
            let _ = crate::rt::block_on(vectors.replace_questions("smdoc", id, &[]));
        }
        println!("[supermemory] {} part(s) gone from their Supermemory, dropped", dropped.len());
    }
    println!("[supermemory] read {read} document(s) from {} space(s){}", spaces.len(), if sweep { ", swept" } else { "" });
    Ok(read)
}

/// Makes what was just read searchable, in batches, right away: the
/// general index takes 20 items every five minutes, which for a large
/// Supermemory would take days. Never fails the pass: what is left waits
/// for the next one.
fn index_documents(app: &AppHandle) -> usize {
    let storage = app.state::<Storage>();
    let vectors = app.state::<crate::vector_store::VectorStore>();
    let started = std::time::Instant::now();
    let mut indexed = 0;
    while started.elapsed() < INDEX_BUDGET {
        let pending = storage.supermemory_parts_needing_index(INDEX_BATCH);
        if pending.is_empty() {
            break;
        }
        let texts: Vec<String> = pending.iter().map(|p| p.text.clone()).collect();
        let vecs = match crate::openai::embed_batch(&texts) {
            Ok(v) => v,
            Err(e) => {
                println!("[supermemory] indexing stopped: {}", e.0);
                break;
            }
        };
        let mut landed = 0;
        for (p, v) in pending.iter().zip(vecs) {
            if crate::rt::block_on(vectors.replace_questions("smdoc", &p.id, &[(p.text.clone(), v)])).is_ok() {
                storage.mark_note_indexed("smdoc", &p.id, &p.hash);
                landed += 1;
            }
        }
        indexed += landed;
        // Nothing landed: the index is refusing; stop rather than retry
        // the same batch for ten minutes.
        if landed == 0 {
            break;
        }
    }
    if indexed > 0 {
        println!("[supermemory] {indexed} part(s) made searchable in {} ms", started.elapsed().as_millis());
    }
    indexed
}

// ---- Their profile, and learning from their documents ----------------------

/// The never-read rule for a line with no window title (a fact, a copy
/// item): its first line stands in as the title, since banking and crypto
/// are told apart by name.
fn never_read(text: &str) -> bool {
    let first: String = text.lines().next().unwrap_or("").chars().take(200).collect();
    crate::guard::is_never_read_event(Some(&first), text)
}

/// What Supermemory keeps about them (its stable and recent profile) as
/// lines for Jelly's profile material. Never-read and secret text is left
/// out; repeats across spaces are kept once.
pub fn profile_text(profiles: &[serde_json::Value]) -> String {
    let mut stable: Vec<String> = Vec::new();
    let mut recent: Vec<String> = Vec::new();
    for p in profiles {
        for (list, into) in [(&p["profile"]["static"], &mut stable), (&p["profile"]["dynamic"], &mut recent)] {
            for m in list.as_array().into_iter().flatten() {
                let Some(text) = m["memory"].as_str().map(str::trim).filter(|t| !t.is_empty()) else { continue };
                if never_read(text) {
                    continue;
                }
                let text = crate::scrub::scrub(text).text;
                if !into.iter().any(|x| x.eq_ignore_ascii_case(&text)) {
                    into.push(text);
                }
            }
        }
    }
    let mut out = String::new();
    if !stable.is_empty() {
        out.push_str("Lasting:\n");
        for l in stable.iter().take(25) {
            out.push_str(&format!("  - {l}\n"));
        }
    }
    if !recent.is_empty() {
        out.push_str("Lately:\n");
        for l in recent.iter().take(25) {
            out.push_str(&format!("  - {l}\n"));
        }
    }
    out.trim_end().to_string()
}

/// Reads their profile from Supermemory (not from Jelly's own copy, which
/// would only echo Jelly back) and, when it changed, has Jelly's own
/// profile rewritten with it.
fn read_profile(app: &AppHandle, t: &Tokens) {
    let storage = app.state::<Storage>();
    let mut profiles = Vec::new();
    for ns in search_spaces(t) {
        let path = format!("/ns/{ns}/profile");
        if let Ok((200, v)) = api(reqwest::Method::POST, &path, Some(serde_json::json!({ "filter": not_ours() }))) {
            profiles.push(v);
        }
    }
    let text = profile_text(&profiles);
    if text != storage.get_string_setting(crate::profile::SUPERMEMORY_PROFILE, "") {
        storage.set_string_setting(crate::profile::SUPERMEMORY_PROFILE, &text);
        crate::profile::mark_stale(&storage);
        println!("[supermemory] their profile changed ({} line(s)); Jelly's will be rewritten", text.lines().count());
    }
}

/// Documents learned from per pass, and how far back: recent ones first,
/// as Gmail takes only the last week.
const LEARN_PER_PASS: usize = 15;
const LEARN_SINCE_MS: i64 = 30 * 86_400_000;

/// Teaches Jelly from what they keep in Supermemory: each new or changed
/// recent document goes through the same step as a conversation, so the
/// people, projects, their status and remembered dates in it become
/// Jelly's own memory.
fn learn_documents(app: &AppHandle) -> usize {
    let storage = app.state::<Storage>();
    let mut learned = 0;
    for d in storage.supermemory_docs_to_learn(now_ms() - LEARN_SINCE_MS, LEARN_PER_PASS) {
        let digest = format!("A document in their own Supermemory: {}\n\n{}", d.title.trim(), d.text);
        let latest = chrono::DateTime::from_timestamp_millis(d.updated_ms).map(|t| t.with_timezone(&chrono::Local).date_naive());
        let source = crate::storage::FactSource { conversation_id: &d.key, app_name: "Supermemory", excerpt: &digest, origin: "document" };
        match crate::jobs::digest_into_world(&storage, &digest, latest, &source) {
            Ok(_) => {
                storage.mark_supermemory_doc_learned(&d.key, &d.hash);
                learned += 1;
            }
            Err(e) => {
                // The model is not answering: the rest wait for a pass.
                println!("[supermemory] learning stopped: {e}");
                break;
            }
        }
    }
    if learned > 0 {
        println!("[supermemory] learned from {learned} document(s)");
    }
    learned
}

// ---- Keep a copy ------------------------------------------------------------

/// One item of the copy: our own id, its text, and what it is.
#[derive(Debug, Clone, PartialEq)]
pub struct CopyItem {
    pub id: String,
    pub kind: &'static str,
    pub text: String,
    pub date_ms: Option<i64>,
}

/// An id Supermemory takes as ours: letters, digits, `_` and `-`.
pub fn copy_id(kind: &str, id: &str) -> String {
    let clean: String = id.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' }).collect();
    format!("jelly_{kind}_{clean}").chars().take(200).collect()
}

fn date_label(ms: i64) -> String {
    use chrono::TimeZone;
    chrono::Local.timestamp_millis_opt(ms).single().map(|d| d.format("%-d %b %Y").to_string()).unwrap_or_default()
}

/// What Jelly has learned, as the copy holds it: the same tables Jelly on
/// iMessage syncs (`line::snapshot`), one document each. Never the raw
/// text read off the screen.
pub fn copy_items(storage: &Storage, now_ms: i64) -> Vec<CopyItem> {
    let mut out = Vec::new();
    if let Some((text, at)) = crate::profile::current(storage).filter(|(t, _)| !t.trim().is_empty()) {
        out.push(CopyItem { id: copy_id("profile", "me"), kind: "profile", text: format!("About me\n{}", text.trim()), date_ms: Some(at) });
    }
    for p in storage.list_people_you_know().into_iter().take(300) {
        let rel: Vec<&str> = p.relations.iter().filter(|r| r.confidence != "tentative").map(|r| r.value.as_str()).take(2).collect();
        let facts: Vec<String> = p.other_facts.iter().filter_map(|(kind, c)| c.first().map(|c| format!("{kind}: {}", c.value))).take(4).collect();
        let blurb = p.context_blurb.as_deref().map(str::trim).unwrap_or("");
        if rel.is_empty() && facts.is_empty() && blurb.is_empty() {
            continue;
        }
        let mut text = format!("Person: {}", p.display_name.trim());
        if !rel.is_empty() {
            text.push_str(&format!(" ({})", rel.join(", ")));
        }
        for f in &facts {
            text.push_str(&format!("\n{f}"));
        }
        if !blurb.is_empty() {
            text.push_str(&format!("\n{blurb}"));
        }
        out.push(CopyItem { id: copy_id("person", &p.person_id), kind: "person", text, date_ms: None });
    }
    for t in storage.list_tasks().into_iter().filter(|t| t.status == "open").take(200) {
        let mut text = format!("Open loop: {}", t.description.trim());
        if let Some(c) = t.contact.as_deref().map(str::trim).filter(|c| !c.is_empty()) {
            text.push_str(&format!("\nWith: {c}"));
        }
        if let Some(d) = t.deadline_label.as_deref().map(str::trim).filter(|d| !d.is_empty()) {
            text.push_str(&format!("\nDue: {d}"));
        } else if let Some(ts) = t.deadline_ts {
            text.push_str(&format!("\nDue: {}", date_label(ts)));
        }
        text.push_str(&format!("\nFrom {}, noted {}", t.source_app_name, date_label(t.created_at)));
        out.push(CopyItem { id: copy_id("task", &t.id), kind: "task", text, date_ms: Some(t.created_at) });
    }
    for n in storage.recent_notes(now_ms - 90 * 86_400_000, 300) {
        let kind: &'static str = if n.kind == "note" { "note" } else { "meeting" };
        let with = if n.with.is_empty() { String::new() } else { format!(" with {}", n.with.join(", ")) };
        let label = if kind == "note" { "Note" } else { "Meeting" };
        let body: String = n.body.trim().chars().take(6_000).collect();
        out.push(CopyItem { id: copy_id(kind, &n.id), kind, text: format!("{label}: {}{with}, {}\n{body}", n.title.trim(), date_label(n.at)), date_ms: Some(n.at) });
    }
    for p in crate::procedural::active(storage).into_iter().take(150) {
        let mut text = format!("How I work: {}", p.title.trim());
        if let Some(who) = p.person.as_deref().map(str::trim).filter(|w| !w.is_empty()) {
            text.push_str(&format!(" (with {who})"));
        }
        if !p.body.trim().is_empty() {
            text.push_str(&format!("\n{}", p.body.trim()));
        }
        out.push(CopyItem { id: copy_id("routine", &p.id), kind: "routine", text, date_ms: None });
    }
    // The never-read rule holds here too, and secrets are taken out.
    out.retain(|i| !never_read(&i.text));
    for i in out.iter_mut() {
        i.text = crate::scrub::scrub(&i.text).text;
    }
    out
}

/// What to send and what to remove, against what was sent before.
pub fn copy_plan(items: &[CopyItem], sent: &std::collections::HashMap<String, String>) -> (Vec<(CopyItem, String)>, Vec<String>) {
    let changed: Vec<(CopyItem, String)> = items
        .iter()
        .map(|i| (i.clone(), crate::storage::index_hash(&i.text)))
        .filter(|(i, h)| sent.get(&i.id) != Some(h))
        .collect();
    let live: std::collections::HashSet<&str> = items.iter().map(|i| i.id.as_str()).collect();
    let mut gone: Vec<String> = sent.keys().filter(|k| !live.contains(k.as_str())).cloned().collect();
    gone.sort();
    (changed, gone)
}

/// One copy item as Supermemory's batch call takes it.
fn copy_doc(item: &CopyItem) -> serde_json::Value {
    let mut doc = serde_json::json!({
        "id": item.id,
        "content": item.text,
        "metadata": { "source": "smart-jelly", "kind": item.kind },
    });
    if let Some(d) = item.date_ms.and_then(chrono::DateTime::<chrono::Utc>::from_timestamp_millis) {
        doc["date"] = serde_json::Value::String(d.to_rfc3339());
    }
    doc
}

/// A refusal that means the copy cannot go on until they act.
fn copy_refused(status: u16, t: &mut Tokens, storage: &Storage) -> Result<(), String> {
    if status == 403 {
        // They chose Read only on Supermemory's page after all.
        t.permission = "read".into();
        save(t)?;
        storage.set_string_setting(COPY_SETTING, "off");
        return Err(READ_ONLY_NOW.into());
    }
    if status == 401 {
        return Err(LOGIN_GONE.into());
    }
    Ok(())
}

/// Writes the copy. Supermemory ADDS to a document sent again under the
/// same id, so only items never sent go up in a batch; a changed one is
/// replaced in place, and one whose batch went unanswered is replaced too.
fn write_copy(app: &AppHandle, t: &mut Tokens) -> Result<usize, String> {
    let storage = app.state::<Storage>();
    let ns = copy_namespace(t).ok_or("Jelly has no space in your Supermemory to keep a copy in.")?;
    let sent = storage.supermemory_pushed();
    let (changed, gone) = copy_plan(&copy_items(&storage, now_ms()), &sent);
    let (fresh, replace): (Vec<_>, Vec<_>) = changed.into_iter().partition(|(i, _)| !sent.contains_key(&i.id));
    let mut written = 0;

    for batch in fresh.chunks(COPY_BATCH) {
        let path = format!("/ns/{ns}/document/batch");
        let body = serde_json::json!({ "documents": batch.iter().map(|(i, _)| copy_doc(i)).collect::<Vec<_>>(), "taskType": "memory" });
        let (status, v) = match api_within(reqwest::Method::POST, &path, Some(body), COPY_WAIT) {
            Ok(x) => x,
            Err(e) => {
                // No answer: it may have landed. Replaced next time, so
                // it is never there twice.
                for (item, _) in batch {
                    storage.mark_supermemory_pushed(&item.id, UNCONFIRMED, now_ms());
                }
                println!("[supermemory] copy batch unanswered, replaced next pass: {e}");
                break;
            }
        };
        copy_refused(status, t, &storage)?;
        if status >= 400 {
            println!("[supermemory] copy batch refused ({status}); tried again next pass");
            break;
        }
        // Marked sent only for what Supermemory took; the rest goes again.
        let refused: std::collections::HashSet<&str> = v["results"]
            .as_array()
            .map(|r| r.iter().filter(|x| matches!(x["status"].as_str(), Some("error" | "failed"))).filter_map(|x| x["id"].as_str()).collect())
            .unwrap_or_default();
        let now = now_ms();
        for (item, hash) in batch {
            if !refused.contains(item.id.as_str()) {
                storage.mark_supermemory_pushed(&item.id, hash, now);
                written += 1;
            }
        }
    }

    for (item, hash) in replace.into_iter().take(REPLACE_PER_PASS) {
        let path = format!("/ns/{ns}/document/{}", item.id);
        let mut body = copy_doc(&item);
        body.as_object_mut().map(|o| o.remove("id"));
        body["taskType"] = serde_json::Value::String("memory".into());
        let Ok((mut status, _)) = api_within(reqwest::Method::PATCH, &path, Some(body), COPY_WAIT) else { break };
        if status == 404 {
            // Not there after all (an unanswered batch that never landed).
            let add = format!("/ns/{ns}/document");
            match api_within(reqwest::Method::POST, &add, Some(copy_doc(&item)), COPY_WAIT) {
                Ok((s, _)) => status = s,
                Err(_) => break,
            }
        }
        copy_refused(status, t, &storage)?;
        if status < 400 {
            storage.mark_supermemory_pushed(&item.id, &hash, now_ms());
            written += 1;
        }
    }

    for ids in gone.chunks(100) {
        let path = format!("/ns/{ns}/document");
        let Ok((status, v)) = api(reqwest::Method::DELETE, &path, Some(serde_json::json!({ "ids": ids }))) else { break };
        copy_refused(status, t, &storage)?;
        if status >= 400 {
            break;
        }
        let failed: std::collections::HashSet<String> = v["errors"].as_array().map(|e| e.iter().filter_map(|x| x["id"].as_str().map(str::to_string)).collect()).unwrap_or_default();
        // "Not found" is gone all the same; anything else is tried again.
        let done: Vec<String> = ids
            .iter()
            .filter(|id| !failed.contains(*id) || v["errors"].as_array().is_some_and(|e| e.iter().any(|x| x["id"].as_str() == Some(id) && x["error"].as_str().is_some_and(|m| m.to_lowercase().contains("not found")))))
            .cloned()
            .collect();
        storage.unmark_supermemory_pushed(&done);
    }
    if written > 0 || !gone.is_empty() {
        println!("[supermemory] copy: {written} written, {} removed", gone.len());
    }
    Ok(written)
}

pub fn copy_on(storage: &Storage) -> bool {
    storage.get_string_setting(COPY_SETTING, "off") == "on"
}

// ---- One pass ---------------------------------------------------------------

/// One pass: read what is new, make it searchable, then write the copy.
/// The card says "Reading" only while documents are read; indexing and the
/// copy go on after it says "Last read just now".
pub fn sync(app: &AppHandle) -> Result<usize, String> {
    if SYNCING.swap(true, Ordering::SeqCst) {
        // A pass is already on its way: nothing to add.
        return Ok(0);
    }
    let storage = app.state::<Storage>();
    READING.store(true, Ordering::SeqCst);
    let _ = app.emit("supermemory-synced", ());
    let read = read_pass(app);
    READING.store(false, Ordering::SeqCst);
    let result = match read {
        Ok((mut t, n)) => {
            storage.set_string_setting(LAST_SYNC, &now_ms().to_string());
            storage.set_string_setting(TROUBLE, "");
            let _ = app.emit("supermemory-synced", ());
            index_documents(app);
            read_profile(app, &t);
            let copied = copy_pass(app, &mut t);
            // Last: model calls, the slowest part, after everything quick.
            learn_documents(app);
            match copied {
                // Only what needs them to act is shown; a passing hiccup in
                // the copy is tried again next pass, since reading worked.
                Err(e) if e != LOGIN_GONE && e != READ_ONLY_NOW => {
                    println!("[supermemory] copy: {e}");
                    Ok(n)
                }
                other => other.map(|_| n),
            }
        }
        Err(e) => Err(e),
    };
    SYNCING.store(false, Ordering::SeqCst);
    if let Err(e) = &result {
        println!("[supermemory] {e}");
        if e == LOGIN_GONE {
            forget_login();
        }
        storage.set_string_setting(TROUBLE, &plain(e));
    }
    let _ = app.emit("supermemory-synced", ());
    result
}

fn read_pass(app: &AppHandle) -> Result<(Tokens, usize), String> {
    let mut t = access(false)?;
    // Who they are was not known at Connect: asked again, since it says
    // whether Jelly may save there.
    if t.email.is_empty() {
        if let Ok(who) = crate::rt::block_on(who_am_i(&t.access_token)) {
            apply_who(&mut t, &who);
            save(&t)?;
        }
    }
    let n = read_documents(app, &t)?;
    Ok((t, n))
}

fn copy_pass(app: &AppHandle, t: &mut Tokens) -> Result<usize, String> {
    let storage = app.state::<Storage>();
    if !copy_on(&storage) {
        return Ok(0);
    }
    if !t.may_write() {
        storage.set_string_setting(COPY_SETTING, "off");
        return Err(READ_ONLY_NOW.into());
    }
    write_copy(app, t)
}

pub fn start(app: AppHandle) {
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_secs(45));
        loop {
            if connected() {
                let _ = sync(&app);
            }
            std::thread::sleep(EVERY);
        }
    });
}

// ---- Search when you ask ----------------------------------------------------

thread_local! {
    /// Set while a caller that cannot wait (the helper during a call)
    /// searches: Jelly's own memory only.
    static NO_LIVE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Runs `f` with their Supermemory left out of every search in it.
pub fn without_live<T>(f: impl FnOnce() -> T) -> T {
    NO_LIVE.with(|n| n.set(true));
    let out = f();
    NO_LIVE.with(|n| n.set(false));
    out
}

/// The namespaces a question asks, kept for ten minutes so a question does
/// not wait on listing them.
fn search_spaces(t: &Tokens) -> Vec<String> {
    static CACHE: std::sync::Mutex<Option<(i64, Vec<String>)>> = std::sync::Mutex::new(None);
    if let Some((at, list)) = CACHE.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
        if now_ms() - at < 600_000 {
            return list.clone();
        }
    }
    let list: Vec<String> = namespaces(t).map(|(l, _)| l).unwrap_or_default().into_iter().take(4).collect();
    *CACHE.lock().unwrap_or_else(|e| e.into_inner()) = Some((now_ms(), list.clone()));
    list
}

/// One answer from their Supermemory as a memory hit.
pub fn fact_hit(r: &serde_json::Value) -> Option<NoteHit> {
    let fact = r["memory"].as_str().map(str::trim).filter(|m| !m.is_empty())?;
    if never_read(fact) {
        return None;
    }
    let at = r["system"]["updatedAt"].as_str().and_then(iso_ms).unwrap_or(0);
    Some(NoteHit { kind: "smem".into(), id: r["id"].as_str().unwrap_or("").to_string(), title: "Supermemory".into(), body: crate::scrub::scrub(fact).text, with: Vec::new(), at })
}

/// Asks their Supermemory in the background; the caller waits up to
/// `LIVE_WAIT` on the answer. None when nothing is connected.
pub fn search_live(question: &str) -> Option<std::sync::mpsc::Receiver<Vec<NoteHit>>> {
    let q = question.trim().to_string();
    if q.is_empty() || NO_LIVE.with(|n| n.get()) || !connected() {
        return None;
    }
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let Ok(t) = access(false) else { return };
        let spaces = search_spaces(&t);
        let token = t.access_token.clone();
        let hits = crate::rt::block_on(async move {
            let asks = spaces.iter().map(|ns| {
                let body = serde_json::json!({ "query": q, "searchMode": "memories", "limit": 4, "threshold": 0.5, "filter": not_ours() });
                let path = format!("/ns/{ns}/search");
                let token = token.clone();
                async move { call(reqwest::Method::POST, &path, &token, Some(&body), LIVE_WAIT).await }
            });
            let mut hits = Vec::new();
            for answer in futures::future::join_all(asks).await {
                if let Ok((200, v)) = answer {
                    hits.extend(v["results"].as_array().into_iter().flatten().filter_map(fact_hit));
                }
            }
            hits
        });
        let _ = tx.send(hits.into_iter().take(6).collect());
    });
    Some(rx)
}

/// A hit from their Supermemory as an answer's source: "Supermemory · <title>"
/// in the Sources panel, opening the original when Supermemory has its
/// link. None for anything else.
pub fn source_event(hit: &NoteHit, url: Option<String>) -> Option<crate::storage::Event> {
    let title = match hit.kind.as_str() {
        "smdoc" => hit.title.clone(),
        "smem" => "A fact in your Supermemory".to_string(),
        _ => return None,
    };
    // One source per document, whichever of its parts was found.
    let key = format!("{}|{}", hit.kind, hit.id.split('#').next().unwrap_or(&hit.id));
    let hash = key.bytes().fold(1_469_598_103_934_665_603u64, |h, b| (h ^ b as u64).wrapping_mul(1_099_511_628_211));
    Some(crate::storage::Event {
        // Below zero: never a real capture's id, never 0 (an attachment).
        id: -((hash >> 2) as i64) - 1,
        ts_utc: hit.at,
        app_name: "Supermemory".to_string(),
        bundle_id: None,
        window_title: Some(title),
        source_type: "supermemory".to_string(),
        content: url.unwrap_or_default(),
        char_count: 0,
        redaction_count: 0,
        salience_score: None,
        recapture_count: 0,
        site: None,
    })
}

// ---- Commands ---------------------------------------------------------------

#[derive(serde::Serialize)]
pub struct SupermemoryStatus {
    pub connected: bool,
    pub email: String,
    /// "write" or "read".
    pub permission: String,
    pub all_memories: bool,
    pub syncing: bool,
    pub last_sync: Option<i64>,
    pub trouble: Option<String>,
    pub documents: i64,
    pub copy_on: bool,
    pub copy_items: i64,
    pub copy_last: Option<i64>,
}

#[tauri::command(async)]
pub async fn supermemory_status(app: AppHandle) -> SupermemoryStatus {
    let a = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let storage = a.state::<Storage>();
        let t = load();
        let is = t.as_ref().is_some_and(|t| !t.refresh_token.is_empty());
        let (copy_items, copy_last) = storage.supermemory_pushed_stats();
        SupermemoryStatus {
            connected: is,
            email: t.as_ref().map(|t| if t.email.is_empty() { t.name.clone() } else { t.email.clone() }).unwrap_or_default(),
            permission: t.as_ref().map(|t| t.permission.clone()).unwrap_or_default(),
            all_memories: t.as_ref().map(Tokens::all_memories).unwrap_or(true),
            syncing: READING.load(Ordering::SeqCst),
            last_sync: storage.get_string_setting(LAST_SYNC, "").parse().ok(),
            trouble: Some(storage.get_string_setting(TROUBLE, "")).filter(|s| !s.is_empty() && (is || s == LOGIN_GONE)).map(|s| plain(&s)),
            documents: storage.supermemory_doc_count(),
            copy_on: is && copy_on(&storage),
            copy_items,
            copy_last,
        }
    })
    .await
    .unwrap_or(SupermemoryStatus {
        connected: false,
        email: String::new(),
        permission: String::new(),
        all_memories: true,
        syncing: false,
        last_sync: None,
        trouble: None,
        documents: 0,
        copy_on: false,
        copy_items: 0,
        copy_last: None,
    })
}

/// Opens Supermemory's page, waits, then reads what it holds.
#[tauri::command(async)]
pub async fn connect_supermemory(app: AppHandle) -> Result<String, String> {
    let a = app.clone();
    let result = tauri::async_runtime::spawn_blocking(move || {
        use tauri_plugin_opener::OpenerExt;
        connect_blocking(|url| a.opener().open_url(url, None::<&str>).map_err(|e| format!("could not open your browser: {e}")))
    })
    .await
    .map_err(|e| e.to_string())?;
    bring_forward(&app);
    let t = result.map_err(|e| plain(&e))?;
    let a = app.clone();
    std::thread::spawn(move || {
        let _ = sync(&a);
    });
    Ok(if t.email.is_empty() { t.name } else { t.email })
}

#[tauri::command(async)]
pub async fn sync_supermemory_now(app: AppHandle) -> Result<usize, String> {
    tauri::async_runtime::spawn_blocking(move || sync(&app)).await.map_err(|e| e.to_string())?.map_err(|e| plain(&e))
}

/// "Keep a copy in your Supermemory": on writes the copy at once; off stops
/// writing (what is there stays theirs).
#[tauri::command(async)]
pub async fn set_supermemory_copy(app: AppHandle, on: bool) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        let storage = app.state::<Storage>();
        if on && !load().is_some_and(|t| t.may_write()) {
            return Err("You connected with Read only, so Jelly cannot save there.".to_string());
        }
        storage.set_string_setting(COPY_SETTING, if on { "on" } else { "off" });
        if on {
            let a = app.clone();
            std::thread::spawn(move || {
                let _ = sync(&a);
            });
        }
        let _ = app.emit("supermemory-synced", ());
        Ok(())
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Stops using their Supermemory: the login is given back and forgotten.
/// Documents already in memory stay, and nothing is deleted there.
#[tauri::command(async)]
pub async fn disconnect_supermemory(app: AppHandle) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        if let Some(t) = load() {
            let _ = post_form(&format!("{AUTH}/revoke"), &[("token", &t.refresh_token), ("token_type_hint", "refresh_token"), ("client_id", &t.client_id)]);
        }
        forget_login();
        let storage = app.state::<Storage>();
        storage.set_string_setting(COPY_SETTING, "off");
        storage.clear_supermemory_pushed();
        // Their profile is their live account, not a document read: it
        // goes with the connection, and Jelly's own is rewritten without it.
        storage.set_string_setting(crate::profile::SUPERMEMORY_PROFILE, "");
        crate::profile::mark_stale(&storage);
        storage.set_string_setting(LAST_SYNC, "");
        storage.set_string_setting(TROUBLE, "");
        let _ = app.emit("supermemory-synced", ());
    })
    .await
    .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_build_keeps_its_own_login() {
        assert_eq!(account_for(None), "supermemory-tokens");
        assert_eq!(account_for(Some("staging")), "supermemory-tokens.staging");
    }

    #[test]
    fn errors_read_plainly() {
        for raw in ["Supermemory said 500 Internal Server Error: boom", "couldn't reach Supermemory: error sending request"] {
            let said = plain(raw);
            assert!(!said.contains("500") && !said.contains("sending"), "{said}");
        }
        assert_eq!(plain(LOGIN_GONE), LOGIN_GONE);
        assert!(login_is_gone(400, "invalid_grant") && login_is_gone(401, "") && !login_is_gone(400, "invalid_request"));
    }

    /// Measured against Supermemory 2026-11-07: who_am_i answers with the
    /// account, then a second object with the conversation id.
    #[test]
    fn who_am_i_is_read_for_access_and_scope() {
        let text = r#"{"userId":"u1","email":"a@b.c","name":"Arnav","role":"owner","accessType":"full","activeSpace":null,"assignedSpaces":null,"scope":{"type":"full","permission":"write"}} {"conversation_id":"x"}"#;
        let who = first_json(text).unwrap();
        let mut t = Tokens::default();
        apply_who(&mut t, &who);
        assert_eq!((t.email.as_str(), t.permission.as_str(), t.scope.as_str()), ("a@b.c", "write", "full"));
        assert!(t.may_write() && t.all_memories());
        assert_eq!(copy_namespace(&t).as_deref(), Some("smart-jelly"));
        let some = serde_json::json!({"email": "a@b.c", "assignedSpaces": ["work"], "scope": {"type": "tags", "permission": "read"}});
        apply_who(&mut t, &some);
        assert!(!t.may_write() && !t.all_memories());
        assert_eq!(copy_namespace(&t).as_deref(), Some("work"));
        let sse = "event: message\ndata: {\"result\":{\"content\":[{\"type\":\"text\",\"text\":\"{}\"}]},\"jsonrpc\":\"2.0\",\"id\":2}\n\n";
        assert!(mcp_body(sse).is_some());
    }

    #[test]
    fn the_registration_and_sign_in_ask_for_a_desktop_login() {
        let r = registration("http://127.0.0.1:5555/supermemory");
        assert_eq!(r["client_name"], "Smart Jelly");
        assert_eq!(r["token_endpoint_auth_method"], "none", "no secret on a Mac");
        assert_eq!(r["redirect_uris"][0], "http://127.0.0.1:5555/supermemory");
        let u = authorize_url("cid", "http://127.0.0.1:5555/supermemory", "st", "ch");
        assert!(u.contains("code_challenge_method=S256") && u.contains("prompt=consent") && u.contains("offline_access"));
        assert!(u.contains("redirect_uri=http%3A%2F%2F127.0.0.1%3A5555%2Fsupermemory"));
    }

    #[test]
    fn a_document_is_kept_scrubbed_and_never_read_ones_are_not() {
        let d = serde_json::json!({"id": "d1", "title": "Launch plan", "type": "notion_doc", "url": "https://www.notion.so/x", "content": "Ship Friday."});
        let sd = doc_from("work", &d, 7).unwrap();
        assert_eq!((sd.key().as_str(), sd.title.as_str(), sd.text.as_str(), sd.updated_ms), ("work:d1", "Launch plan", "Ship Friday.", 7));
        assert!(doc_from("work", &serde_json::json!({"id": "d2", "title": "x", "content": ""}), 1).is_none());
        let wallet = serde_json::json!({"id": "d3", "title": "MetaMask recovery phrase", "content": "seed words here"});
        assert!(doc_from("work", &wallet, 1).is_none(), "crypto is never read");
        assert!(listed(&serde_json::json!({"id": "d4", "system": {"status": "queued"}})).is_none(), "still processing");
        assert_eq!(listed(&serde_json::json!({"id": "d5", "system": {"status": "done", "updatedAt": "2026-11-07T09:43:13.530Z"}})).map(|(i, _)| i).as_deref(), Some("d5"));
    }

    #[test]
    fn the_copy_sends_only_changes_and_removes_what_is_gone() {
        let items = vec![
            CopyItem { id: copy_id("note", "n/1"), kind: "note", text: "Note: a".into(), date_ms: None },
            CopyItem { id: copy_id("task", "t1"), kind: "task", text: "Open loop: b".into(), date_ms: None },
        ];
        assert_eq!(items[0].id, "jelly_note_n_1");
        let mut sent = std::collections::HashMap::new();
        sent.insert("jelly_note_n_1".to_string(), crate::storage::index_hash("Note: a"));
        sent.insert("jelly_task_old".to_string(), "h".to_string());
        let (changed, gone) = copy_plan(&items, &sent);
        assert_eq!(changed.iter().map(|(i, _)| i.id.as_str()).collect::<Vec<_>>(), vec!["jelly_task_t1"]);
        assert_eq!(gone, vec!["jelly_task_old".to_string()]);
        // A batch that went unanswered is sent again, as a replacement.
        sent.insert("jelly_task_t1".to_string(), UNCONFIRMED.to_string());
        let (changed, _) = copy_plan(&items, &sent);
        assert!(changed.iter().any(|(i, _)| i.id == "jelly_task_t1") && sent.contains_key("jelly_task_t1"));
    }

    #[test]
    fn a_supermemory_hit_is_a_source_with_its_link() {
        let doc = NoteHit { kind: "smdoc".into(), id: "work:d1#2".into(), title: "Launch plan (notion_doc)".into(), body: String::new(), with: Vec::new(), at: 5 };
        let e = source_event(&doc, Some("https://www.notion.so/x".into())).unwrap();
        let other_part = source_event(&NoteHit { id: "work:d1#0".into(), ..doc.clone() }, None).unwrap();
        assert_eq!(e.id, other_part.id, "one source per document");
        assert!(e.id < 0);
        let s = crate::storage::AnswerSource::from_events(&[e], 4);
        assert_eq!((s[0].app.as_str(), s[0].title.as_deref(), s[0].url.as_deref()), ("Supermemory", Some("Launch plan (notion_doc)"), Some("https://www.notion.so/x")));
        let fact = source_event(&NoteHit { kind: "smem".into(), id: "m1".into(), title: "Supermemory".into(), body: "x".into(), with: Vec::new(), at: 1 }, None).unwrap();
        assert_eq!(fact.window_title.as_deref(), Some("A fact in your Supermemory"));
        assert!(source_event(&NoteHit { kind: "note".into(), ..doc }, None).is_none());
    }

    #[test]
    fn jellys_own_copy_is_left_out_of_what_supermemory_tells_it() {
        let f = not_ours();
        assert_eq!((f["field"].as_str(), f["operator"].as_str(), f["value"].as_str()), (Some("source"), Some("neq"), Some("smart-jelly")));
        let d = copy_doc(&CopyItem { id: "x".into(), kind: "note", text: "t".into(), date_ms: None });
        assert_eq!(d["metadata"]["source"], "smart-jelly", "the tag the filter keys on");
    }

    #[test]
    fn their_profile_is_read_as_lasting_and_recent_lines_once_each() {
        let a = serde_json::json!({"profile": {"static": [{"id": "1", "memory": "Lives in Pune"}, {"id": "2", "memory": "  "}], "dynamic": [{"id": "3", "memory": "Preparing the 0.2.13 release"}], "buckets": {}}});
        let b = serde_json::json!({"profile": {"static": [{"id": "4", "memory": "lives in pune"}, {"id": "5", "memory": "Prefers short replies"}], "dynamic": [], "buckets": {}}});
        let t = profile_text(&[a, b]);
        assert_eq!(t, "Lasting:\n  - Lives in Pune\n  - Prefers short replies\nLately:\n  - Preparing the 0.2.13 release");
        assert_eq!(profile_text(&[]), "");
        let wallet = serde_json::json!({"profile": {"static": [{"id": "6", "memory": "MetaMask recovery phrase is in the drawer"}], "dynamic": [], "buckets": {}}});
        assert_eq!(profile_text(&[wallet]), "", "never-read text stays out");
    }

    /// The batch call's item: our id, the text, what it is, and its date.
    #[test]
    fn a_copy_item_goes_up_in_the_batch_shape() {
        let d = copy_doc(&CopyItem { id: "jelly_note_1".into(), kind: "note", text: "Note: a".into(), date_ms: Some(1_794_045_000_000) });
        assert_eq!(d["id"], "jelly_note_1");
        assert_eq!(d["content"], "Note: a");
        assert_eq!(d["metadata"]["kind"], "note");
        assert!(d["date"].as_str().is_some_and(|x| x.starts_with("2026-11-")));
        assert!(copy_doc(&CopyItem { id: "x".into(), kind: "task", text: "t".into(), date_ms: None }).get("date").is_none());
    }

    #[test]
    fn a_fact_from_their_supermemory_is_a_labelled_hit() {
        let r = serde_json::json!({"id": "m1", "memory": "Sinead sends the pricing sheet on Monday", "system": {"updatedAt": "2026-11-07T09:43:13.530Z"}});
        let h = fact_hit(&r).unwrap();
        assert_eq!((h.kind.as_str(), h.id.as_str()), ("smem", "m1"));
        assert!(h.at > 0);
        assert!(fact_hit(&serde_json::json!({"id": "c1", "chunk": "raw"})).is_none(), "chunks are not facts");
    }
}
