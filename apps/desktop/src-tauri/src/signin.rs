//! Signing in to the hosted backend, from a desktop app.
//!
//! Google will not redirect to an app; it redirects to a URL. So the app
//! opens the reader's browser at the proxy's `/auth/start`, having first
//! bound a throwaway HTTP listener on a loopback port and told the proxy
//! to bounce the finished token back to it. One request later the listener
//! has the token and shuts down.
//!
//! The listener binds port 0 and asks the OS which port it got, rather
//! than picking one: a hardcoded port is occupied sooner or later, and the
//! failure ("address in use") lands on a reader who has no idea what a
//! port is. It also only ever accepts from loopback, and stops after the
//! first request, so the window in which anything is listening is one
//! browser redirect wide.

use crate::backend;
use std::io::{BufRead, BufReader, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener};
use std::time::Duration;
use tauri::State;
use tauri_plugin_opener::OpenerExt;

use crate::storage::Storage;

pub const SESSION_TOKEN_SETTING: &str = "proxy_session_token";
pub const SESSION_EMAIL_SETTING: &str = "proxy_session_email";

/// How long to wait for the reader to finish with Google before giving up.
/// Long enough to find a password manager, short enough that a forgotten
/// window does not leave a socket open all day.
const SIGN_IN_TIMEOUT: Duration = Duration::from_secs(300);

fn proxy_base() -> String {
    crate::backend::proxy_base_public()
}

/// The company's own address, which is what a reader should see while
/// signing in (otherwise Google's chooser names the Worker's address,
/// and the page after it has no domain at all).
pub(crate) const SITE: &str = "https://smartjelly.ai";

/// Where sign-in starts. Production goes through smartjelly.ai, which
/// forwards `/auth/*` to the Worker, so Google's chooser and the address
/// bar both show the company's domain. Staging, and a developer pointing
/// at a local Worker, keep talking to the Worker directly.
pub(crate) fn auth_base() -> String {
    let overridden = std::env::var("JELLY_PROXY_URL").map(|v| !v.trim().is_empty()).unwrap_or(false);
    if overridden || crate::storage::build_env() == Some("staging") {
        proxy_base()
    } else {
        SITE.to_string()
    }
}

