//! Google apps, connected on this Mac: Gmail,
//! Calendar, Contacts, Drive and Tasks, read and write, with nothing
//! passing through or kept on Smart Jelly's servers.
//!
//! Sign-in to Smart Jelly goes through the Worker (`signin.rs`), which
//! holds the web client's secret. Google's API tokens must not ride that
//! path -- they would cross our server every hour -- so the apps have a
//! login of their own, the one Google designed for desktop apps:
//!
//! * a "Desktop app" OAuth client, whose secret Google documents as not
//!   confidential (it ships inside every desktop app that uses one);
//! * PKCE, so a code intercepted on its way back is useless to anyone else;
//! * the redirect to a loopback port this app is listening on;
//! * the token exchange and every refresh, straight from this Mac to
//!   oauth2.googleapis.com;
//! * the tokens in the macOS Keychain, never in the database or a log.
//!
//! One consent screen asks for every app at once, so nobody is asked
//! twice. What was actually granted is kept, because the reader can untick
//! any box on Google's screen and each sync only runs for what it has.

use std::io::{BufRead, BufReader, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener};
use std::time::Duration;

use sha2::{Digest, Sha256};

/// The Keychain item holding the token set (JSON).
const KEYCHAIN_ACCOUNT: &str = "google_connector";

/// The Keychain item this build keeps its Google sign-in in. Staging has
/// its own (2026-10-25): the two builds shared one item while using two
/// different Google clients, so one could not refresh the other's token,
/// and "Disconnect" on one cut the other off with 401s everywhere.
fn keychain_account() -> String {
    match crate::storage::build_env() {
        Some(env) => format!("{KEYCHAIN_ACCOUNT}.{env}"),
        None => KEYCHAIN_ACCOUNT.to_string(),
    }
}

/// Everything Smart Jelly asks Google for, in one consent screen.
pub const SCOPES: &[&str] = &[
    "openid",
    "email",
    "profile",
    // Mail: read, and write drafts and send them when the reader says so.
    // Not gmail.modify: Smart Jelly never relabels or archives mail, and
    // Google's review asks for the narrowest scopes that do the job.
    "https://www.googleapis.com/auth/gmail.readonly",
    "https://www.googleapis.com/auth/gmail.compose",
    // Calendar: which calendars there are, and events on them read and
    // written. Not the full `calendar` scope: nothing here creates,
    // shares or deletes a calendar, and Google's review asks for the
    // narrowest scopes that do the job.
    "https://www.googleapis.com/auth/calendar.calendarlist.readonly",
    "https://www.googleapis.com/auth/calendar.events",
    // Contacts: read only, plus "other contacts" (people you mailed).
    // Nothing writes a contact, so no write scope.
    "https://www.googleapis.com/auth/contacts.readonly",
    "https://www.googleapis.com/auth/contacts.other.readonly",
    // Drive: read Docs, Sheets, Slides; write files Smart Jelly makes.
    "https://www.googleapis.com/auth/drive.readonly",
    "https://www.googleapis.com/auth/drive.file",
];

/// Which Google app a scope belongs to, for the Settings card.
pub fn app_of_scope(scope: &str) -> Option<&'static str> {
    let s = scope.rsplit('/').next().unwrap_or(scope);
    Some(match s {
        x if x.starts_with("gmail") => "gmail",
        x if x.starts_with("calendar") => "calendar",
        x if x.starts_with("contacts") => "contacts",
        x if x.starts_with("drive") => "drive",
        x if x.starts_with("tasks") => "tasks",
        _ => return None,
    })
}

/// Where the person's own desktop client is kept when this build has none
/// built in (the open build may ship without one): the ID in settings, the
/// secret in the Keychain like every other key.
pub const OWN_CLIENT_ID: &str = "google_client_id";
pub const OWN_CLIENT_SECRET: &str = "google-desktop-client-secret";

