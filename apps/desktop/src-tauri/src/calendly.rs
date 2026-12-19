//! Calendly, read onto this Mac.
//!
//! One button: the browser opens Calendly's consent screen through
//! smartjelly.ai (`calendly_auth.ts` on the production Worker, because
//! Calendly takes one HTTPS return address; on every build, so a reader
//! only ever sees smartjelly.ai and calendly.com), comes back to a port on
//! this Mac, and this Mac
//! exchanges the code with Calendly itself, with a PKCE verifier only it
//! holds. The tokens live in the Keychain; nothing from Calendly is stored
//! on Smart Jelly's servers.
//!
//! Every 15 minutes the bookings from yesterday to two months ahead are
//! read. Each becomes an upcoming meeting by the same rules as a booking
//! read from mail (`mail::schedule_booking`, so the confirmation email and
//! the booking are one meeting); a cancelled one comes off the list. Who
//! booked, their email and what they wrote when booking are kept
//! (`calendly_bookings`, `person_identities`) for the meeting's brief and
//! prep (`person_dossier.rs`).

use crate::storage::{CalendlyBooking, Storage};
use std::io::{BufRead, BufReader, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use tauri::{AppHandle, Emitter, Manager};

const KEYCHAIN_ACCOUNT: &str = "calendly-tokens";
const TOKEN_URL: &str = "https://auth.calendly.com/oauth/token";
const REVOKE_URL: &str = "https://auth.calendly.com/oauth/revoke";
const API: &str = "https://api.calendly.com";
const EVERY: Duration = Duration::from_secs(15 * 60);
const LAST_SYNC: &str = "calendly_last_sync";
const TROUBLE: &str = "calendly_trouble";

static SYNCING: AtomicBool = AtomicBool::new(false);

#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, Default)]
struct Tokens {
    access_token: String,
    refresh_token: String,
    expires_at: i64,
    client_id: String,
    user_uri: String,
    email: String,
    name: String,
    /// A Personal Access Token the person pasted (the open build has no
    /// server to connect through): it never expires and has nothing to
    /// refresh or give back.
    #[serde(default)]
    personal: bool,
}

impl Tokens {
    fn usable(&self) -> bool {
        !self.refresh_token.is_empty() || (self.personal && !self.access_token.is_empty())
    }
}

/// Each build keeps its own login. Calendly's refresh token works once, so
/// one shared login can be used up by the other build (2026-11-07: a login
/// died and 688 reads failed over ten days; this was the likely cause).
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
    crate::keychain::set_item(&account(), &serde_json::to_string(t).map_err(|e| e.to_string())?)
}

/// The login is dead: only connecting again brings it back.
const LOGIN_GONE: &str = "Calendly needs connecting again. Your meetings are still here.";

/// Whether Calendly said this login will never work again.
fn login_is_gone(status: u16, error: &str) -> bool {
    status == 401 || (status == 400 && error == "invalid_grant")
}

/// What a person reads: never a status code or Calendly's own wording. The
/// log keeps those.
fn plain(error: &str) -> String {
    if error.starts_with("Calendly said") {
        "Calendly didn't answer properly just now. Jelly will try again.".into()
    } else if error.starts_with("couldn't reach Calendly") {
        "Couldn't reach Calendly just now. Jelly will try again.".into()
    } else {
        error.to_string()
    }
}

pub fn connected() -> bool {
    load().is_some_and(|t| t.usable())
}

fn now_ms() -> i64 {
    crate::jobs::now_ms()
}

// ---- HTTP -------------------------------------------------------------------