/// What the browser shows after Google sends it back. The reader is done
/// at this point -- the app already has the token -- so this exists only
/// so the tab does not sit on a blank page.
fn done_page(ok: bool, detail: &str) -> String {
    // Signed in: hand the tab to the website's own page, so what the reader
    // is left looking at is smartjelly.ai rather than a bare local address
    // -- which also takes the session token out of the address bar.
    if ok {
        return format!(
            "HTTP/1.1 303 See Other\r\nLocation: {SITE}/signed-in\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        );
    }
    let body = detail;
    format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nConnection: close\r\n\r\n\
         <!doctype html><meta charset=utf-8><title>Jelly</title>\
         <style>body{{font:16px/1.6 -apple-system,sans-serif;display:grid;place-items:center;\
         height:100vh;margin:0;text-align:center;color:#1d2421;background:#f4f1e9}}\
         h1{{font-size:24px;font-weight:560;margin:0 0 6px}}p{{color:#65716a;margin:0}}</style>\
         <div>{body}</div>"
    )
}

/// What the person reads when sign-in is cancelled, abandoned or times out.
const SIGN_IN_UNFINISHED: &str = "Sign-in didn't finish. Try again.";

/// Reads `GET /cb?token=...&email=...` off one connection.
fn wait_for_callback(listener: TcpListener) -> Result<(String, String, String), String> {
    wait_for_callback_within(listener, SIGN_IN_TIMEOUT)
}

/// A blocking accept waited forever when the person cancelled at Google or
/// closed the tab, leaving the button stuck on "Waiting for your browser".
/// So accept is polled with a deadline,
/// as google_auth::wait_for_code does.
fn wait_for_callback_within(listener: TcpListener, limit: Duration) -> Result<(String, String, String), String> {
    listener
        .set_nonblocking(true)
        .map_err(|e| format!("could not configure the local listener: {e}"))?;
    let deadline = std::time::Instant::now() + limit;
    let (mut stream, peer, line) = loop {
        if std::time::Instant::now() > deadline {
            println!("[signin] no reply from the browser within {}s", limit.as_secs());
            return Err(SIGN_IN_UNFINISHED.into());
        }
        let (stream, peer) = match listener.accept() {
            Ok(x) => x,
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(150));
                continue;
            }
            Err(e) => {
                println!("[signin] accept failed: {e}");
                return Err(SIGN_IN_UNFINISHED.into());
            }
        };
        let _ = stream.set_nonblocking(false);
        // A connected-but-silent client would otherwise hold this thread;
        // the browser sends its request line immediately.
        let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
        let mut line = String::new();
        if peer.ip().is_loopback() {
            let Ok(reader) = stream.try_clone() else { continue };
            if BufReader::new(reader).read_line(&mut line).is_err() {
                continue;
            }
            // A browser may ask for /favicon.ico first; only /cb counts.
            let path = line.split_whitespace().nth(1).unwrap_or_default();
            if !path.starts_with("/cb") {
                let mut stream = stream;
                let _ = stream.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                continue;
            }
        }
        break (stream, peer, line);
    };

    // Belt and braces: the socket is already bound to loopback, so a
    // non-loopback peer should be impossible. If it ever is, that is not
    // a request we want to read a token out of.
    if !peer.ip().is_loopback() {
        let _ = stream.write_all(done_page(false, "<h1>Refused.</h1>").as_bytes());
        return Err("the sign-in reply came from somewhere other than this machine".into());
    }

    // "GET /cb?token=..&email=..&name=.. HTTP/1.1"
    let target = line.split_whitespace().nth(1).unwrap_or_default().to_string();
    let query = target.split_once('?').map(|(_, q)| q).unwrap_or_default();

    let mut token = String::new();
    let mut email = String::new();
    // The account's given name, from Google's profile scope. Onboarding
    // stopped asking for a name on 2026-09-27; this is where it comes
    // from now. Absent on older proxies, and then simply empty.
    let mut name = String::new();
    // The server sends `error=` back here when the person cancels at Google.
    let mut error = String::new();
    for pair in query.split('&') {
        let Some((k, v)) = pair.split_once('=') else { continue };
        let decoded = percent_decode(v);
        match k {
            "token" => token = decoded,
            "email" => email = decoded,
            "name" => name = decoded,
            "error" => error = decoded,
            _ => {}
        }
    }

    if token.is_empty() && !error.is_empty() {
        println!("[signin] the browser came back with error={error}");
        let _ = stream.write_all(
            done_page(false, "<h1>Sign-in didn't finish.</h1><p>You can close this tab and try again from Jelly.</p>").as_bytes(),
        );
        let _ = stream.flush();
        return Err(SIGN_IN_UNFINISHED.into());
    }

    let ok = !token.is_empty();
    let _ = stream.write_all(
        done_page(ok, "<h1>Something went wrong.</h1><p>Try signing in again from Jelly.</p>").as_bytes(),
    );
    let _ = stream.flush();

    if ok {
        Ok((token, email, name))
    } else {
        println!("[signin] the browser came back without a token");
        Err(SIGN_IN_UNFINISHED.into())
    }
}

/// Minimal percent-decoding. Only `%XX` and `+`; the two values here are a
/// JWT and an email address, both of which survive that.
fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'%' if i + 2 < bytes.len() => {
                match u8::from_str_radix(&s[i + 1..i + 3], 16) {
                    Ok(b) => {
                        out.push(b);
                        i += 3;
                    }
                    Err(_) => {
                        out.push(bytes[i]);
                        i += 1;
                    }
                }
            }
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Trade a still-valid token for a fresh 30 days.
///
/// Called once at startup. Without it a working install goes dark a month
/// after sign-in: the token expires, every model call 401s, and nothing
/// tells the reader why. Anyone who opens Jelly monthly never signs in
/// again; anyone who leaves it closed longer signs in once more, which is
/// what an expiring session is for.
///
/// Failure is not an error here. A dead session means signed out, and the
/// app keeps working on BYOK if a key is saved.
pub fn refresh_session_blocking(storage: &Storage) {
    let Some(token) = backend::session_token() else { return };
    let url = format!("{}/v1/auth/refresh", proxy_base());

    let outcome = crate::rt::block_on(async move {
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(20))
            .build()
            .ok()?;
        let resp = client.post(&url).bearer_auth(&token).send().await.ok()?;
        if resp.status() == reqwest::StatusCode::UNAUTHORIZED
            || resp.status() == reqwest::StatusCode::FORBIDDEN
        {
            return Some(Err(()));
        }
        let body: serde_json::Value = resp.json().await.ok()?;
        body.get("token")?.as_str().map(|t| Ok(t.to_string()))
    });

    match outcome {
        Some(Ok(fresh)) => {
            storage.set_string_setting(SESSION_TOKEN_SETTING, &fresh);
            backend::set_session_token(Some(fresh));
            println!("[signin] session refreshed");
        }
        Some(Err(())) => {
            // Explicitly rejected: the session is gone, not merely
            // unreachable. Clear it so the UI can say so.
            storage.set_string_setting(SESSION_TOKEN_SETTING, "");
            backend::set_session_token(None);
            println!("[signin] session expired; signed out");
        }
        None => {
            // Network trouble, not a verdict. Keep the token -- signing
            // someone out because their wifi dropped would be worse than
            // letting the next call find out.
            println!("[signin] could not reach the proxy to refresh; keeping the session");
        }
    }
}

#[derive(serde::Serialize)]
pub struct SignInResult {
    pub email: String,
    /// What Jelly will call the reader, as the app now knows it.
    pub name: String,
}

/// Opens the browser, waits for the bounce-back, saves the token.
///
/// Blocking on purpose: it runs on Tauri's command thread pool, not the UI
/// thread, and the frontend is showing a "waiting for your browser" state
/// for exactly as long as this takes.
#[tauri::command]
pub async fn sign_in_with_google(
    app: tauri::AppHandle,
    storage: State<'_, Storage>,
) -> Result<SignInResult, String> {
    let listener = TcpListener::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, 0)))
        .map_err(|e| format!("could not open a local port for sign-in: {e}"))?;
    let port = listener
        .local_addr()
        .map_err(|e| format!("could not read the local port: {e}"))?
        .port();

    let redirect = format!("http://127.0.0.1:{port}/cb");
    let start = format!(
        "{}/auth/start?redirect={}",
        auth_base(),
        urlencoding_encode(&redirect)
    );

    app.opener()
        .open_url(start, None::<&str>)
        .map_err(|e| format!("could not open your browser: {e}"))?;

    let (token, email, given) = tauri::async_runtime::spawn_blocking(move || wait_for_callback(listener))
        .await
        .map_err(|e| format!("sign-in task failed: {e}"))??;

    // An account now, and the account's own folder is used as for any
    // sign-in. What thinks stays theirs: signing in never moves their
    // thinking to our servers (owner, 2026-12-03: "Let them decide what
    // they wish to do").

    // An AI choice put aside by "Bring it back here" is theirs again
    // (carry_on.rs), as what thinks always stays theirs.
    crate::carry_on::signed_in();

    // Each account has its own data folder (accounts.rs, 2026-11-10). A
    // different account than the folder's owner gets its own: the session
    // is left for that folder and the app restarts into it.
    if crate::accounts::place(&email) == crate::accounts::Switch::Restart {
        crate::accounts::leave_handoff(&token, &email, &given);
        println!("[accounts] switching to {}'s own data folder", email.trim().to_lowercase());
        app.restart();
    }

    storage.set_string_setting(SESSION_TOKEN_SETTING, &token);
    storage.set_string_setting(SESSION_EMAIL_SETTING, &email);
    backend::set_session_token(Some(token));
    // Embedding jobs that waited for a way to embed run now.
    storage.hold_jobs_of_kind(crate::jobs::KIND_EMBED_EVENT, &[], crate::jobs::now_ms());

    // A name the reader typed themselves wins; the account's given name
    // only fills an empty slot. Signing in again never renames anyone.
    if !given.trim().is_empty() && storage.get_string_setting("user_name", "").trim().is_empty() {
        crate::notch::set_user_name(&storage, &given);
    }
    let name = crate::notch::user_first_name(&storage);

    // The trouble banner holds the last failure until something succeeds,
    // so "you are signed out" outlived signing in: the Account card said
    // signed in and the sidebar said the opposite, and only the next
    // background job -- minutes away -- would have reconciled them.
    // Signing in IS the fix for that message, so it clears here.
    crate::usage::note_reasoning_success();
    // The admin's switches can differ per person (a tester gets a screen
    // before everyone else), so ask again now that the app knows who it is.
    tauri::async_runtime::spawn(crate::features::refresh(app.clone()));

    Ok(SignInResult { email, name })
}