/// The desktop client. Built in through the environment at compile time
/// (GOOGLE_DESKTOP_CLIENT_ID / _SECRET), else the person's own (Settings ›
/// Google apps), else a developer's (`google_client_secret` setting, or
/// the staging file in a debug build).
pub fn client(storage: &crate::storage::Storage) -> Option<(String, String)> {
    if let Some(c) = compiled_client() {
        return Some(c);
    }
    let id = storage.get_string_setting(OWN_CLIENT_ID, "");
    let secret = Some(storage.get_string_setting("google_client_secret", ""))
        .filter(|s| !s.trim().is_empty())
        .or_else(|| crate::keychain::get_item(OWN_CLIENT_SECRET))
        .unwrap_or_default();
    if !id.trim().is_empty() && !secret.trim().is_empty() {
        return Some((id.trim().to_string(), secret.trim().to_string()));
    }
    staging_file_client()
}

/// Whether this build carries a client of its own, so nobody is asked for
/// one.
pub fn built_in() -> bool {
    compiled_client().is_some() || staging_file_client().is_some()
}

fn compiled_client() -> Option<(String, String)> {
    let id = option_env!("GOOGLE_DESKTOP_CLIENT_ID").map(str::trim).filter(|s| !s.is_empty())?;
    let secret = option_env!("GOOGLE_DESKTOP_CLIENT_SECRET").map(str::trim).filter(|s| !s.is_empty())?;
    Some((id.to_string(), secret.to_string()))
}

/// A debug build on this Mac: the staging client file beside the sources,
/// read at run time, so a build made without the variables in the
/// environment still connects.
fn staging_file_client() -> Option<(String, String)> {
    if !cfg!(debug_assertions) || cfg!(test) {
        return None;
    }
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/google-client.staging.env");
    let text = std::fs::read_to_string(path).ok()?;
    let get = |key: &str| {
        text.lines()
            .filter_map(|l| l.trim().strip_prefix(key).and_then(|r| r.strip_prefix('=')))
            .map(|v| v.trim().trim_matches('"').to_string())
            .find(|v| !v.is_empty())
    };
    Some((get("GOOGLE_DESKTOP_CLIENT_ID")?, get("GOOGLE_DESKTOP_CLIENT_SECRET")?))
}

/// What to say with no client: with none built in, the person adds their
/// own; else the build is broken and an update fixes it.
fn no_client(broken: &str) -> String {
    if built_in() { broken.to_string() } else { "Add your Google client in Settings › Google apps first.".to_string() }
}

/// Keeps the person's own desktop client. An empty secret keeps the one
/// already saved, so the ID can be corrected without pasting it again.
pub fn set_own_client(storage: &crate::storage::Storage, id: &str, secret: &str) -> Result<(), String> {
    let id = id.trim();
    if id.is_empty() {
        return Err("Paste the client ID.".into());
    }
    // Google's desktop client IDs all end this way; anything else is a
    // different value pasted into the wrong box.
    if !id.ends_with(".apps.googleusercontent.com") || id.contains(char::is_whitespace) {
        return Err("That is not a Google client ID. It ends in .apps.googleusercontent.com.".into());
    }
    let secret = secret.trim();
    if secret.is_empty() && crate::keychain::get_item(OWN_CLIENT_SECRET).is_none() {
        return Err("Paste the client secret too.".into());
    }
    if !secret.is_empty() {
        crate::keychain::set_item(OWN_CLIENT_SECRET, secret)?;
    }
    storage.set_string_setting(OWN_CLIENT_ID, id);
    Ok(())
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, Default)]
pub struct Tokens {
    pub access_token: String,
    pub refresh_token: String,
    /// When the access token stops working, ms since the epoch.
    pub expires_at: i64,
    /// Space-separated, as Google returned them.
    pub scope: String,
    pub email: String,
}

impl Tokens {
    pub fn has(&self, app: &str) -> bool {
        self.scope.split_whitespace().any(|s| app_of_scope(s) == Some(app))
    }
}