fn post_form(url: &str, form: &[(&str, &str)]) -> Result<serde_json::Value, String> {
    let body = form.iter().map(|(k, v)| format!("{k}={}", crate::google_auth::enc(v))).collect::<Vec<_>>().join("&");
    crate::rt::block_on(async {
        let res = reqwest::Client::new()
            .post(url)
            .header("content-type", "application/x-www-form-urlencoded")
            .body(body)
            .timeout(Duration::from_secs(30))
            .send()
            .await
            .map_err(|e| format!("couldn't reach Calendly: {e}"))?;
        let status = res.status();
        let v: serde_json::Value = res.json().await.unwrap_or(serde_json::Value::Null);
        if !status.is_success() {
            let why = v.get("error_description").or_else(|| v.get("error")).and_then(|e| e.as_str()).unwrap_or("unknown error");
            println!("[calendly] said {status}: {why}");
            if login_is_gone(status.as_u16(), v.get("error").and_then(|e| e.as_str()).unwrap_or("")) {
                return Err(LOGIN_GONE.to_string());
            }
            return Err(format!("Calendly said {status}: {why}"));
        }
        Ok(v)
    })
}

fn get_json(url: &str, token: &str) -> Result<serde_json::Value, String> {
    crate::rt::block_on(async {
        let res = reqwest::Client::new()
            .get(url)
            .bearer_auth(token)
            .timeout(Duration::from_secs(30))
            .send()
            .await
            .map_err(|e| format!("couldn't reach Calendly: {e}"))?;
        let status = res.status();
        let v: serde_json::Value = res.json().await.unwrap_or(serde_json::Value::Null);
        if !status.is_success() {
            let why = v.get("message").or_else(|| v.get("title")).and_then(|e| e.as_str()).unwrap_or("unknown error");
            println!("[calendly] said {status}: {why}");
            if login_is_gone(status.as_u16(), "") {
                return Err(LOGIN_GONE.to_string());
            }
            return Err(format!("Calendly said {status}: {why}"));
        }
        Ok(v)
    })
}

/// With no account the person pastes a Personal Access Token instead of
/// connecting through Smart Jelly's server. Calendly takes it the way it
/// takes an OAuth token (a bearer token, the same reads), so everything
/// after connecting is the same.
pub fn token_only() -> bool {
    crate::own_ai::server_off()
}

/// Whether this build's server has a Calendly app registered.
pub fn available() -> bool {
    // Connecting goes through Smart Jelly's server, so it needs an account.
    if crate::own_ai::server_off() {
        return false;
    }
    let url = format!("{}/auth/calendly/available", crate::signin::SITE);
    crate::rt::block_on(async {
        let Ok(res) = reqwest::Client::new().get(&url).timeout(Duration::from_secs(8)).send().await else { return false };
        res.json::<serde_json::Value>().await.ok().and_then(|v| v.get("available").and_then(|a| a.as_bool())).unwrap_or(false)
    })
}

// ---- Connecting -------------------------------------------------------------

/// The page the browser lands on, back from Calendly. It takes
/// the code out of the address bar at once and tries to close itself; a
/// browser only lets a script close a tab a script opened, so when that is
/// refused it says the tab can be closed. The app comes to the front over
/// it either way (`bring_forward`).
fn landing_page(title: &str, line: &str) -> String {
    let esc = |t: &str| t.replace('&', "&amp;").replace('<', "&lt;");
    format!(
        "<!doctype html><meta charset=utf-8><title>Smart Jelly</title>\
<body style=\"font:16px -apple-system,sans-serif;display:grid;place-items:center;height:90vh;margin:0;background:#faf8f5;color:#1f1a17\">\
<div style=\"text-align:center\"><h2 style=\"margin:0 0 8px\">{}</h2><p id=\"l\" style=\"margin:0;color:#6b625b\">{}</p></div>\
<script>history.replaceState(null,'','/calendly');window.close();\
setTimeout(function(){{window.close();document.getElementById('l').textContent='You can close this tab.';}},1000);</script>",
        esc(title),
        esc(line)
    )
}

fn done_page() -> String {
    landing_page("Calendly connected", "Back to Smart Jelly\u{2026}")
}

fn failed_page(why: &str) -> String {
    landing_page("Not connected", why)
}