/// One metered resource, as the reader sees it. `allowed` is `None` when
/// the plan does not bound it -- not 0, which a progress bar would render
/// as "none left" on the one plan that has no limit at all.
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug)]
pub struct MeterStatus {
    pub allowed_minutes: Option<i64>,
    pub used_minutes: i64,
    pub remaining_minutes: Option<i64>,
}

/// What this reader's month looks like: their plan, and what is left of
/// the two things that are actually metered.
///
/// Only their OWN plan. The panel that compares plans belongs to whoever
/// prices them; a reader wants to know where they stand, and showing them
/// the tiers they are not on turns a status line into an upsell.
/// A meter counted rather than timed. Same three fields as `MeterStatus`
/// so one component can draw either, named for what it is rather than
/// converted into a unit it does not have.
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug)]
pub struct CountStatus {
    pub allowed: Option<i64>,
    pub used: i64,
    pub remaining: Option<i64>,
}

/// What is left of the one-off welcome grant. Spent before the monthly
/// allowance, and not a trial: it does not expire, it runs out.
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug)]
pub struct WelcomeGrant {
    pub voice_minutes: i64,
    pub meeting_minutes: i64,
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Debug)]
pub struct PlanStatus {
    pub plan: String,
    #[serde(default)]
    pub price_usd: f64,
    pub in_free_period: bool,
    pub free_until: String,
    pub voice: MeterStatus,
    pub meetings: MeterStatus,
    pub reasoning: CountStatus,
    /// Per-feature meters (2026-10-14): dictated minutes, Ask Jelly
    /// answers, agent tasks. Missing from a proxy older than them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dictation: Option<MeterStatus>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answers: Option<CountStatus>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agents: Option<CountStatus>,
    /// Agents come with Plus and Pro only. Absent from
    /// a proxy older than that, which the app reads as included.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agents_included: Option<bool>,
    /// Routines on this plan: how many are set, how many may be, and how
    /// often one may run at most. Absent from a proxy older than the limit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub routines: Option<RoutinesStatus>,
    /// Talking with Jelly and the live meeting assistant (2026-10-17: Plus
    /// and Pro, trials, and Basic accounts older than the new Basic).
    /// Absent from an older proxy, which means included.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub voice_included: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub live_assist_included: Option<bool>,
    pub welcome: WelcomeGrant,
    /// The account's own plan, which `plan` returns to when an invite's
    /// free Premium ends. Absent from a proxy older than invite-only.
    #[serde(default)]
    pub base_plan: Option<String>,
    /// Free Premium from an invite, while it lasts.
    #[serde(default)]
    pub premium: Option<PremiumStatus>,
    /// Whether this account is in, while invite-only is on.
    #[serde(default)]
    pub access: Option<AccessStatus>,
    /// Card payments: whether the plan comes from Stripe and how it
    /// stands. Absent from a proxy older than billing (2026-10-11).
    #[serde(default)]
    pub billing: Option<BillingStatus>,
    /// The credit plan: allowed, used, left,
    /// by what used them, the top-up and the renewal day. Passed to the
    /// window as the relay sent it; absent from a relay older than it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub credits: Option<serde_json::Value>,
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Debug)]
pub struct RoutinesStatus {
    pub active: i64,
    pub allowed: i64,
    pub min_hours: f64,
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Debug)]
pub struct BillingStatus {
    pub source: Option<String>,
    pub status: Option<String>,
    pub cycle: Option<String>,
    pub cancel_at: Option<String>,
    pub renews_at: Option<String>,
    /// True once a Stripe customer exists, so "Manage billing" has
    /// somewhere to go.
    #[serde(default)]
    pub manage: bool,
    /// The card behind the subscription: brand and last four, nothing more.
    #[serde(default)]
    pub payment: Option<PaymentCard>,
    /// The free week (2026-11-10): still open to this account, and while
    /// one runs, the day of the first payment. Dropped here before, which
    /// is why the app showed no trial.
    #[serde(default)]
    pub trial_available: Option<bool>,
    #[serde(default)]
    pub trial_end: Option<String>,
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Debug)]
pub struct PaymentCard {
    pub brand: String,
    pub last4: String,
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Debug)]
pub struct PremiumStatus {
    pub plan: String,
    pub until: String,
    pub days_left: i64,
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Debug)]
pub struct AccessStatus {
    pub invite_only: bool,
    pub granted: bool,
    #[serde(default)]
    pub premium_days: i64,
    #[serde(default)]
    pub invites_per_member: i64,
}