/// The tokens as last read or saved, for the moment the Keychain does not
/// answer (live 2026-10-25, production 0.2.6: the Drive step of a sync
/// refreshed the access token, the Keychain read came back empty, and
/// Drive showed "Problem: Google apps aren't connected" while the other
/// three apps had just synced on the same sign-in).
static LAST_GOOD: std::sync::Mutex<Option<Tokens>> = std::sync::Mutex::new(None);

pub fn load() -> Option<Tokens> {
    let t: Option<Tokens> = crate::keychain::get_item(&keychain_account()).and_then(|s| serde_json::from_str(&s).ok());
    if let Some(t) = &t {
        *LAST_GOOD.lock().unwrap() = Some(t.clone());
    }
    t
}

/// `load`, tried a few times over about a second, then the tokens last
/// read or saved in this process. `None` only when there never were any.
pub(crate) fn load_patiently() -> Option<Tokens> {
    for attempt in 0..4 {
        if let Some(t) = load() {
            return Some(t);
        }
        if attempt < 3 {
            std::thread::sleep(std::time::Duration::from_millis(300));
        }
    }
    let last = LAST_GOOD.lock().unwrap().clone();
    if last.is_some() {
        println!("[google] the Keychain did not answer; using the sign-in read earlier in this session");
    }
    last
}

fn save(t: &Tokens) -> Result<(), String> {
    *LAST_GOOD.lock().unwrap() = Some(t.clone());
    crate::keychain::set_item(&keychain_account(), &serde_json::to_string(t).map_err(|e| e.to_string())?)
}

/// Connected when the Keychain says so, or when it is slow to answer and
/// this session already read a sign-in (cleared on disconnect). A plain
/// `load` here let one slow Keychain read skip every sync round from 07:18
/// on 26 Oct, so a meeting deleted in Google Calendar stayed on Today.
pub fn connected() -> bool {
    load()
        .or_else(|| LAST_GOOD.lock().unwrap().clone())
        .is_some_and(|t| !t.refresh_token.is_empty())
}

// ---- base64url (no padding), for PKCE and Gmail bodies ----------------------

const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

pub fn b64url_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 4 / 3 + 4);
    for chunk in bytes.chunks(3) {
        let n = (chunk[0] as u32) << 16 | (*chunk.get(1).unwrap_or(&0) as u32) << 8 | *chunk.get(2).unwrap_or(&0) as u32;
        let take = chunk.len() + 1;
        for i in 0..take {
            out.push(B64[((n >> (18 - 6 * i)) & 63) as usize] as char);
        }
    }
    out
}

/// Accepts both alphabets and missing or present padding: Gmail sends
/// url-safe without padding, other APIs sometimes send standard.
pub fn b64_decode(s: &str) -> Option<Vec<u8>> {
    let val = |c: u8| -> Option<u32> {
        Some(match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'-' | b'+' => 62,
            b'_' | b'/' => 63,
            _ => return None,
        } as u32)
    };
    let clean: Vec<u8> = s.bytes().filter(|c| !c.is_ascii_whitespace() && *c != b'=').collect();
    let mut out = Vec::with_capacity(clean.len() * 3 / 4);
    for chunk in clean.chunks(4) {
        if chunk.len() == 1 {
            return None;
        }
        let mut n = 0u32;
        for (i, c) in chunk.iter().enumerate() {
            n |= val(*c)? << (18 - 6 * i);
        }
        out.push((n >> 16) as u8);
        if chunk.len() > 2 {
            out.push((n >> 8) as u8);
        }
        if chunk.len() > 3 {
            out.push(n as u8);
        }
    }
    Some(out)
}

pub(crate) fn pkce() -> (String, String) {
    use rand::RngCore;
    let mut raw = [0u8; 32];
    rand::thread_rng().fill_bytes(&mut raw);
    let verifier = b64url_encode(&raw);
    let challenge = b64url_encode(&Sha256::digest(verifier.as_bytes()));
    (verifier, challenge)
}