/// Smart Jelly to the front on Settings › Calendly, over the browser tab,
/// once the connection is made or has failed (the card shows which).
fn bring_forward(app: &AppHandle) {
    crate::commands::reveal_main_view(app, "today");
    let _ = app.emit("navigate", "settings:calendly");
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

/// Opens Calendly's consent screen, waits for the answer on a loopback
/// port, and keeps the tokens. Blocking: run off the UI thread.
fn connect_blocking(open: impl FnOnce(&str) -> Result<(), String>) -> Result<Tokens, String> {
    let listener = TcpListener::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, 0))).map_err(|e| format!("could not open a local port for Calendly: {e}"))?;
    let port = listener.local_addr().map_err(|e| e.to_string())?.port();
    let (verifier, challenge) = crate::google_auth::pkce();
    let state = {
        use rand::RngCore;
        let mut r = [0u8; 16];
        rand::thread_rng().fill_bytes(&mut r);
        crate::google_auth::b64url_encode(&r)
    };
    open(&format!("{}/auth/calendly/start?challenge={challenge}&state={state}&port={port}", crate::signin::SITE))?;
    let reply = wait_for_reply(listener, &state)?;
    let v = post_form(
        TOKEN_URL,
        &[("grant_type", "authorization_code"), ("code", &reply.code), ("redirect_uri", &reply.redirect_uri), ("client_id", &reply.client_id), ("code_verifier", &verifier)],
    )?;
    let s = |k: &str| v.get(k).and_then(|x| x.as_str()).unwrap_or("").to_string();
    let mut t = Tokens {
        access_token: s("access_token"),
        refresh_token: s("refresh_token"),
        expires_at: now_ms() + v.get("expires_in").and_then(|x| x.as_i64()).unwrap_or(7200) * 1000,
        client_id: reply.client_id.clone(),
        user_uri: s("owner"),
        ..Default::default()
    };
    if t.access_token.is_empty() {
        return Err("Calendly didn't send a token back. Try connecting again.".into());
    }
    if let Ok(me) = get_json(&format!("{API}/users/me"), &t.access_token) {
        let r = &me["resource"];
        t.email = r["email"].as_str().unwrap_or("").to_string();
        t.name = r["name"].as_str().unwrap_or("").to_string();
        if let Some(u) = r["uri"].as_str() {
            t.user_uri = u.to_string();
        }
    }
    save(&t)?;
    println!("[calendly] connected {}", t.email);
    Ok(t)
}

struct Reply {
    code: String,
    client_id: String,
    redirect_uri: String,
}

/// Accepts connections until the Worker sends the browser back (a browser
/// may first ask for /favicon.ico), for five minutes at most.
fn wait_for_reply(listener: TcpListener, state: &str) -> Result<Reply, String> {
    listener.set_nonblocking(true).map_err(|e| e.to_string())?;
    let deadline = std::time::Instant::now() + Duration::from_secs(300);
    loop {
        if std::time::Instant::now() > deadline {
            return Err("Calendly didn't answer within five minutes. Try connecting again.".into());
        }
        let (mut stream, peer) = match listener.accept() {
            Ok(x) => x,
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(150));
                continue;
            }
            Err(e) => return Err(format!("the reply from Calendly couldn't be read: {e}")),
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
        let Some(query) = target.strip_prefix("/calendly?") else {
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
        let field = |k: &str| got.get(k).cloned().unwrap_or_default();
        if got.get("state").map(String::as_str) != Some(state) {
            page(&mut stream, &failed_page("That reply wasn't the one Smart Jelly asked for. Try again from the app."));
            return Err("the reply from Calendly didn't match this request".into());
        }
        if let Some(e) = got.get("error") {
            let why = if e == "access_denied" { "You chose not to connect. Nothing was shared." } else { "Calendly said no." };
            page(&mut stream, &failed_page(why));
            return Err(why.to_string());
        }
        let reply = Reply { code: field("code"), client_id: field("client_id"), redirect_uri: field("redirect_uri") };
        if reply.code.is_empty() || reply.client_id.is_empty() {
            page(&mut stream, &failed_page("Calendly's reply was incomplete. Try again from the app."));
            return Err("Calendly's reply was incomplete".into());
        }
        page(&mut stream, &done_page());
        return Ok(reply);
    }
}