/// What redeeming a code gave: Premium until when, and how many codes of
/// their own are on the way by email.
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug)]
pub struct Redeemed {
    pub already: bool,
    pub premium: Option<PremiumStatus>,
    pub invites: i64,
}

/// Why a code was refused, in the proxy's words, plus its code
/// ("invite_used", "invite_unknown", ...) for the page to act on.
#[derive(serde::Serialize, Clone, Debug)]
pub struct InviteError {
    pub message: String,
    pub code: Option<String>,
}

impl InviteError {
    fn plain(message: &str) -> Self {
        Self { message: message.to_string(), code: None }
    }
}

/// One of the codes this reader can hand on.
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug)]
pub struct MyInvite {
    pub code: String,
    pub used: bool,
    pub used_at: Option<String>,
    pub invalidated: bool,
}

/// Spends an invite code on this account. Off the main thread, like
/// `plan_status`, for the same reason.
#[tauri::command]
pub async fn redeem_invite(code: String) -> Result<Redeemed, InviteError> {
    tauri::async_runtime::spawn_blocking(move || redeem_invite_blocking(code))
        .await
        .map_err(|_| InviteError::plain("Something went wrong. Try again."))?
}

fn redeem_invite_blocking(code: String) -> Result<Redeemed, InviteError> {
    let token = backend::session_token().ok_or_else(|| InviteError::plain("Sign in first, then enter your code."))?;
    let url = format!("{}/v1/invite/redeem", proxy_base());
    crate::rt::block_on(async move {
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(20))
            .build()
            .map_err(|_| InviteError::plain("Something went wrong. Try again."))?;
        let resp = client
            .post(&url)
            .bearer_auth(&token)
            .json(&serde_json::json!({ "code": code }))
            .send()
            .await
            .map_err(|_| InviteError::plain("Smart Jelly couldn't reach the internet. Check your connection and try again."))?;
        let ok = resp.status().is_success();
        let body: serde_json::Value = resp.json().await.unwrap_or_default();
        if ok {
            return serde_json::from_value(body).map_err(|_| InviteError::plain("Something went wrong. Try again."));
        }
        Err(InviteError {
            message: body["error"].as_str().unwrap_or("That code didn't work. Try again.").to_string(),
            code: body["code"].as_str().map(str::to_string),
        })
    })
}