pub(crate) fn enc(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

pub(crate) fn dec(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'%' if i + 2 < b.len() => {
                if let Some(v) = std::str::from_utf8(&b[i + 1..i + 3]).ok().and_then(|h| u8::from_str_radix(h, 16).ok()) {
                    out.push(v);
                    i += 3;
                    continue;
                }
                out.push(b'%');
            }
            b'+' => out.push(b' '),
            c => out.push(c),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// The consent URL: every scope, offline access so a refresh token comes
/// back, and the consent screen shown even to someone who said yes before
/// (Google only returns a refresh token on a fresh consent).
pub fn consent_url(client_id: &str, redirect: &str, challenge: &str, state: &str, login_hint: Option<&str>) -> String {
    let mut url = format!(
        "https://accounts.google.com/o/oauth2/v2/auth?response_type=code&client_id={}&redirect_uri={}&scope={}\
         &code_challenge={challenge}&code_challenge_method=S256&state={state}&access_type=offline&prompt=consent\
         &include_granted_scopes=true",
        enc(client_id),
        enc(redirect),
        enc(&SCOPES.join(" ")),
    );
    if let Some(h) = login_hint.filter(|h| !h.is_empty()) {
        url.push_str(&format!("&login_hint={}", enc(h)));
    }
    url
}

const DONE_PAGE: &str = "<!doctype html><meta charset=utf-8><title>Smart Jelly</title>\
<body style=\"font:16px -apple-system,sans-serif;display:grid;place-items:center;height:90vh;background:#faf8f5;color:#1f1a17\">\
<div style=\"text-align:center\"><h2 style=\"margin:0 0 8px\">Google apps connected</h2><p style=\"margin:0;color:#6b625b\">\
You can close this tab and go back to Smart Jelly.</p></div>";

fn failed_page(why: &str) -> String {
    format!(
        "<!doctype html><meta charset=utf-8><title>Smart Jelly</title><body style=\"font:16px -apple-system,sans-serif;\
display:grid;place-items:center;height:90vh;background:#faf8f5;color:#1f1a17\"><div style=\"text-align:center\">\
<h2 style=\"margin:0 0 8px\">Not connected</h2><p style=\"margin:0;color:#6b625b\">{}</p></div>",
        why.replace('<', "&lt;")
    )
}

/// Opens Google's consent screen, waits for the answer on a loopback port,
/// and keeps the tokens. Blocking: run off the UI thread.
pub fn connect_blocking(storage: &crate::storage::Storage, open: impl FnOnce(&str) -> Result<(), String>) -> Result<Tokens, String> {
    let (client_id, client_secret) = client(storage).ok_or_else(|| no_client("Google can't be connected in this version of Smart Jelly. Update the app and try again."))?;
    let listener = TcpListener::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, 0)))
        .map_err(|e| { println!("[google] loopback bind failed: {e}"); "Smart Jelly couldn't open the Google sign-in. Try again.".to_string() })?;
    let port = listener.local_addr().map_err(|e| e.to_string())?.port();
    let redirect = format!("http://127.0.0.1:{port}");
    let (verifier, challenge) = pkce();
    let state = {
        use rand::RngCore;
        let mut r = [0u8; 16];
        rand::thread_rng().fill_bytes(&mut r);
        b64url_encode(&r)
    };
    let hint = storage.get_string_setting(crate::signin::SESSION_EMAIL_SETTING, "");
    open(&consent_url(&client_id, &redirect, &challenge, &state, Some(&hint)))?;

    let (code, scope) = wait_for_code(listener, &state)?;
    let tokens = exchange(&client_id, &client_secret, &code, &redirect, &verifier, &scope)?;
    save(&tokens)?;
    println!("[google] connected {} ({} scopes)", tokens.email, tokens.scope.split_whitespace().count());
    Ok(tokens)
}