/// A working access token, refreshed when it is about to run out.
fn access() -> Result<Tokens, String> {
    // One renewal at a time: the refresh token works once.
    static RENEWING: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _one = RENEWING.lock().unwrap_or_else(|e| e.into_inner());
    let mut t = load().ok_or("Calendly isn't connected.")?;
    if t.personal || t.expires_at - 60_000 > now_ms() {
        return Ok(t);
    }
    let v = post_form(TOKEN_URL, &[("grant_type", "refresh_token"), ("refresh_token", &t.refresh_token), ("client_id", &t.client_id)])?;
    t.access_token = v.get("access_token").and_then(|x| x.as_str()).unwrap_or("").to_string();
    if let Some(r) = v.get("refresh_token").and_then(|x| x.as_str()) {
        t.refresh_token = r.to_string();
    }
    t.expires_at = now_ms() + v.get("expires_in").and_then(|x| x.as_i64()).unwrap_or(7200) * 1000;
    if t.access_token.is_empty() {
        return Err("Calendly stopped letting Smart Jelly in. Connect it again.".into());
    }
    save(&t)?;
    Ok(t)
}

// ---- Reading bookings -------------------------------------------------------

fn iso(ms: i64) -> String {
    chrono::DateTime::<chrono::Utc>::from_timestamp_millis(ms).map(|d| d.format("%Y-%m-%dT%H:%M:%SZ").to_string()).unwrap_or_default()
}

/// One scheduled event and its invitee, as a booking.
pub fn booking_from(event: &serde_json::Value, invitee: &serde_json::Value) -> Option<CalendlyBooking> {
    let uri = event["uri"].as_str()?.to_string();
    let start_ts = chrono::DateTime::parse_from_rfc3339(event["start_time"].as_str()?).ok()?.timestamp_millis();
    let name = invitee["name"].as_str().map(str::trim).filter(|n| !n.is_empty())?.to_string();
    let answers = invitee["questions_and_answers"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|qa| Some((qa["question"].as_str()?.trim().to_string(), qa["answer"].as_str()?.trim().to_string())))
                .filter(|(q, a)| !q.is_empty() && !a.is_empty())
                .collect()
        })
        .unwrap_or_default();
    let cancelled = event["status"].as_str() == Some("canceled") || invitee["status"].as_str() == Some("canceled");
    Some(CalendlyBooking {
        uri,
        invitee: name,
        email: invitee["email"].as_str().map(|e| e.trim().to_lowercase()).filter(|e| e.contains('@')),
        event_name: event["name"].as_str().unwrap_or("Meeting").to_string(),
        start_ts,
        join_url: event["location"]["join_url"].as_str().map(str::to_string),
        answers,
        status: if cancelled { "canceled".into() } else { "active".into() },
    })
}

/// The booking as the meeting's source text: who, what, when, the link and
/// what they wrote.
pub fn booking_text(b: &CalendlyBooking) -> String {
    use chrono::{Local, TimeZone};
    let when = Local.timestamp_millis_opt(b.start_ts).single().map(|d| d.format("%a %-d %b, %-I:%M %p").to_string()).unwrap_or_default();
    let mut t = format!("Calendly booking: {} with {}\nWhen: {when}", b.event_name, b.invitee);
    if let Some(u) = &b.join_url {
        t.push_str(&format!("\nCall link: {u}"));
    }
    if !b.answers.is_empty() {
        t.push_str("\nThey wrote when booking:");
        for (q, a) in &b.answers {
            t.push_str(&format!("\n- {q}: {a}"));
        }
    }
    t
}

/// One pass: bookings from yesterday to two months ahead, each onto the
/// list (or off it, when cancelled). Returns how many were read.
pub fn sync(app: &AppHandle) -> Result<usize, String> {
    if SYNCING.swap(true, Ordering::SeqCst) {
        return Err("A Calendly read is already running.".into());
    }
    let result = sync_inner(app);
    SYNCING.store(false, Ordering::SeqCst);
    let storage = app.state::<Storage>();
    match &result {
        Ok(_) => {
            storage.set_string_setting(TROUBLE, "");
            storage.set_string_setting(LAST_SYNC, &now_ms().to_string());
        }
        Err(e) => {
            println!("[calendly] {e}");
            // Asked once, not retried every 15 minutes for ever: the dead
            // login goes, and the card offers Connect again.
            if e == LOGIN_GONE {
                crate::keychain::delete_item(&account());
            }
            storage.set_string_setting(TROUBLE, &plain(e));
        }
    }
    let _ = app.emit("calendly-synced", ());
    result
}