/// The codes this reader can share. Empty for anyone who got in without
/// a code: only a redeemed code comes with codes of its own.
#[tauri::command]
pub async fn my_invites() -> Vec<MyInvite> {
    tauri::async_runtime::spawn_blocking(|| {
        let token = backend::session_token()?;
        let url = format!("{}/v1/invite/mine", proxy_base());
        crate::rt::block_on(async move {
            let client = reqwest::Client::builder().timeout(Duration::from_secs(12)).build().ok()?;
            let resp = client.get(&url).bearer_auth(&token).send().await.ok()?;
            if !resp.status().is_success() {
                return None;
            }
            #[derive(serde::Deserialize)]
            struct Mine {
                codes: Vec<MyInvite>,
            }
            resp.json::<Mine>().await.ok().map(|m| m.codes)
        })
    })
    .await
    .ok()
    .flatten()
    .unwrap_or_default()
}

/// Asks the proxy where this reader stands this month.
///
/// `None` rather than an error on every failure path -- not signed in, no
/// network, a proxy that has not been deployed with `/v1/me` yet. A plan
/// line that cannot be drawn should simply not be drawn; there is nothing
/// a reader can do about it, and an error where a number belongs reads as
/// something being broken.
/// **`async`, and the work is on a blocking thread.** A synchronous Tauri
/// command runs on the MAIN thread, so the HTTP call below froze the whole
/// window for its duration -- and on 2026-09-25 froze it indefinitely: the
/// app start called this before `get_first_run_complete`, the main thread
/// never came back, and the shell never rendered. A blank window for
/// twelve minutes, from one round trip that should have cost 200 ms.
///
/// The same rule `help_with_task`, `play_briefing` and
/// `test_morning_briefing` already follow, for the same reason. Anything
/// here that touches the network or a model belongs off the main thread.
#[tauri::command]
pub async fn plan_status() -> Option<PlanStatus> {
    tauri::async_runtime::spawn_blocking(plan_status_blocking).await.ok().flatten()
}