/// Accepts connections until Google's redirect arrives (a browser may
/// first ask for /favicon.ico), for five minutes at most.
fn wait_for_code(listener: TcpListener, state: &str) -> Result<(String, String), String> {
    listener.set_nonblocking(true).map_err(|e| e.to_string())?;
    let deadline = std::time::Instant::now() + Duration::from_secs(300);
    loop {
        if std::time::Instant::now() > deadline {
            return Err("Google didn't answer within five minutes. Try connecting again.".into());
        }
        let (mut stream, peer) = match listener.accept() {
            Ok(x) => x,
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(150));
                continue;
            }
            Err(e) => return Err(format!("the reply from Google couldn't be read: {e}")),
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
        let Some((_, query)) = target.split_once('?') else {
            let _ = stream.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
            continue;
        };
        let mut code = String::new();
        let mut got_state = String::new();
        let mut scope = String::new();
        let mut error = String::new();
        for pair in query.split('&') {
            let Some((k, v)) = pair.split_once('=') else { continue };
            match k {
                "code" => code = dec(v),
                "state" => got_state = dec(v),
                "scope" => scope = dec(v),
                "error" => error = dec(v),
                _ => {}
            }
        }
        let reply = |stream: &mut std::net::TcpStream, body: &str| {
            let _ = stream.write_all(
                format!("HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len())
                    .as_bytes(),
            );
        };
        if !error.is_empty() {
            let why = if error == "access_denied" { "You chose not to connect. Nothing was shared." } else { "Google said no." };
            reply(&mut stream, &failed_page(why));
            return Err(why.to_string());
        }
        if got_state != state || code.is_empty() {
            reply(&mut stream, &failed_page("That reply wasn't the one Smart Jelly asked for. Try again from the app."));
            return Err("the reply from Google didn't match this request".into());
        }
        reply(&mut stream, DONE_PAGE);
        return Ok((code, scope));
    }
}

fn post_form(url: &str, form: &[(&str, &str)]) -> Result<serde_json::Value, String> {
    let body = form.iter().map(|(k, v)| format!("{k}={}", enc(v))).collect::<Vec<_>>().join("&");
    crate::rt::block_on(async {
        let res = reqwest::Client::new()
            .post(url)
            .header("content-type", "application/x-www-form-urlencoded")
            .body(body)
            .timeout(Duration::from_secs(30))
            .send()
            .await
            .map_err(|e| format!("couldn't reach Google: {e}"))?;
        let status = res.status();
        let v: serde_json::Value = res.json().await.map_err(|e| format!("Google sent something unreadable: {e}"))?;
        if !status.is_success() {
            // The code as well as the words: an expired sign-in answers
            // {error: "invalid_grant", error_description: "Bad Request"},
            // and the words alone hid it (live 2026-11-18: every sync
            // failed with "Bad Request" for days and nobody was told).
            let code = v.get("error").and_then(|e| e.as_str()).unwrap_or("");
            let words = v.get("error_description").and_then(|e| e.as_str()).unwrap_or("");
            let why = match (code, words) {
                ("", "") => "unknown error".to_string(),
                (c, "") => c.to_string(),
                ("", w) => w.to_string(),
                (c, w) => format!("{c}: {w}"),
            };
            return Err(format!("Google said {status}: {why}"));
        }
        Ok(v)
    })
}

/// The email inside Google's ID token (its middle part is plain JSON).
fn email_from_id_token(id_token: &str) -> String {
    id_token
        .split('.')
        .nth(1)
        .and_then(b64_decode)
        .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok())
        .and_then(|v| v.get("email").and_then(|e| e.as_str()).map(str::to_string))
        .unwrap_or_default()
}

fn exchange(client_id: &str, secret: &str, code: &str, redirect: &str, verifier: &str, scope_hint: &str) -> Result<Tokens, String> {
    let v = post_form(
        "https://oauth2.googleapis.com/token",
        &[
            ("grant_type", "authorization_code"),
            ("code", code),
            ("client_id", client_id),
            ("client_secret", secret),
            ("redirect_uri", redirect),
            ("code_verifier", verifier),
        ],
    )?;
    let s = |k: &str| v.get(k).and_then(|x| x.as_str()).unwrap_or("").to_string();
    let refresh = s("refresh_token");
    if refresh.is_empty() {
        return Err("Google didn't hand over lasting access. Disconnect Smart Jelly in your Google account's security settings, then connect again.".into());
    }
    let scope = if s("scope").is_empty() { scope_hint.to_string() } else { s("scope") };
    Ok(Tokens {
        access_token: s("access_token"),
        refresh_token: refresh,
        expires_at: crate::jobs::now_ms() + v.get("expires_in").and_then(|x| x.as_i64()).unwrap_or(3600) * 1000,
        scope,
        email: email_from_id_token(&s("id_token")),
    })
}