fn sync_inner(app: &AppHandle) -> Result<usize, String> {
    let t = access()?;
    let storage = app.state::<Storage>();
    let now = now_ms();
    let mut url = format!(
        "{API}/scheduled_events?user={}&min_start_time={}&max_start_time={}&count=100&sort=start_time:asc",
        crate::google_auth::enc(&t.user_uri),
        iso(now - 86_400_000),
        iso(now + 60 * 86_400_000)
    );
    let mut read = 0;
    for _page in 0..5 {
        let v = get_json(&url, &t.access_token)?;
        for event in v["collection"].as_array().cloned().unwrap_or_default() {
            let Some(event_uri) = event["uri"].as_str() else { continue };
            let invitees = get_json(&format!("{event_uri}/invitees?count=10"), &t.access_token)?;
            let list = invitees["collection"].as_array().cloned().unwrap_or_default();
            let Some(invitee) = list.iter().find(|i| i["status"].as_str() != Some("canceled")).or_else(|| list.first()) else { continue };
            let Some(b) = booking_from(&event, invitee) else { continue };
            storage.save_calendly_booking(&b, now);
            if let Some(e) = &b.email {
                let key = storage.find_person_by_name(&b.invitee).unwrap_or_else(|| format!("name:{}", b.invitee.to_lowercase()));
                storage.add_person_identity(&key, "email", e, "calendly", now);
            }
            let m = crate::mail::BookedMeeting { with: Some(b.invitee.clone()), title: b.event_name.clone(), start_ts: b.start_ts, cancelled: b.status == "canceled", moved: false };
            if crate::mail::schedule_booking(&storage, "Calendly", &booking_text(&b), &m, now) {
                let _ = app.emit("tasks-changed", ());
            }
            read += 1;
        }
        match v["pagination"]["next_page"].as_str() {
            Some(next) if !next.is_empty() => url = next.to_string(),
            _ => break,
        }
    }
    println!("[calendly] read {read} booking(s)");
    Ok(read)
}

pub fn start(app: AppHandle) {
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_secs(30));
        loop {
            if connected() {
                let _ = sync(&app);
            }
            std::thread::sleep(EVERY);
        }
    });
}

// ---- Commands ---------------------------------------------------------------

#[derive(serde::Serialize)]
pub struct UpcomingBooking {
    pub name: String,
    pub start_ts: i64,
    pub event_name: String,
    pub said: Option<String>,
}

#[derive(serde::Serialize)]
pub struct CalendlyStatus {
    pub available: bool,
    /// Connect by pasting a Personal Access Token (no account).
    pub token: bool,
    pub connected: bool,
    pub email: String,
    pub syncing: bool,
    pub last_sync: Option<i64>,
    pub trouble: Option<String>,
    pub upcoming: Vec<UpcomingBooking>,
}

#[tauri::command]
pub async fn calendly_status(app: AppHandle) -> CalendlyStatus {
    let a = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let storage = a.state::<Storage>();
        let t = load();
        let connected = t.as_ref().is_some_and(|t| t.usable());
        let upcoming = if connected {
            storage
                .upcoming_calendly_bookings(now_ms(), 3)
                .into_iter()
                .map(|b| UpcomingBooking { said: b.answers.first().map(|(_, a)| a.clone()), name: b.invitee, start_ts: b.start_ts, event_name: b.event_name })
                .collect()
        } else {
            Vec::new()
        };
        let token = token_only();
        CalendlyStatus {
            // With no account the server is not asked: the token row shows.
            available: connected || (!token && available()),
            token,
            connected,
            email: t.map(|t| if t.email.is_empty() { t.name } else { t.email }).unwrap_or_default(),
            syncing: SYNCING.load(Ordering::SeqCst),
            last_sync: storage.get_string_setting(LAST_SYNC, "").parse().ok(),
            // Old words saved by an earlier build are read plainly too, and
            // with nothing connected only "connect again" still applies.
            trouble: Some(storage.get_string_setting(TROUBLE, "")).filter(|s| !s.is_empty() && (connected || s == LOGIN_GONE)).map(|s| plain(&s)),
            upcoming,
        }
    })
    .await
    .unwrap_or(CalendlyStatus { available: false, token: false, connected: false, email: String::new(), syncing: false, last_sync: None, trouble: None, upcoming: Vec::new() })
}