/// The plan now, from code that already runs off the main thread (dream.rs).
pub fn plan_status_now() -> Option<PlanStatus> {
    plan_status_blocking()
}

fn plan_status_blocking() -> Option<PlanStatus> {
    let token = backend::session_token()?;
    let url = format!("{}/v1/me", proxy_base());
    crate::rt::block_on(async move {
        let client = reqwest::Client::builder().timeout(Duration::from_secs(12)).build().ok()?;
        let resp = client.get(&url).bearer_auth(&token).send().await.ok()?;
        if !resp.status().is_success() {
            return None;
        }
        let plan = resp.json::<PlanStatus>().await.ok()?;
        remember_plan_features(&plan);
        Some(plan)
    })
}

static VOICE_INCLUDED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);
static LIVE_ASSIST_INCLUDED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);

/// What the plan last said about talking with Jelly and the live meeting
/// assistant, so Talk and the helper can explain before trying. Included
/// until a plan says otherwise: the relay refuses anyway, and a stale
/// "yes" costs one refusal where a stale "no" would lock out a payer.
fn remember_plan_features(plan: &PlanStatus) {
    use std::sync::atomic::Ordering;
    VOICE_INCLUDED.store(plan.voice_included.unwrap_or(true), Ordering::Relaxed);
    LIVE_ASSIST_INCLUDED.store(plan.live_assist_included.unwrap_or(true), Ordering::Relaxed);
}

pub fn voice_included() -> bool {
    VOICE_INCLUDED.load(std::sync::atomic::Ordering::Relaxed)
}

pub fn live_assist_included() -> bool {
    LIVE_ASSIST_INCLUDED.load(std::sync::atomic::Ordering::Relaxed)
}

/// The plan has no `feature` ("voice", "live_assist"): the main window
/// explains and the notch says it in a line.
pub fn tell_not_included(app: &tauri::AppHandle, feature: &str, show_window: bool) {
    use tauri::Emitter;
    if show_window {
        crate::dock::show_main(app);
    }
    let _ = app.emit("plan-feature", serde_json::json!({ "feature": feature }));
}

/// A link into Stripe for this reader: `checkout` for a paid plan (with
/// the plan and cycle), or `portal` to manage what they already pay for.
/// The app opens it in the browser; nothing about the card ever comes
/// through here. The proxy's own words come back on a refusal ("Card
/// payments are not open yet"), so the Billing tab can show them.
///
/// Off the main thread, like `plan_status` and for the same reason.
#[tauri::command]
pub async fn billing_link(kind: String, plan: Option<String>, cycle: Option<String>, trial: Option<bool>) -> Result<String, String> {
    // topup: 10,000 more credits this month.
    if kind != "checkout" && kind != "portal" && kind != "topup" {
        return Err("unknown link".into());
    }
    tauri::async_runtime::spawn_blocking(move || {
        let token = backend::session_token().ok_or(crate::own_ai::or_account("Sign in first."))?;
        let url = format!("{}/v1/billing/{kind}", proxy_base());
        // trial: the free week with a card.
        let body = serde_json::json!({ "plan": plan, "cycle": cycle, "trial": trial.unwrap_or(false) });
        crate::rt::block_on(async move {
            let client = reqwest::Client::builder().timeout(Duration::from_secs(20)).build().map_err(|e| e.to_string())?;
            let resp = client.post(&url).bearer_auth(&token).json(&body).send().await.map_err(|_| "Could not reach Smart Jelly. Check your connection.".to_string())?;
            let status = resp.status();
            // A relay older than top-ups has no such page.
            if kind == "topup" && status.as_u16() == 404 {
                return Err(TOPUP_NOT_YET.to_string());
            }
            let value: serde_json::Value = resp.json().await.unwrap_or_default();
            if !status.is_success() {
                return Err(value.get("error").and_then(|e| e.as_str()).unwrap_or("Stripe did not answer. Try again in a moment.").to_string());
            }
            value.get("url").and_then(|u| u.as_str()).map(str::to_string).ok_or_else(|| "No link came back.".to_string())
        })
    })
    .await
    .map_err(|e| e.to_string())?
}