/// A working access token, refreshed straight with Google when it is
/// within a minute of expiring.
pub fn access_token(storage: &crate::storage::Storage) -> Result<String, String> {
    token_with(storage, false)
}

/// A fresh access token now, whatever the clock says: for a 401 from
/// Google, which means the one in hand was revoked or is otherwise dead
/// (live 2026-10-25: every app said "401 Unauthorized" for ten minutes at
/// a time while the token still looked valid here).
pub fn refresh_now(storage: &crate::storage::Storage) -> Result<String, String> {
    token_with(storage, true)
}

fn token_with(storage: &crate::storage::Storage, force: bool) -> Result<String, String> {
    let mut t = load_patiently().ok_or("Google apps aren't connected.")?;
    if !force && t.expires_at - crate::jobs::now_ms() > 60_000 && !t.access_token.is_empty() {
        return Ok(t.access_token);
    }
    let (id, secret) = client(storage).ok_or_else(|| no_client("Google can't be reached from this version of Smart Jelly. Update the app and try again."))?;
    let v = post_form(
        "https://oauth2.googleapis.com/token",
        &[("grant_type", "refresh_token"), ("refresh_token", &t.refresh_token), ("client_id", &id), ("client_secret", &secret)],
    )
    .map_err(|e| {
        if e.contains("unauthorized_client") {
            // A sign-in made with another app's Google client (one brought
            // over from Smart Jelly): it can never refresh here. Forgotten
            // on this computer only, never revoked, since the other app
            // still uses it; then it waits in Settings like an expired one.
            crate::keychain::delete_item(&keychain_account());
            *LAST_GOOD.lock().unwrap() = None;
            println!("[google] a sign-in from another app's client was forgotten here; connect again");
        }
        if e.contains("invalid_grant") || e.contains("unauthorized_client") {
            // Revoked from the Google account, or expired: say so, plainly.
            // Said once, the moment it is found (otherwise every sync
            // fails silently for days); after that it waits in Settings.
            let first = storage.get_string_setting("google_trouble", "").is_empty();
            storage.set_string_setting("google_trouble", "Google access was removed or expired. Connect again in Settings › Connected apps.");
            if first {
                if let Some(app) = crate::agents::app() {
                    crate::notify::show(app, "Google needs connecting again", "Open Settings, Connected apps, and connect Google. Until then Jelly cannot read your mail or calendar.");
                }
            }
        }
        e
    })?;
    t.access_token = v.get("access_token").and_then(|x| x.as_str()).unwrap_or("").to_string();
    t.expires_at = crate::jobs::now_ms() + v.get("expires_in").and_then(|x| x.as_i64()).unwrap_or(3600) * 1000;
    if let Some(s) = v.get("scope").and_then(|x| x.as_str()) {
        t.scope = s.to_string();
    }
    save(&t)?;
    storage.set_string_setting("google_trouble", "");
    Ok(t.access_token)
}