/// Opens Calendly's consent screen, waits, then reads the bookings.
#[tauri::command]
pub async fn connect_calendly(app: AppHandle) -> Result<String, String> {
    let a = app.clone();
    let result = tauri::async_runtime::spawn_blocking(move || {
        use tauri_plugin_opener::OpenerExt;
        connect_blocking(|url| a.opener().open_url(url, None::<&str>).map_err(|e| format!("could not open your browser: {e}")))
    })
    .await
    .map_err(|e| e.to_string())?;
    // Back to the app, on the Calendly card, whether it worked or not.
    bring_forward(&app);
    let t = result.map_err(|e| plain(&e))?;
    let a = app.clone();
    std::thread::spawn(move || {
        let _ = sync(&a);
    });
    Ok(if t.email.is_empty() { t.name } else { t.email })
}

/// The pasted token as a login, from Calendly's answer to `/users/me`.
fn personal_tokens(token: &str, me: &serde_json::Value) -> Tokens {
    let r = &me["resource"];
    Tokens {
        access_token: token.to_string(),
        expires_at: i64::MAX,
        user_uri: r["uri"].as_str().unwrap_or("").to_string(),
        email: r["email"].as_str().unwrap_or("").to_string(),
        name: r["name"].as_str().unwrap_or("").to_string(),
        personal: true,
        ..Default::default()
    }
}

/// Connects with a Personal Access Token the person pasted: checked with
/// Calendly, kept in the Keychain, then the bookings are read.
#[tauri::command]
pub async fn connect_calendly_token(app: AppHandle, token: String) -> Result<String, String> {
    let token = token.trim().to_string();
    if token.is_empty() {
        return Err("Paste your Calendly token.".into());
    }
    let t = tauri::async_runtime::spawn_blocking(move || {
        let me = get_json(&format!("{API}/users/me"), &token).map_err(|e| {
            if e == LOGIN_GONE { "Calendly didn't accept that token. Check it and paste it again.".to_string() } else { plain(&e) }
        })?;
        let t = personal_tokens(&token, &me);
        if t.user_uri.is_empty() {
            return Err("Calendly didn't say whose token that is. Check it and paste it again.".to_string());
        }
        save(&t)?;
        println!("[calendly] connected with a personal token");
        Ok::<_, String>(t)
    })
    .await
    .map_err(|e| e.to_string())??;
    let a = app.clone();
    std::thread::spawn(move || {
        let _ = sync(&a);
    });
    Ok(if t.email.is_empty() { t.name } else { t.email })
}

#[tauri::command]
pub async fn sync_calendly_now(app: AppHandle) -> Result<usize, String> {
    tauri::async_runtime::spawn_blocking(move || sync(&app)).await.map_err(|e| e.to_string())?
}