/// What a person reads when the relay cannot sell a top-up yet.
const TOPUP_NOT_YET: &str = "Adding credits is not available yet. Try again later.";

/// Changes the subscription they already pay for (`change`: another plan
/// or cycle, charged pro rata today) or keeps one that was cancelled
/// (`resume`). No browser: Stripe answers the proxy, the proxy writes the
/// plan, and the app re-reads it. Errors come back in the proxy's words.
#[tauri::command]
pub async fn billing_change(kind: String, plan: Option<String>, cycle: Option<String>) -> Result<(), String> {
    if kind != "change" && kind != "resume" {
        return Err("unknown change".into());
    }
    tauri::async_runtime::spawn_blocking(move || {
        let token = backend::session_token().ok_or(crate::own_ai::or_account("Sign in first."))?;
        let url = format!("{}/v1/billing/{kind}", proxy_base());
        let body = serde_json::json!({ "plan": plan, "cycle": cycle });
        crate::rt::block_on(async move {
            let client = reqwest::Client::builder().timeout(Duration::from_secs(30)).build().map_err(|e| e.to_string())?;
            let resp = client.post(&url).bearer_auth(&token).json(&body).send().await.map_err(|_| "Could not reach Smart Jelly. Check your connection.".to_string())?;
            let status = resp.status();
            let value: serde_json::Value = resp.json().await.unwrap_or_default();
            if !status.is_success() {
                return Err(value.get("error").and_then(|e| e.as_str()).unwrap_or("Stripe did not answer. Try again in a moment.").to_string());
            }
            Ok(())
        })
    })
    .await
    .map_err(|e| e.to_string())?
}

/// The paid plans' prices, or only that they are hidden (admin panel).
/// Public, so it works signed out; `None` offline. The app holds no price
/// of its own: while hidden there is no number anywhere in it to find.
#[tauri::command]
pub async fn plan_prices() -> Option<serde_json::Value> {
    // No account, by choice: no plans are shown, so no prices are asked for.
    if crate::own_ai::server_off() {
        return None;
    }
    tauri::async_runtime::spawn_blocking(|| {
        let url = format!("{}/v1/pricing", proxy_base());
        crate::rt::block_on(async move {
            let client = reqwest::Client::builder().timeout(Duration::from_secs(10)).build().ok()?;
            let resp = client.get(&url).send().await.ok()?;
            if !resp.status().is_success() {
                return None;
            }
            resp.json::<serde_json::Value>().await.ok()
        })
    })
    .await
    .ok()
    .flatten()
}

/// Who is signed in, if anyone. Never the token -- the frontend has no
/// use for it and every reason not to hold it.
#[tauri::command(async)]
pub fn signed_in_as(storage: State<Storage>) -> Option<String> {
    signed_in_email(&storage)
}

pub fn signed_in_email(storage: &Storage) -> Option<String> {
    let email = storage.get_string_setting(SESSION_EMAIL_SETTING, "");
    if email.is_empty() || !backend::is_hosted() {
        None
    } else {
        Some(email)
    }
}

/// Signing out drops the token and falls back to BYOK, which is why it is
/// safe to offer: it degrades to the old behaviour rather than breaking.
#[tauri::command(async)]
pub fn sign_out(storage: State<Storage>) {
    // An account's own folder never stays open with nobody signed in: the
    // no-account mode holds only in its own folder.
    if crate::accounts::active() != crate::accounts::LOCAL {
        crate::own_ai::turn_off();
    }
    storage.set_string_setting(SESSION_TOKEN_SETTING, "");
    storage.set_string_setting(SESSION_EMAIL_SETTING, "");
    backend::set_session_token(None);
}