/// Forgets the tokens here and tells Google to revoke them.
pub fn disconnect() {
    if let Some(t) = load() {
        let token = if t.refresh_token.is_empty() { t.access_token } else { t.refresh_token };
        let _ = post_form("https://oauth2.googleapis.com/revoke", &[("token", &token)]);
    }
    crate::keychain::delete_item(&keychain_account());
    *LAST_GOOD.lock().unwrap() = None;
    println!("[google] disconnected");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64url_round_trips_and_reads_gmail_bodies() {
        for s in ["", "a", "ab", "abc", "abcd", "hello, Jay — 10:30?", "\u{1F600} émoji"] {
            assert_eq!(b64_decode(&b64url_encode(s.as_bytes())).unwrap(), s.as_bytes(), "{s:?}");
        }
        // Gmail's form: url-safe, no padding; and standard with padding.
        assert_eq!(b64_decode("SGkgSmF5").unwrap(), b"Hi Jay");
        assert_eq!(b64_decode("SGk_").unwrap(), [72, 105, 63]);
        assert_eq!(b64_decode("SGk/").unwrap(), [72, 105, 63]);
        assert_eq!(b64_decode("SGk=").unwrap(), b"Hi");
    }

    /// A build with no client: the person's own is kept, the ID in
    /// settings and the secret in the Keychain, and is what connects.
    #[test]
    fn the_persons_own_client_is_kept_and_used() {
        if compiled_client().is_some() {
            return; // a release build's own client always wins
        }
        let storage = crate::storage::Storage::in_memory_for_tests();
        crate::keychain::delete_item(OWN_CLIENT_SECRET);
        assert!(client(&storage).is_none());
        assert!(set_own_client(&storage, "not a client id", "s").is_err());
        assert!(set_own_client(&storage, "123-abc.apps.googleusercontent.com", "").is_err(), "a first save needs the secret");
        set_own_client(&storage, " 123-abc.apps.googleusercontent.com ", " GOCSPX-secret ").unwrap();
        assert_eq!(client(&storage), Some(("123-abc.apps.googleusercontent.com".into(), "GOCSPX-secret".into())));
        assert_eq!(crate::keychain::get_item(OWN_CLIENT_SECRET).as_deref(), Some("GOCSPX-secret"), "the secret is in the Keychain");
        assert_eq!(storage.get_string_setting("google_client_secret", ""), "", "never in the database");
        // A new ID alone keeps the saved secret.
        set_own_client(&storage, "456-def.apps.googleusercontent.com", "").unwrap();
        assert_eq!(client(&storage).unwrap(), ("456-def.apps.googleusercontent.com".into(), "GOCSPX-secret".into()));
        assert!(no_client("broken").contains("Settings › Google apps"));
        crate::keychain::delete_item(OWN_CLIENT_SECRET);
    }

    #[test]
    fn pkce_challenge_is_the_sha256_of_the_verifier() {
        let (v, c) = pkce();
        assert!(v.len() >= 43, "verifier long enough");
        assert_eq!(c, b64url_encode(&Sha256::digest(v.as_bytes())));
    }

    #[test]
    fn the_consent_url_asks_for_every_app_offline() {
        let u = consent_url("cid.apps.googleusercontent.com", "http://127.0.0.1:5555", "CH", "ST", Some("a@b.com"));
        for needle in ["gmail.readonly", "gmail.compose", "calendar.calendarlist.readonly", "calendar.events", "contacts.readonly", "contacts.other.readonly", "drive.readonly", "drive.file", "access_type=offline", "prompt=consent", "code_challenge_method=S256", "login_hint=a%40b.com", "redirect_uri=http%3A%2F%2F127.0.0.1%3A5555"] {
            assert!(u.contains(needle), "{needle} missing from {u}");
        }
        // Only the narrow scopes Google's review asks for: no Tasks, and not
        // the full Calendar or Contacts scopes (2026-10-09).
        for absent in ["auth%2Ftasks", "auth%2Fcalendar%20", "auth%2Fcontacts%20"] {
            assert!(!u.contains(absent), "{absent} should not be asked for: {u}");
        }
    }

    #[test]
    fn scopes_name_their_apps() {
        let t = Tokens { scope: "openid https://www.googleapis.com/auth/calendar https://www.googleapis.com/auth/gmail.readonly".into(), ..Default::default() };
        assert!(t.has("calendar") && t.has("gmail"));
        assert!(!t.has("drive") && !t.has("contacts"));
        assert_eq!(dec("a%20b%2Fc+d"), "a b/c d");
    }
}