/// Stops reading Calendly: the token is given back and forgotten. Meetings
/// already on the list stay.
#[tauri::command]
pub async fn disconnect_calendly(app: AppHandle) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        if let Some(t) = load().filter(|t| !t.personal) {
            let _ = post_form(REVOKE_URL, &[("token", &t.refresh_token), ("client_id", &t.client_id)]);
        }
        crate::keychain::delete_item(&account());
        let storage = app.state::<Storage>();
        storage.clear_calendly_bookings();
        storage.set_string_setting(LAST_SYNC, "");
        storage.set_string_setting(TROUBLE, "");
        let _ = app.emit("calendly-synced", ());
    })
    .await
    .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_calendly_event_and_its_invitee_read_as_a_booking() {
        let event = serde_json::json!({
            "uri": "https://api.calendly.com/scheduled_events/E1", "name": "30 Minute Meeting", "status": "active",
            "start_time": "2026-10-17T16:00:00.000000Z", "location": { "type": "google_conference", "join_url": "https://meet.google.com/abc-defg-hij" }
        });
        let invitee = serde_json::json!({
            "name": "Pranav Sharma", "email": "Pranav@Example.com", "status": "active",
            "questions_and_answers": [{ "question": "What would you like to discuss?", "answer": "Help with the launch video" }, { "question": "Phone", "answer": "" }]
        });
        let b = booking_from(&event, &invitee).unwrap();
        assert_eq!(b.invitee, "Pranav Sharma");
        assert_eq!(b.email.as_deref(), Some("pranav@example.com"));
        assert_eq!(b.answers, vec![("What would you like to discuss?".to_string(), "Help with the launch video".to_string())]);
        assert_eq!(b.status, "active");
        let text = booking_text(&b);
        assert!(text.starts_with("Calendly booking: 30 Minute Meeting with Pranav Sharma"));
        assert!(text.contains("Call link: https://meet.google.com/abc-defg-hij"));
        assert!(text.contains("- What would you like to discuss?: Help with the launch video"));
        let off = booking_from(&serde_json::json!({ "uri": "u", "name": "x", "status": "canceled", "start_time": "2026-10-17T16:00:00Z", "location": {} }), &invitee).unwrap();
        assert_eq!(off.status, "canceled");
    }

    #[test]
    fn the_landing_page_hides_the_code_and_closes_itself() {
        let ok = done_page();
        assert!(ok.contains("history.replaceState(null,'','/calendly')"), "the code leaves the address bar");
        assert!(ok.contains("window.close()") && ok.contains("You can close this tab."));
        assert!(ok.contains("Calendly connected"));
        let no = failed_page("You chose <not> to connect.");
        assert!(no.contains("Not connected") && no.contains("You chose &lt;not> to connect."));
    }
}

#[cfg(test)]
mod login_tests {
    use super::*;

    /// Staging and production never share a login (2026-11-07).
    #[test]
    fn each_build_keeps_its_own_login() {
        assert_eq!(account_for(None), "calendly-tokens");
        assert_eq!(account_for(Some("staging")), "calendly-tokens.staging");
    }

    /// A pasted Personal Access Token is a login like any other: kept in
    /// the Keychain, connected, and used as it is, never refreshed.
    #[test]
    fn a_personal_token_connects_and_is_used_without_refreshing() {
        crate::keychain::delete_item(&account());
        assert!(!connected());
        let me = serde_json::json!({ "resource": { "uri": "https://api.calendly.com/users/U1", "email": "rohit@example.com", "name": "Rohit" } });
        let t = personal_tokens("pat-123", &me);
        assert!(t.personal && t.refresh_token.is_empty() && t.client_id.is_empty());
        assert_eq!(t.user_uri, "https://api.calendly.com/users/U1");
        save(&t).unwrap();
        assert!(connected(), "a token with nothing to refresh still counts");
        // No network: a personal token is handed back as it is.
        assert_eq!(access().unwrap().access_token, "pat-123");
        // An older saved login without the field still reads.
        let old: Tokens = serde_json::from_str(r#"{"access_token":"a","refresh_token":"r","expires_at":0,"client_id":"c","user_uri":"u","email":"","name":""}"#).unwrap();
        assert!(!old.personal && old.usable());
        crate::keychain::delete_item(&account());
        assert!(!connected());
    }

    #[test]
    fn a_dead_login_is_told_apart_from_a_passing_failure() {
        assert!(login_is_gone(400, "invalid_grant"));
        assert!(login_is_gone(401, ""));
        assert!(!login_is_gone(400, "invalid_request"));
        assert!(!login_is_gone(500, ""));
    }

    /// No status code or Calendly wording on screen.
    #[test]
    fn errors_read_plainly() {
        for raw in ["Calendly said 500 Internal Server Error: boom", "couldn't reach Calendly: error sending request"] {
            let said = plain(raw);
            assert!(!said.contains("500") && !said.contains("sending"), "{said}");
        }
        assert_eq!(plain(LOGIN_GONE), LOGIN_GONE);
    }
}