fn urlencoding_encode(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                (b as char).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn percent_decoding_survives_a_jwt_and_an_email() {
        assert_eq!(percent_decode("a%40b.com"), "a@b.com");
        assert_eq!(percent_decode("eyJhbGc.eyJ1aWQ.sig-_~"), "eyJhbGc.eyJ1aWQ.sig-_~");
        assert_eq!(percent_decode("one+two"), "one two");
    }

    #[test]
    fn the_redirect_is_encoded_so_the_query_survives_the_round_trip() {
        // An unencoded "http://127.0.0.1:1/cb" would end the redirect
        // parameter at the first ':' and the proxy would reject it.
        let got = urlencoding_encode("http://127.0.0.1:49152/cb");
        assert!(!got.contains(':'), "{got}");
        assert!(!got.contains('/'), "{got}");
        assert_eq!(percent_decode(&got), "http://127.0.0.1:49152/cb");
    }

    const OLD_ME: &str = r#"{"plan":"basic","price_usd":0,"free_until":"2026-01-01T00:00:00Z","in_free_period":false,
        "voice":{"allowed_minutes":20,"used_minutes":0,"remaining_minutes":20},
        "meetings":{"allowed_minutes":120,"used_minutes":0,"remaining_minutes":120},
        "reasoning":{"allowed":3000,"used":0,"remaining":3000},
        "welcome":{"voice_minutes":20,"meeting_minutes":60}}"#;

    #[test]
    fn plan_from_a_proxy_before_invite_only_still_reads() {
        let p: PlanStatus = serde_json::from_str(OLD_ME).unwrap();
        assert!(p.access.is_none() && p.premium.is_none() && p.base_plan.is_none());
    }

    #[test]
    fn plan_carries_the_invite_week_and_access() {
        let mut v: serde_json::Value = serde_json::from_str(OLD_ME).unwrap();
        v["plan"] = "pro".into();
        v["base_plan"] = "basic".into();
        v["premium"] = serde_json::json!({ "plan": "pro", "source": "invite", "until": "2026-10-08T00:00:00Z", "days_left": 7 });
        v["access"] = serde_json::json!({ "invite_only": true, "granted": false, "premium_days": 7, "invites_per_member": 10 });
        let p: PlanStatus = serde_json::from_value(v).unwrap();
        assert_eq!(p.premium.unwrap().days_left, 7);
        let a = p.access.unwrap();
        assert!(a.invite_only && !a.granted);
        assert_eq!(a.invites_per_member, 10);
    }

    fn loopback() -> (TcpListener, u16) {
        let l = TcpListener::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, 0))).unwrap();
        let port = l.local_addr().unwrap().port();
        (l, port)
    }

    fn send(port: u16, request_line: &str) -> std::thread::JoinHandle<String> {
        let line = request_line.to_string();
        std::thread::spawn(move || {
            use std::io::Read;
            let mut s = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
            s.write_all(format!("{line}\r\nHost: x\r\n\r\n").as_bytes()).unwrap();
            let mut out = String::new();
            let _ = s.read_to_string(&mut out);
            out
        })
    }

    #[test]
    fn sign_in_wait_gives_up_with_a_plain_line() {
        let (l, _) = loopback();
        let err = wait_for_callback_within(l, Duration::from_millis(300)).unwrap_err();
        assert_eq!(err, SIGN_IN_UNFINISHED);
    }

    #[test]
    fn sign_in_cancelled_at_google_returns_at_once() {
        let (l, port) = loopback();
        // The favicon first, then the cancel, one after the other.
        let browser = std::thread::spawn(move || {
            let favicon = send(port, "GET /favicon.ico HTTP/1.1").join().unwrap();
            let page = send(port, "GET /cb?error=access_denied HTTP/1.1").join().unwrap();
            (favicon, page)
        });
        let err = wait_for_callback_within(l, Duration::from_secs(10)).unwrap_err();
        assert_eq!(err, SIGN_IN_UNFINISHED);
        let (favicon, page) = browser.join().unwrap();
        assert!(favicon.starts_with("HTTP/1.1 404"), "{favicon}");
        assert!(page.contains("Sign-in didn't finish."), "{page}");
    }

    #[test]
    fn sign_in_callback_with_token_still_signs_in() {
        let (l, port) = loopback();
        let page = send(port, "GET /cb?token=abc&email=a%40b.co&name=Sam HTTP/1.1");
        let got = wait_for_callback_within(l, Duration::from_secs(10)).unwrap();
        assert_eq!(got, ("abc".to_string(), "a@b.co".to_string(), "Sam".to_string()));
        assert!(page.join().unwrap().starts_with("HTTP/1.1 303"));
    }
}
