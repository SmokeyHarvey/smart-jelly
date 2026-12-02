//! Jelly on iMessage, the Mac's half. Day 1: the data key, the link, the Settings card. Day 2:
//! the socket to the line (`ask` answered by Ask Jelly), the sealed sync
//! of the profile and five small tables every fifteen minutes, and the
//! thread mirrored down.
//!
//! The DATA KEY is born here, 32 random bytes kept in the Keychain. Every
//! row the line stores in the cloud is sealed with it (the Worker's
//! `line_crypto.ts`). The Worker only ever sees it WRAPPED: sealed to the
//! Worker's X25519 wrap key, whose public half is compiled in below, one
//! per environment, so a staging build cannot hand its key to production
//! or the other way round. The Worker opens the wrapped copy in memory for
//! a request and never writes it; Unlink removes it from the Worker and
//! from this Keychain.
//!
//! Wrap format (keep `line_crypto.ts` the same):
//!
//!     base64( 0x01 | ephemeral public (32) | nonce (12) | AES-256-GCM(data key) )
//!
//! key = HKDF-SHA256(ikm = X25519(ephemeral, wrap), salt = ephemeral public
//! | wrap public, info = "jelly-line-wrap-v1").

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};

use aes_gcm::aead::{Aead, KeyInit};
use aes_gcm::{Aes256Gcm, Key, Nonce};
use base64::engine::general_purpose::STANDARD as B64;
use base64::Engine;
use futures::{SinkExt, StreamExt};
use hkdf::Hkdf;
use rand::RngCore;
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use tauri::{AppHandle, Emitter, Manager};
use tokio_tungstenite::tungstenite::Message;
use x25519_dalek::{EphemeralSecret, PublicKey};

use crate::storage::Storage;

/// The Worker's wrap public keys, base64, from `scripts/line-keypair.mjs`
/// in jellysync-proxy. Each environment gets its own pair; the private
/// half is that Worker's `LINE_WRAP_PRIVATE`. Empty means "not set up for
/// this build": the card says so, and nothing is ever sealed to a
/// placeholder.
///
/// Staging's pair was made on 2026-10-12. Its private half is kept out
/// of the source and set as the staging Worker's secret.
const WRAP_PUBLIC_STAGING: &str = "x9wLZQ+1voOe32Kf5HCD/5csJC+5S9YBmV9bp8iGbmU=";
/// Production's pair was made on 2026-10-20 (agents never ran in a
/// release before it: "+" failed with "not set up for this build"). Its
/// private half is kept out of the source and set as the production
/// Worker's secret.
const WRAP_PUBLIC_PRODUCTION: &str = "vNnPFm2vgrEzXlIyinY+3NDtjCEjNIUaelysqBiMIjQ=";

const WRAP_INFO: &[u8] = b"jelly-line-wrap-v1";
const VERSION: u8 = 1;

/// Where the data key lives in the Keychain (`keychain.rs` service).
pub const DATA_KEY_ACCOUNT: &str = "line-data-key";

/// What the card shows: the Worker's answer plus whether there is a
/// session at all.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct LineStatus {
    pub signed_in: bool,
    pub configured: bool,
    pub carrier: bool,
    pub number: String,
    pub state: String,
    pub code: Option<String>,
    pub phone_masked: Option<String>,
    pub linked_at: Option<String>,
    pub messages: i64,
    /// The Worker's view: is this Mac's socket open at the line.
    pub mac_online: bool,
    /// The cloud copy: when it was last written and which tables are there.
    pub synced_at: Option<String>,
    pub synced: Vec<String>,
    /// The sites the reader signed in to once.
    pub logins: Vec<Login>,
    /// The task running now, as the line reports it.
    pub task: Option<serde_json::Value>,
    /// The agent's own address.
    pub agent_email: Option<String>,
    /// The card Jelly may pay with: brand, last four, caps (minor units).
    pub cards: Vec<Card>,
    /// This Mac's side: the switch, what the last sync counted, when.
    pub cloud_on: bool,
    pub counts: SyncCounts,
    pub last_sync_ms: Option<i64>,
    pub socket_open: bool,
}

impl LineStatus {
    fn signed_out() -> Self {
        LineStatus {
            signed_in: false, configured: false, carrier: false, number: String::new(), state: "none".into(), code: None, phone_masked: None, linked_at: None,
            messages: 0, mac_online: false, synced_at: None, synced: Vec::new(), logins: Vec::new(), task: None, agent_email: None, cards: Vec::new(), cloud_on: false, counts: SyncCounts::default(), last_sync_ms: None, socket_open: false,
        }
    }

    fn with_local(mut self, storage: &Storage) -> Self {
        self.cloud_on = cloud_on(storage);
        self.counts = serde_json::from_str(&storage.get_string_setting(COUNTS_KEY, "{}")).unwrap_or_default();
        let at = storage.get_string_setting(SYNCED_AT_KEY, "").parse::<i64>().ok();
        self.last_sync_ms = at.filter(|a| *a > 0);
        self.socket_open = SOCKET_OPEN.load(Ordering::Relaxed);
        self
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Card {
    pub id: String,
    pub brand: String,
    pub last4: String,
    pub cap_purchase: i64,
    pub cap_month: i64,
    pub currency: String,
    pub added_at: String,
}

/// A task the line ran, with its receipt opened on this Mac.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct TaskRow {
    pub id: String,
    pub state: String,
    pub title: String,
    pub site: Option<String>,
    pub step: i64,
    pub steps: Vec<serde_json::Value>,
    pub started_at: String,
    pub ended_at: Option<String>,
    pub outcome: Option<String>,
    pub pages: i64,
    pub receipt: Option<Receipt>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Receipt {
    pub amount_minor: i64,
    pub currency: String,
    pub at: String,
    pub merchant: String,
    pub summary: String,
    pub order_id: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Login {
    pub site: String,
    pub signed_in_at: String,
    pub last_used_at: Option<String>,
}

/// What the last sync put in the cloud, for "What is in the cloud right now".
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct SyncCounts {
    pub profile: bool,
    pub people: usize,
    pub loops: usize,
    pub meetings: usize,
    pub notes: usize,
    pub procedures: usize,
    /// The phone's tasks, for when this Mac is off (cloud_copy.rs).
    #[serde(default)]
    pub phone_tasks: usize,
    /// What they are working on, in the context part.
    #[serde(default)]
    pub workstreams: usize,
    /// Skills, each its own record (cloud_copy.rs).
    #[serde(default)]
    pub skills: usize,
}

/// Settings keys. The switch is on by default only once a phone is
/// linked; off keeps the
/// cloud empty, and the line answers only while this Mac is awake.
pub(crate) const CLOUD_KEY: &str = "line_cloud";
pub(crate) const COUNTS_KEY: &str = "line_cloud_counts";
pub(crate) const SYNCED_AT_KEY: &str = "line_synced_at";
/// The thread, mirrored down: the last `THREAD_KEEP` messages as JSON.
const THREAD_KEY: &str = "line_thread";
/// The last task frame from the line, for Open Loops (day 4 draws it).
const TASK_KEY: &str = "line_task";
const THREAD_KEEP: usize = 300;
/// What an agent's memory look-up carries of how they work, skills and
/// ongoing work, before the search's own matches.
const RECALL_PICK_CAP: usize = 1_800;
/// How often the tables go up while the app is awake.
const SYNC_EVERY_MS: i64 = 15 * 60_000;
/// How much of each part goes up; never the raw captures or episodes.
/// Raised for cloud work (agents' tasks and Dream need the memory from
/// the Mac): about you 24,000 characters; people 40,000 (500 people);
/// tasks 30,000 (200 open); context 60,000 in all: how you work 16,000,
/// meetings and calls 20,000 and notes 12,000 (60 days, 90 at most), what
/// they are working on 8,000 (40).
const TABLE_MAX_CHARS: usize = 24_000;
const PEOPLE_MAX_CHARS: usize = 40_000;
const TASKS_MAX_CHARS: usize = 30_000;
const CONTEXT_MAX_CHARS: usize = 60_000;
const HOW_MAX_CHARS: usize = 16_000;
const MEETINGS_MAX_CHARS: usize = 20_000;
const NOTES_MAX_CHARS: usize = 12_000;
const WORKING_MAX_CHARS: usize = 8_000;
const PEOPLE_MAX: usize = 500;
const LOOPS_MAX: usize = 200;
const NOTES_SINCE_MS: i64 = 60 * 86_400_000;
const NOTES_MAX: usize = 90;
const WORKSTREAMS_MAX: usize = 40;

pub fn cloud_on(storage: &Storage) -> bool {
    storage.get_bool_setting(CLOUD_KEY, true)
}

static SOCKET_OPEN: AtomicBool = AtomicBool::new(false);
static SOCKET_RUNNING: AtomicBool = AtomicBool::new(false);
/// The connector exits on the next reconnect when this is set (unlink).
static SOCKET_STOP: AtomicBool = AtomicBool::new(false);
static SYNCING: AtomicBool = AtomicBool::new(false);

/// Whether this Mac's socket to the line is kept (cloud_copy.rs: the copy's
/// gate while the new plans are off is as before, the line's).
pub(crate) fn socket_running() -> bool {
    SOCKET_RUNNING.load(Ordering::Relaxed)
}

fn outbox() -> &'static Mutex<Option<tokio::sync::mpsc::UnboundedSender<String>>> {
    static O: OnceLock<Mutex<Option<tokio::sync::mpsc::UnboundedSender<String>>>> = OnceLock::new();
    O.get_or_init(|| Mutex::new(None))
}

/// The wrap public key for this build, or none when it has not been set.
pub fn wrap_public() -> Option<[u8; 32]> {
    let b64 = match crate::storage::build_env() {
        Some("staging") => WRAP_PUBLIC_STAGING,
        _ => WRAP_PUBLIC_PRODUCTION,
    };
    decode_public(b64)
}

fn decode_public(b64: &str) -> Option<[u8; 32]> {
    let bytes = B64.decode(b64.trim()).ok()?;
    <[u8; 32]>::try_from(bytes.as_slice()).ok()
}

/// The data key: read from the Keychain, or made now and kept. Only
/// "not there" leads to a new key; a key that is there but unreadable is
/// an error, never silently replaced (the same rule as the database key).
pub fn data_key() -> Result<[u8; 32], String> {
    if let Some(stored) = crate::keychain::get_item(DATA_KEY_ACCOUNT) {
        let bytes = B64.decode(stored.as_bytes()).map_err(|_| "the line's data key in the Keychain is not valid; remove 'line-data-key' from Keychain Access to start again".to_string())?;
        return <[u8; 32]>::try_from(bytes.as_slice()).map_err(|_| "the line's data key in the Keychain has the wrong length".to_string());
    }
    let mut key = [0u8; 32];
    rand::rngs::OsRng.fill_bytes(&mut key);
    crate::keychain::set_item(DATA_KEY_ACCOUNT, &B64.encode(key))?;
    // Read it back: a successful call is not proof the write landed.
    match crate::keychain::get_item(DATA_KEY_ACCOUNT) {
        Some(back) if back == B64.encode(key) => Ok(key),
        _ => Err("the line's data key was not saved to the Keychain".into()),
    }
}

/// Seals `data_key` to `wrap_public`: what `POST /v1/line/link` carries.
pub fn wrap(data_key: &[u8; 32], wrap_public: &[u8; 32]) -> String {
    let eph = EphemeralSecret::random_from_rng(rand::rngs::OsRng);
    let eph_public = PublicKey::from(&eph);
    let shared = eph.diffie_hellman(&PublicKey::from(*wrap_public));
    let mut salt = [0u8; 64];
    salt[..32].copy_from_slice(eph_public.as_bytes());
    salt[32..].copy_from_slice(wrap_public);
    let mut okm = [0u8; 32];
    Hkdf::<Sha256>::new(Some(&salt), shared.as_bytes()).expand(WRAP_INFO, &mut okm).expect("32 bytes is a valid HKDF length");
    let mut nonce = [0u8; 12];
    rand::rngs::OsRng.fill_bytes(&mut nonce);
    let ct = Aes256Gcm::new(Key::<Aes256Gcm>::from_slice(&okm))
        .encrypt(Nonce::from_slice(&nonce), data_key.as_slice())
        .expect("AES-GCM over 32 bytes cannot fail");
    let mut out = Vec::with_capacity(1 + 32 + 12 + ct.len());
    out.push(VERSION);
    out.extend_from_slice(eph_public.as_bytes());
    out.extend_from_slice(&nonce);
    out.extend_from_slice(&ct);
    B64.encode(out)
}

fn status_url() -> String {
    format!("{}/v1/line/status", crate::backend::proxy_base_public())
}

fn link_url() -> String {
    format!("{}/v1/line/link", crate::backend::proxy_base_public())
}

async fn read_status(res: reqwest::Response) -> Result<LineStatus, String> {
    let status = res.status();
    let body = res.text().await.map_err(|e| e.to_string())?;
    if !status.is_success() {
        let why = serde_json::from_str::<serde_json::Value>(&body)
            .ok()
            .and_then(|v| v.get("error").and_then(|e| e.as_str()).map(str::to_string))
            .unwrap_or_else(|| { println!("[line] server error"); "Something went wrong on our side. Try again in a moment.".to_string() });
        return Err(why);
    }
    #[derive(Deserialize)]
    struct Wire {
        configured: bool,
        carrier: Option<bool>,
        number: String,
        state: String,
        code: Option<String>,
        phone_masked: Option<String>,
        linked_at: Option<String>,
        messages: Option<i64>,
        mac_online: Option<bool>,
        synced_at: Option<String>,
        synced: Option<Vec<String>>,
        logins: Option<Vec<Login>>,
        task: Option<serde_json::Value>,
        agent_email: Option<String>,
        cards: Option<Vec<Card>>,
    }
    let w: Wire = serde_json::from_str(&body).map_err(|e| format!("could not read the server's answer: {e}"))?;
    Ok(LineStatus {
        signed_in: true, configured: w.configured, carrier: w.carrier.unwrap_or(false), number: w.number, state: w.state, code: w.code,
        phone_masked: w.phone_masked, linked_at: w.linked_at, messages: w.messages.unwrap_or(0), mac_online: w.mac_online.unwrap_or(false),
        synced_at: w.synced_at, synced: w.synced.unwrap_or_default(), logins: w.logins.unwrap_or_default(), task: w.task.filter(|t| !t.is_null()), agent_email: w.agent_email, cards: w.cards.unwrap_or_default(),
        cloud_on: false, counts: SyncCounts::default(), last_sync_ms: None, socket_open: false,
    })
}

fn client() -> reqwest::Client {
    reqwest::Client::builder().timeout(std::time::Duration::from_secs(20)).build().unwrap_or_default()
}

/// The card's state. Signed out: nothing to show.
/// Whether this Mac's socket to the line is open now (no network call): the
/// agent chat says when it is not, as agents keep working in the cloud.
#[tauri::command]
pub fn line_socket_open() -> bool {
    SOCKET_OPEN.load(Ordering::Relaxed)
}

#[tauri::command]
pub async fn line_status(app: AppHandle) -> Result<LineStatus, String> {
    let Some(token) = crate::backend::session_token() else {
        return Ok(LineStatus::signed_out());
    };
    let res = client().get(status_url()).bearer_auth(token).send().await.map_err(crate::agents::net_err)?;
    let status = read_status(res).await?;
    // Kept as last seen, for what reads which apps are connected without a
    // trip to the server (app_tools.rs).
    app.state::<Storage>().set_string_setting("line_state_seen", &format!("{}|{}", status.state, status.phone_masked.clone().unwrap_or_default()));
    Ok(status.with_local(&app.state::<Storage>()))
}

/// The "Let Jelly work while my Mac is off" switch. Off: the cloud copy
/// is removed at once (an empty sync) and nothing goes up until it is on.
#[tauri::command]
pub async fn line_set_cloud(app: AppHandle, on: bool) -> Result<LineStatus, String> {
    app.state::<Storage>().set_bool_setting(CLOUD_KEY, on);
    if on {
        sync_now(app.clone()).await?;
    } else {
        clear_cloud(&app).await?;
    }
    line_status(app).await
}

/// "Sync now" on the card.
#[tauri::command]
pub async fn line_sync_now(app: AppHandle) -> Result<LineStatus, String> {
    sync_now(app.clone()).await?;
    line_status(app).await
}

/// "Sign out" on a login Jelly keeps: the Worker forgets the site's context.
#[tauri::command]
pub async fn line_sign_out(app: AppHandle, site: String) -> Result<LineStatus, String> {
    let Some(token) = crate::backend::session_token() else {
        return Ok(LineStatus::signed_out());
    };
    let site = site.trim().to_lowercase();
    if site.is_empty() || !site.chars().all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-') {
        return Err("not a site".into());
    }
    let url = format!("{}/v1/line/login/{site}", crate::backend::proxy_base_public());
    let res = client().delete(url).bearer_auth(token).send().await.map_err(crate::agents::net_err)?;
    if !res.status().is_success() {
        return Err({ println!("[line] server error"); "Something went wrong on our side. Try again in a moment.".to_string() });
    }
    line_status(app).await
}

/// Stop on a running task (Open Loops, and the card).
#[tauri::command]
pub async fn line_stop_task(app: AppHandle) -> Result<LineStatus, String> {
    let Some(token) = crate::backend::session_token() else {
        return Ok(LineStatus::signed_out());
    };
    let url = format!("{}/v1/line/stop", crate::backend::proxy_base_public());
    let res = client().post(url).bearer_auth(token).send().await.map_err(crate::agents::net_err)?;
    if !res.status().is_success() {
        return Err({ println!("[line] server error"); "Something went wrong on our side. Try again in a moment.".to_string() });
    }
    line_status(app).await
}

// ---------------------------------------------------------------------
// The card: checked and sealed here, sent sealed.

/// visa | mastercard | amex | rupay | card, from the first digits.
pub fn card_brand(digits: &str) -> &'static str {
    let two: u32 = digits.get(..2).and_then(|s| s.parse().ok()).unwrap_or(0);
    let four: u32 = digits.get(..4).and_then(|s| s.parse().ok()).unwrap_or(0);
    if digits.starts_with('4') {
        "visa"
    } else if (51..=55).contains(&two) || (2221..=2720).contains(&four) {
        "mastercard"
    } else if two == 34 || two == 37 {
        "amex"
    } else if two == 60 || two == 65 || two == 81 || two == 82 || (508500..=508999).contains(&digits.get(..6).and_then(|s| s.parse::<u32>().ok()).unwrap_or(0)) {
        "rupay"
    } else {
        "card"
    }
}

pub fn luhn_ok(digits: &str) -> bool {
    if digits.len() < 13 || digits.len() > 19 || !digits.chars().all(|c| c.is_ascii_digit()) {
        return false;
    }
    let mut sum = 0u32;
    let mut double = false;
    for c in digits.chars().rev() {
        let mut d = c.to_digit(10).unwrap_or(0);
        if double {
            d *= 2;
            if d > 9 {
                d -= 9;
            }
        }
        sum += d;
        double = !double;
    }
    sum % 10 == 0
}

/// "08/29", "8/2029", "0829" -> "08/29", if it is a month in the future.
pub fn normalise_expiry(raw: &str) -> Option<String> {
    let digits: String = raw.chars().filter(|c| c.is_ascii_digit()).collect();
    let (m, y) = match digits.len() {
        4 => (&digits[..2], &digits[2..]),
        6 => (&digits[..2], &digits[4..]),
        3 => return normalise_expiry(&format!("0{digits}")),
        5 => return normalise_expiry(&format!("0{digits}")),
        _ => return None,
    };
    let month: u32 = m.parse().ok()?;
    let year: u32 = y.parse().ok()?;
    if !(1..=12).contains(&month) {
        return None;
    }
    let now = chrono::Utc::now();
    let (ny, nm) = (now.format("%y").to_string().parse::<u32>().unwrap_or(0), now.format("%m").to_string().parse::<u32>().unwrap_or(0));
    if year < ny || (year == ny && month < nm) || year > ny + 20 {
        return None;
    }
    Some(format!("{month:02}/{year:02}"))
}

/// What "Add a card" sends after the checks: the sealed blob and the plain
/// bits the card in Settings shows. The number never leaves this function
/// in the open.
pub fn prepare_card(key: &[u8; 32], name: &str, number: &str, expiry: &str, cvv: &str, address: &str, cap_purchase_rupees: i64, cap_month_rupees: i64) -> Result<serde_json::Value, String> {
    let digits: String = number.chars().filter(|c| c.is_ascii_digit()).collect();
    if !luhn_ok(&digits) {
        return Err("That card number does not check out; look for a typo.".into());
    }
    let exp = normalise_expiry(expiry).ok_or("The expiry should be a month and year in the future, like 08/29.")?;
    let cvv_digits: String = cvv.chars().filter(|c| c.is_ascii_digit()).collect();
    if cvv_digits.len() < 3 || cvv_digits.len() > 4 {
        return Err("The CVV is the 3 or 4 digits on the back.".into());
    }
    if name.trim().is_empty() {
        return Err("The name on the card is needed.".into());
    }
    if cap_purchase_rupees <= 0 || cap_purchase_rupees > 100_000 {
        return Err("The per-purchase limit should be between ₹1 and ₹1,00,000.".into());
    }
    if cap_month_rupees < cap_purchase_rupees || cap_month_rupees > 1_000_000 {
        return Err("The monthly limit should be at least the per-purchase limit, up to ₹10,00,000.".into());
    }
    let brand = card_brand(&digits);
    let last4 = digits[digits.len() - 4..].to_string();
    let blob = seal(key, &serde_json::json!({ "name": name.trim(), "number": digits, "exp": exp, "cvv": cvv_digits, "address": address.trim() }));
    Ok(serde_json::json!({ "blob": blob, "brand": brand, "last4": last4, "cap_purchase": cap_purchase_rupees * 100, "cap_month": cap_month_rupees * 100, "currency": "INR" }))
}

#[tauri::command]
pub async fn line_add_card(app: AppHandle, name: String, number: String, expiry: String, cvv: String, address: String, cap_purchase: i64, cap_month: i64) -> Result<LineStatus, String> {
    let Some(token) = crate::backend::session_token() else {
        return Err(crate::own_ai::or_account("Sign in first.").into());
    };
    let key = data_key()?;
    let body = prepare_card(&key, &name, &number, &expiry, &cvv, &address, cap_purchase, cap_month)?;
    let url = format!("{}/v1/line/card", crate::backend::proxy_base_public());
    let res = client().post(url).bearer_auth(token).json(&body).send().await.map_err(crate::agents::net_err)?;
    if !res.status().is_success() {
        let status = res.status();
        let text = res.text().await.unwrap_or_default();
        let why = serde_json::from_str::<serde_json::Value>(&text).ok().and_then(|v| v.get("error").and_then(|e| e.as_str()).map(str::to_string)).unwrap_or_else(|| { println!("[line] server error"); "Something went wrong on our side. Try again in a moment.".to_string() });
        return Err(why);
    }
    println!("[line] card added (sealed on this Mac)");
    line_status(app).await
}

#[tauri::command]
pub async fn line_remove_card(app: AppHandle, id: String) -> Result<LineStatus, String> {
    let Some(token) = crate::backend::session_token() else {
        return Err(crate::own_ai::or_account("Sign in first.").into());
    };
    if !id.chars().all(|c| c.is_ascii_hexdigit() || c == '-') {
        return Err("not a card".into());
    }
    let url = format!("{}/v1/line/card/{id}", crate::backend::proxy_base_public());
    let res = client().delete(url).bearer_auth(token).send().await.map_err(crate::agents::net_err)?;
    if !res.status().is_success() {
        return Err({ println!("[line] server error"); "Something went wrong on our side. Try again in a moment.".to_string() });
    }
    line_status(app).await
}

/// Watch: the live view of Jelly's browser, opened in the Mac's browser.
#[tauri::command]
pub async fn line_watch(app: AppHandle) -> Result<(), String> {
    use tauri_plugin_opener::OpenerExt;
    let Some(token) = crate::backend::session_token() else {
        return Err(crate::own_ai::or_account("Sign in first.").into());
    };
    let url = format!("{}/v1/line/watch", crate::backend::proxy_base_public());
    let res = client().get(url).bearer_auth(token).send().await.map_err(crate::agents::net_err)?;
    let v: serde_json::Value = res.json().await.map_err(|e| e.to_string())?;
    let Some(live) = v.get("url").and_then(|u| u.as_str()) else {
        return Err(v.get("error").and_then(|e| e.as_str()).unwrap_or("nothing is running").to_string());
    };
    app.opener().open_url(live, None::<&str>).map_err(|e| format!("could not open your browser: {e}"))
}

/// Recent tasks with receipts opened here, for Done and the Settings card.
#[tauri::command]
pub async fn line_tasks() -> Result<Vec<TaskRow>, String> {
    let Some(token) = crate::backend::session_token() else {
        return Ok(Vec::new());
    };
    let key = data_key().ok();
    let url = format!("{}/v1/line/tasks", crate::backend::proxy_base_public());
    let res = client().get(url).bearer_auth(token).send().await.map_err(crate::agents::net_err)?;
    if !res.status().is_success() {
        return Err({ println!("[line] server error"); "Something went wrong on our side. Try again in a moment.".to_string() });
    }
    #[derive(Deserialize)]
    struct WireReceipt {
        amount_minor: i64,
        currency: String,
        blob: String,
        at: String,
    }
    #[derive(Deserialize)]
    struct Wire {
        id: String,
        state: String,
        title: String,
        site: Option<String>,
        step: i64,
        steps: Vec<serde_json::Value>,
        started_at: String,
        ended_at: Option<String>,
        outcome: Option<String>,
        pages: i64,
        receipt: Option<WireReceipt>,
    }
    #[derive(Deserialize)]
    struct Body {
        tasks: Vec<Wire>,
    }
    let body: Body = res.json().await.map_err(|e| format!("could not read the server's answer: {e}"))?;
    Ok(body
        .tasks
        .into_iter()
        .map(|t| {
            let receipt = t.receipt.and_then(|r| {
                let v = key.as_ref().and_then(|k| unseal(k, &r.blob))?;
                Some(Receipt {
                    amount_minor: r.amount_minor,
                    currency: r.currency,
                    at: r.at,
                    merchant: v.get("merchant").and_then(|m| m.as_str()).unwrap_or("").to_string(),
                    summary: v.get("summary").and_then(|m| m.as_str()).unwrap_or("").to_string(),
                    order_id: v.get("order_id").and_then(|m| m.as_str()).map(str::to_string),
                })
            });
            TaskRow { id: t.id, state: t.state, title: t.title, site: t.site, step: t.step, steps: t.steps, started_at: t.started_at, ended_at: t.ended_at, outcome: t.outcome, pages: t.pages, receipt }
        })
        .collect())
}

const PAGES_SINCE_KEY: &str = "line_pages_since";

/// The pages a task opened, into the Reasoning list as rows (site and
/// size). Pulled on the tick and after a task frame; nothing twice.
pub fn pull_pages(app: AppHandle) {
    tauri::async_runtime::spawn(async move {
        let Some(token) = crate::backend::session_token() else { return };
        let storage = app.state::<Storage>();
        let since = storage.get_string_setting(PAGES_SINCE_KEY, "");
        let mut url = format!("{}/v1/line/pages", crate::backend::proxy_base_public());
        if !since.is_empty() {
            url.push_str(&format!("?since={}", urlencode(&since)));
        }
        let Ok(res) = client().get(url).bearer_auth(token).send().await else { return };
        if !res.status().is_success() {
            return;
        }
        #[derive(Deserialize)]
        struct Row {
            site: String,
            chars: i64,
            at: String,
        }
        #[derive(Deserialize)]
        struct Body {
            pages: Vec<Row>,
        }
        let Ok(body) = res.json::<Body>().await else { return };
        let mut last = since.clone();
        let n = body.pages.len();
        for r in body.pages {
            let at = chrono::DateTime::parse_from_rfc3339(&r.at).map(|d| d.timestamp_millis()).unwrap_or_else(|_| crate::jobs::now_ms());
            crate::egress::note_task_page(at, &r.site, r.chars);
            if r.at > last {
                last = r.at;
            }
        }
        if n > 0 {
            crate::egress::flush(&storage);
            storage.set_string_setting(PAGES_SINCE_KEY, &last);
            let _ = app.emit("egress-changed", ());
        }
    });
}

/// The mirrored thread, oldest first, for the Chats list.
#[tauri::command(async)]
pub fn line_thread(app: AppHandle) -> Vec<ThreadMessage> {
    load_thread(&app.state::<Storage>())
}

/// The last task frame from the line, for the Open Loops card.
#[tauri::command(async)]
pub fn line_current_task(app: AppHandle) -> Option<serde_json::Value> {
    serde_json::from_str(&app.state::<Storage>().get_string_setting(TASK_KEY, "")).ok()
}

/// "Get a code": seals the data key to this build's wrap key and asks the
/// Worker for a link. Pressed again, the same code comes back.
#[tauri::command]
pub async fn line_link(app: AppHandle) -> Result<LineStatus, String> {
    let Some(token) = crate::backend::session_token() else {
        return Err(crate::own_ai::or_account("Sign in first; the line is tied to your account.").into());
    };
    let Some(public) = wrap_public() else {
        return Err("Jelly on iMessage is not set up for this build yet.".into());
    };
    let key = data_key()?;
    let wrapped = wrap(&key, &public);
    let body = serde_json::json!({ "wrapped_key": wrapped, "app_version": app.package_info().version.to_string() });
    let res = client().post(link_url()).bearer_auth(token).json(&body).send().await.map_err(crate::agents::net_err)?;
    let status = read_status(res).await?;
    // Never the code: whoever reads the log could text it first (2026-11-26).
    println!("[line] link: {}", status.state);
    if status.state == "linked" {
        start(app.clone());
    }
    Ok(status.with_local(&app.state::<Storage>()))
}

/// Unlink Jelly on iMessage: the Worker forgets only the phone number and
/// its chat (2026-11-26: unlinking had deleted every agent). The agents,
/// the paired phones and the cloud copy they read stay, so this Mac keeps
/// the data key they are sealed with, the socket they use and the thread.
#[tauri::command]
pub async fn line_unlink(app: AppHandle) -> Result<LineStatus, String> {
    let Some(token) = crate::backend::session_token() else {
        return Ok(LineStatus::signed_out());
    };
    let res = client().delete(link_url()).bearer_auth(token).send().await.map_err(crate::agents::net_err)?;
    if !res.status().is_success() {
        return Err({ println!("[line] server error"); "Something went wrong on our side. Try again in a moment.".to_string() });
    }
    println!("[line] unlinked the phone number");
    line_status(app).await
}

// ---------------------------------------------------------------------
// Sealing rows with the data key (the Worker's `seal`/`unseal`).

/// base64( nonce (12) | AES-256-GCM(json) ), the shape `line_crypto.ts` opens.
pub fn seal(key: &[u8; 32], value: &serde_json::Value) -> String {
    let mut nonce = [0u8; 12];
    rand::rngs::OsRng.fill_bytes(&mut nonce);
    let plain = serde_json::to_vec(value).unwrap_or_default();
    let ct = Aes256Gcm::new(Key::<Aes256Gcm>::from_slice(key)).encrypt(Nonce::from_slice(&nonce), plain.as_slice()).expect("AES-GCM cannot fail on a buffer");
    let mut out = Vec::with_capacity(12 + ct.len());
    out.extend_from_slice(&nonce);
    out.extend_from_slice(&ct);
    B64.encode(out)
}

pub fn unseal(key: &[u8; 32], blob: &str) -> Option<serde_json::Value> {
    let raw = B64.decode(blob.trim()).ok()?;
    if raw.len() < 12 + 16 {
        return None;
    }
    let plain = Aes256Gcm::new(Key::<Aes256Gcm>::from_slice(key)).decrypt(Nonce::from_slice(&raw[..12]), &raw[12..]).ok()?;
    serde_json::from_slice(&plain).ok()
}

fn seal_text(key: &[u8; 32], text: &str) -> String {
    seal(key, &serde_json::json!({ "text": text }))
}

// ---------------------------------------------------------------------
// The sync: the profile and five small tables, as text the model reads.

/// What goes up, as text per table, with the counts the card shows.
#[derive(Debug, Default, PartialEq)]
pub struct Snapshot {
    pub profile: String,
    pub people: String,
    pub loops: String,
    pub meetings: String,
    pub notes: String,
    pub procedures: String,
    /// What they are working on (active workstreams).
    pub working: String,
    /// One part for cloud work, Context as a whole: how you work, meetings
    /// and calls, notes, what they are working on, each under a heading.
    pub context: String,
    pub counts: SyncCounts,
}

fn cut(mut s: String, max: usize) -> String {
    if s.chars().count() > max {
        s = s.chars().take(max).collect();
        s.push_str("\n[cut]");
    }
    s
}

fn when(ms: i64) -> String {
    chrono::DateTime::<chrono::Utc>::from_timestamp_millis(ms)
        .map(|d| d.with_timezone(&chrono::Local).format("%Y-%m-%d %H:%M").to_string())
        .unwrap_or_default()
}

/// Reads everything under the database's own short locks; no model call,
/// no network. Pure over the storage so a test can check the shape.
pub fn snapshot(storage: &Storage, now_ms: i64) -> Snapshot {
    let mut out = Snapshot::default();

    // Profile: the name and what the portrait knows.
    let name = crate::notch::user_first_name(storage);
    let mut profile = String::new();
    if !name.trim().is_empty() {
        profile.push_str(&format!("Name: {}\n", name.trim()));
    }
    // The name alone is a greeting, not a profile: the card counts the
    // profile only once the portrait has written one.
    if let Some((text, _)) = crate::profile::current(storage) {
        profile.push_str(text.trim());
        out.counts.profile = !text.trim().is_empty();
    }
    out.profile = cut(profile, TABLE_MAX_CHARS);

    // People: name, relations, facts, a blurb.
    let people = storage.list_people_you_know();
    let mut lines = Vec::new();
    for p in people.iter().take(PEOPLE_MAX) {
        let mut line = p.display_name.clone();
        let rel: Vec<&str> = p.relations.iter().filter(|r| r.confidence != "tentative").map(|r| r.value.as_str()).take(2).collect();
        if !rel.is_empty() {
            line.push_str(&format!(" ({})", rel.join(", ")));
        }
        let facts: Vec<String> = p
            .other_facts
            .iter()
            .filter_map(|(kind, cands)| cands.first().map(|c| format!("{kind}: {}", c.value)))
            .take(3)
            .collect();
        if !facts.is_empty() {
            line.push_str(&format!("; {}", facts.join("; ")));
        }
        if let Some(b) = p.context_blurb.as_deref().filter(|b| !b.trim().is_empty()) {
            line.push_str(&format!(": {}", b.trim()));
        }
        lines.push(line);
    }
    out.counts.people = lines.len();
    out.people = cut(lines.join("\n"), PEOPLE_MAX_CHARS);

    // Open loops: what the reader owes and is owed.
    let mut loops: Vec<String> = Vec::new();
    for t in storage.list_tasks().into_iter().filter(|t| t.status == "open").take(LOOPS_MAX) {
        let mut line = format!("- {}", t.description.trim());
        if let Some(c) = t.contact.as_deref().filter(|c| !c.trim().is_empty()) {
            line.push_str(&format!(" · with {}", c.trim()));
        }
        if let Some(d) = t.deadline_label.as_deref().filter(|d| !d.trim().is_empty()) {
            line.push_str(&format!(" · due {}", d.trim()));
        } else if let Some(ts) = t.deadline_ts {
            line.push_str(&format!(" · due {}", when(ts)));
        }
        if t.kind != "task" && !t.kind.is_empty() {
            line.push_str(&format!(" · {}", t.kind));
        }
        line.push_str(&format!(" · from {} · noted {}", t.source_app_name, when(t.created_at)));
        loops.push(line);
    }
    out.counts.loops = loops.len();
    out.loops = cut(loops.join("\n"), TASKS_MAX_CHARS);

    // Meetings and notes: the last six weeks.
    let mut meetings = Vec::new();
    let mut notes = Vec::new();
    for n in storage.recent_notes(now_ms - NOTES_SINCE_MS, NOTES_MAX) {
        let with = if n.with.is_empty() { String::new() } else { format!(" with {}", n.with.join(", ")) };
        let body = cut(n.body.trim().to_string(), 1_200);
        let line = format!("### {} ({}{})\n{}", n.title.trim(), when(n.at), with, body);
        if n.kind == "note" {
            notes.push(line);
        } else {
            meetings.push(line);
        }
    }
    out.counts.meetings = meetings.len();
    out.counts.notes = notes.len();
    out.meetings = cut(meetings.join("\n\n"), MEETINGS_MAX_CHARS);
    out.notes = cut(notes.join("\n\n"), NOTES_MAX_CHARS);

    // Procedures: how the reader works.
    let mut procs = Vec::new();
    for p in crate::procedural::active(storage) {
        let mut line = format!("- {} [{}]", p.title.trim(), p.kind);
        if let Some(who) = p.person.as_deref().filter(|w| !w.trim().is_empty()) {
            line.push_str(&format!(" (with {who})"));
        }
        if !p.body.trim().is_empty() {
            line.push_str(&format!(": {}", p.body.trim()));
        }
        if !p.steps.is_empty() {
            line.push_str(&format!(" Steps: {}", p.steps.join(" → ")));
        }
        // A hunch goes up as one, never as a fact.
        if p.confidence == "tentative" {
            line.push_str(" (a hunch, not confirmed: never state it as fact)");
        }
        procs.push(line);
    }
    out.counts.procedures = procs.len();
    out.procedures = cut(procs.join("\n"), HOW_MAX_CHARS);

    // What they are working on: the active workstreams.
    let mut working = Vec::new();
    for w in storage.list_workstreams().into_iter().filter(|w| w.status == "active").take(WORKSTREAMS_MAX) {
        let mut line = format!("- {}", w.title.trim());
        if let Some(s) = w.summary.as_deref().filter(|s| !s.trim().is_empty()) {
            line.push_str(&format!(": {}", s.trim()));
        }
        line.push_str(&format!(" (last {})", when(w.last_seen_at)));
        working.push(line);
    }
    out.counts.workstreams = working.len();
    out.working = cut(working.join("\n"), WORKING_MAX_CHARS);

    let parts = [("How you work", &out.procedures), ("What you are working on", &out.working), ("Meetings and calls", &out.meetings), ("Notes", &out.notes)];
    let context: Vec<String> = parts.iter().filter(|(_, t)| !t.trim().is_empty()).map(|(h, t)| format!("## {h}\n{t}")).collect();
    out.context = cut(context.join("\n\n"), CONTEXT_MAX_CHARS);
    out
}

pub(crate) fn sync_url() -> String {
    format!("{}/v1/line/sync", crate::backend::proxy_base_public())
}

/// Seals the snapshot and sends it. Nothing goes while the switch is off.
pub async fn sync_now(app: AppHandle) -> Result<(), String> {
    let Some(token) = crate::backend::session_token() else {
        return Err("not signed in".into());
    };
    if !cloud_on(&app.state::<Storage>()) {
        return Ok(());
    }
    if SYNCING.swap(true, Ordering::SeqCst) {
        return Ok(());
    }
    let result = async {
        let key = data_key()?;
        let gather = app.clone();
        let mut snap = tauri::async_runtime::spawn_blocking(move || snapshot(&gather.state::<Storage>(), crate::jobs::now_ms()))
            .await
            .map_err(|e| format!("could not read memory: {e}"))?;
        // The phone's task lists, for when this Mac is off;
        // empty without a paired phone.
        let (phone_home, phone_tasks) = crate::cloud_copy::phone_home(&app).await;
        snap.counts.phone_tasks = phone_tasks;
        // Each skill its own record, only those that changed (cloud_copy.rs).
        let skills = crate::cloud_copy::skills_to_send(&app, &key).await;
        snap.counts.skills = skills.count;
        // The context part in place of meetings, notes and procedures, which
        // go up empty so an older copy of them is cleared.
        let mut body = serde_json::json!({
            "profile": seal_text(&key, &snap.profile),
            "tables": {
                "people": seal_text(&key, &snap.people),
                "loops": seal_text(&key, &snap.loops),
                "context": seal_text(&key, &snap.context),
                "meetings": seal_text(&key, ""),
                "notes": seal_text(&key, ""),
                "procedures": seal_text(&key, ""),
                "phone_home": seal_text(&key, &phone_home),
            },
            "skills": skills.changed,
        });
        if let Some(keep) = &skills.keep {
            body["skills_keep"] = serde_json::json!(keep);
        }
        let mut res = client().post(sync_url()).bearer_auth(&token).json(&body).send().await.map_err(crate::agents::net_err)?;
        // Never linked to iMessage, never made an agent: the data key goes
        // over once, wrapped as for them, and the copy is sent again.
        if res.status().as_u16() == 409 {
            crate::cloud_copy::hand_over_key(&app).await?;
            res = client().post(sync_url()).bearer_auth(&token).json(&body).send().await.map_err(crate::agents::net_err)?;
        }
        if !res.status().is_success() {
            let status = res.status();
            let text = res.text().await.unwrap_or_default();
            return Err(format!("sync refused ({status}): {}", text.chars().take(200).collect::<String>()));
        }
        let storage = app.state::<Storage>();
        crate::cloud_copy::skills_sent(&storage, &skills);
        storage.set_string_setting(COUNTS_KEY, &serde_json::to_string(&snap.counts).unwrap_or_default());
        storage.set_string_setting(SYNCED_AT_KEY, &crate::jobs::now_ms().to_string());
        println!(
            "[line] synced: profile {} · {} people · {} loops · context ({} meetings · {} notes · {} procedures) · {} skills",
            snap.counts.profile, snap.counts.people, snap.counts.loops, snap.counts.meetings, snap.counts.notes, snap.counts.procedures, snap.counts.skills
        );
        let _ = app.emit("line-status-changed", ());
        Ok(())
    }
    .await;
    SYNCING.store(false, Ordering::SeqCst);
    if let Err(e) = &result {
        println!("[line] sync failed: {e}");
    }
    result
}

/// The switch went off: empty tables go up, so the cloud copy is emptied
/// now. Nothing else clears it: the Worker's ninety-day sweep is only for
/// the thread and agents' mail, never line_profile or line_sync.
pub(crate) async fn clear_cloud(app: &AppHandle) -> Result<(), String> {
    let Some(token) = crate::backend::session_token() else {
        return Ok(());
    };
    let key = data_key()?;
    let empty = seal_text(&key, "");
    let body = serde_json::json!({ "profile": empty, "tables": { "people": seal_text(&key, ""), "loops": seal_text(&key, ""), "context": seal_text(&key, ""), "meetings": seal_text(&key, ""), "notes": seal_text(&key, ""), "procedures": seal_text(&key, ""), "phone_home": seal_text(&key, "") }, "skills_keep": [] });
    let _ = client().post(sync_url()).bearer_auth(&token).json(&body).send().await;
    let storage = app.state::<Storage>();
    storage.set_string_setting(COUNTS_KEY, "{}");
    storage.set_string_setting(SYNCED_AT_KEY, "");
    crate::cloud_copy::skills_forgotten(&storage);
    Ok(())
}

/// The five-minute tick: a sync when fifteen minutes have passed and the
/// switch is on, if the copy may go up (cloud_copy.rs `may_sync`: with the
/// new plans on, a paid plan, with or without iMessage: the cloud copy
/// is separate from iMessage). Cheap when nothing is due.
pub fn tick(app: &AppHandle) {
    let storage = app.state::<Storage>();
    if !cloud_on(&storage) {
        return;
    }
    if crate::features::enabled(&storage, "line") && SOCKET_RUNNING.load(Ordering::Relaxed) {
        pull_pages(app.clone());
    }
    let last = storage.get_string_setting(SYNCED_AT_KEY, "").parse::<i64>().unwrap_or(0);
    if crate::jobs::now_ms() - last < SYNC_EVERY_MS {
        return;
    }
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        if crate::cloud_copy::may_sync(&app).await {
            let _ = sync_now(app).await;
        }
    });
}

// ---------------------------------------------------------------------
// The socket: this Mac at the line, answering `ask` from memory.

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct ThreadMessage {
    pub id: String,
    /// "in" (the reader) | "out" (Jelly)
    pub dir: String,
    pub text: String,
    /// ISO 8601 from the Worker.
    pub at: String,
}

fn load_thread(storage: &Storage) -> Vec<ThreadMessage> {
    serde_json::from_str(&storage.get_string_setting(THREAD_KEY, "[]")).unwrap_or_default()
}

// ---- the phone's conversation in the Mac's chats ---------------------------
//
// The phone's conversation lived only in
// the line's thread, which no screen here shows. Now it is also kept as
// ordinary chats in the Mac's chat list: a question asked from the phone is
// answered inside its chat (so a follow-up knows what came before), and
// whatever reaches the thread another way (answered in the cloud while this
// Mac slept) is copied in when the thread is pulled.

/// The phone's current chat, when it last had a message, and the thread
/// messages already in a chat (so none is kept twice).
const PHONE_CHAT_KEY: &str = "phone_chat";
/// A phone message this long after the last starts a new chat.
const PHONE_CHAT_GAP_MS: i64 = 3 * 60 * 60_000;
const PHONE_CHAT_KEPT_IDS: usize = THREAD_KEEP * 2;

#[derive(Default, Serialize, Deserialize)]
struct PhoneChat {
    chat_id: String,
    last_ms: i64,
    kept: Vec<String>,
}

fn load_phone_chat(storage: &Storage) -> PhoneChat {
    serde_json::from_str(&storage.get_string_setting(PHONE_CHAT_KEY, "")).unwrap_or_default()
}

fn save_phone_chat(storage: &Storage, pc: &mut PhoneChat) {
    let over = pc.kept.len().saturating_sub(PHONE_CHAT_KEPT_IDS);
    pc.kept.drain(..over);
    storage.set_string_setting(PHONE_CHAT_KEY, &serde_json::to_string(pc).unwrap_or_default());
}

/// The chat a phone message sent at `at_ms` belongs in: the current one,
/// unless the last message was hours before or that chat was deleted here;
/// else a new chat, named by its first question as a chat started here is.
pub(crate) fn phone_chat_for(storage: &Storage, at_ms: i64, question: &str) -> String {
    let _one = PHONE_CHAT_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    phone_chat_for_locked(storage, at_ms, question)
}

/// One change to the phone's chat record at a time: a phone question, its
/// thread rows and a pull can land together.
static PHONE_CHAT_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn phone_chat_for_locked(storage: &Storage, at_ms: i64, question: &str) -> String {
    let mut pc = load_phone_chat(storage);
    let current = !pc.chat_id.is_empty() && at_ms - pc.last_ms < PHONE_CHAT_GAP_MS && storage.session_has_turns(&pc.chat_id);
    if !current {
        pc.chat_id = storage.open_session("Smart Jelly", "chat", at_ms);
        let title: String = question.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(60).collect();
        storage.update_session_title(&pc.chat_id, if title.is_empty() { "From your phone" } else { &title });
    }
    pc.last_ms = pc.last_ms.max(at_ms);
    let id = pc.chat_id.clone();
    save_phone_chat(storage, &mut pc);
    id
}

/// After a turn was written into the phone's chat: when it ended, for the
/// chat list's order.
pub(crate) fn phone_chat_touched(storage: &Storage, chat_id: &str, at_ms: i64) {
    storage.close_session(chat_id, at_ms);
}

/// Thread messages already written into a chat, so the copy skips them.
fn mark_in_chat(storage: &Storage, ids: &[String]) {
    let _one = PHONE_CHAT_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    mark_in_chat_locked(storage, ids);
}

fn mark_in_chat_locked(storage: &Storage, ids: &[String]) {
    let mut pc = load_phone_chat(storage);
    pc.kept.extend(ids.iter().cloned());
    save_phone_chat(storage, &mut pc);
}

/// Copies the thread's messages that are in no chat yet into the phone's
/// chats, oldest first, one chat per stretch without a long gap. The first
/// run copies the whole kept thread, so earlier phone chats show too.
/// Returns how many were copied.
pub(crate) fn copy_thread_to_chats(storage: &Storage) -> usize {
    let _one = PHONE_CHAT_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let thread = load_thread(storage);
    let mut copied = 0;
    let mut last: Option<(String, i64)> = None;
    for m in thread {
        if load_phone_chat(storage).kept.contains(&m.id) || m.text.trim().is_empty() {
            continue;
        }
        let at = chrono::DateTime::parse_from_rfc3339(&m.at).map(|t| t.timestamp_millis()).unwrap_or_else(|_| crate::jobs::now_ms() as i64);
        let chat = phone_chat_for_locked(storage, at, if m.dir == "in" { &m.text } else { "" });
        storage.insert_session_turn(&chat, if m.dir == "in" { "user" } else { "jelly" }, m.text.trim());
        mark_in_chat_locked(storage, std::slice::from_ref(&m.id));
        // A chat that ended here takes its own last time.
        if let Some((prev, prev_at)) = last.as_ref().filter(|(prev, _)| *prev != chat) {
            phone_chat_touched(storage, prev, *prev_at);
        }
        last = Some((chat, at));
        copied += 1;
    }
    if let Some((chat, at)) = last {
        phone_chat_touched(storage, &chat, at);
    }
    copied
}

/// The thread as the phone shows it: the last `n`, oldest first. Read from
/// this Mac and sent sealed to the phone (phone.rs "thread"), so it never
/// crosses the server open.
pub fn thread_for_phone(storage: &Storage, n: usize) -> Vec<ThreadMessage> {
    let all = load_thread(storage);
    let start = all.len().saturating_sub(n);
    all[start..].to_vec()
}

/// A question the phone asked this Mac and its answer, kept in the line's
/// thread sealed with the data key, as every row is, so the phone, Chats
/// here and iMessage show one conversation. Off the socket's loop.
pub async fn keep_turns(app: AppHandle, question: String, answer: String) {
    let Some(token) = crate::backend::session_token() else { return };
    let Ok(key) = tauri::async_runtime::spawn_blocking(data_key).await.unwrap_or_else(|_| Err(String::new())) else { return };
    let now = chrono::Utc::now();
    let at = |ms: i64| (now + chrono::Duration::milliseconds(ms)).to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    let (in_id, out_id) = (uuid::Uuid::new_v4().to_string(), uuid::Uuid::new_v4().to_string());
    // Already in the phone's chat here (phone.rs answered inside it): the
    // copy from the thread leaves these two out.
    mark_in_chat(&app.state::<Storage>(), &[in_id.clone(), out_id.clone()]);
    let rows = serde_json::json!({ "messages": [
        { "id": in_id, "dir": "in", "blob": seal_text(&key, &question), "at": at(0) },
        { "id": out_id, "dir": "out", "blob": seal_text(&key, &answer), "at": at(1) },
    ] });
    let batch = rows.get("messages").and_then(|m| m.as_array()).cloned().unwrap_or_default();
    if post_rows(&token, &batch).await {
        pull_thread(app);
    } else {
        // Kept to send again: the answer is in the chat here already, and
        // the phone must get it too (continuity research, 2026-11-27).
        println!("[line] phone turns not kept yet; sent again when the line is back");
        to_outbox(&app.state::<Storage>(), vec![batch]);
    }
}

/// Rows waiting to reach the thread, in order, each a batch of at most four.
const THREAD_OUTBOX: &str = "line_thread_outbox";
const OUTBOX_MAX: usize = 200;

/// Posts one batch of sealed rows to the thread; true when it was kept.
async fn post_rows(token: &str, batch: &[serde_json::Value]) -> bool {
    if batch.is_empty() {
        return true;
    }
    match client().post(format!("{}/v1/line/thread", crate::backend::proxy_base_public())).bearer_auth(token).json(&serde_json::json!({ "messages": batch })).send().await {
        Ok(res) if res.status().is_success() => true,
        Ok(res) => {
            println!("[line] thread rows not kept: {}", res.status());
            // Refused for what they are (not the connection, the sign-in or
            // a busy server): sending them again would be refused again.
            matches!(res.status().as_u16(), 400 | 413 | 422)
        }
        Err(_) => false,
    }
}

fn outbox_rows(storage: &Storage) -> Vec<Vec<serde_json::Value>> {
    serde_json::from_str(&storage.get_string_setting(THREAD_OUTBOX, "[]")).unwrap_or_default()
}

fn to_outbox(storage: &Storage, batches: Vec<Vec<serde_json::Value>>) {
    let mut all = outbox_rows(storage);
    all.extend(batches.into_iter().filter(|b| !b.is_empty()));
    let over = all.len().saturating_sub(OUTBOX_MAX);
    all.drain(..over);
    storage.set_string_setting(THREAD_OUTBOX, &serde_json::to_string(&all).unwrap_or_else(|_| "[]".into()));
}

/// Sends what waits in the outbox, oldest first, stopping at the first
/// that doesn't go. True when something went.
async fn flush_outbox(app: &AppHandle, token: &str) -> bool {
    let waiting = outbox_rows(&app.state::<Storage>());
    if waiting.is_empty() {
        return false;
    }
    let mut sent = 0;
    for b in &waiting {
        if !post_rows(token, b).await {
            break;
        }
        sent += 1;
    }
    if sent > 0 {
        // Read again: another may have been added meanwhile.
        let storage = app.state::<Storage>();
        let now = outbox_rows(&storage);
        let rest: Vec<_> = now.into_iter().skip(sent).collect();
        storage.set_string_setting(THREAD_OUTBOX, &serde_json::to_string(&rest).unwrap_or_else(|_| "[]".into()));
        println!("[line] {sent} waiting batch(es) of thread rows sent");
    }
    sent > 0
}

/// A Talk held on the phone, in the phone's thread with what was typed,
/// so spoken conversations are in the chat history too: what was said and answered, in
/// order, after what came before it. It is already in this Mac's chat list
/// as its voice conversation, so the copy into chats leaves these rows out.
/// Sealed as every row is; the thread takes four rows a time.
pub async fn keep_talk(app: AppHandle, turns: Vec<(String, String)>) {
    if turns.is_empty() {
        return;
    }
    let Some(token) = crate::backend::session_token() else { return };
    let Ok(key) = tauri::async_runtime::spawn_blocking(data_key).await.unwrap_or_else(|_| Err(String::new())) else { return };
    let rows = talk_rows(&turns, chrono::Utc::now(), |t| seal_text(&key, t));
    let ids: Vec<String> = rows.iter().filter_map(|r| r.get("id").and_then(|v| v.as_str()).map(String::from)).collect();
    mark_in_chat(&app.state::<Storage>(), &ids);
    let chunks: Vec<Vec<serde_json::Value>> = rows.chunks(4).map(|c| c.to_vec()).collect();
    for (i, chunk) in chunks.iter().enumerate() {
        if !post_rows(&token, chunk).await {
            // The rest go when the line is back, in order.
            println!("[line] phone talk not all kept in the thread yet; the rest sent again when the line is back");
            to_outbox(&app.state::<Storage>(), chunks[i..].to_vec());
            return;
        }
    }
    pull_thread(app);
}

/// The thread's rows for a Talk: "in" for their lines, "out" for Jelly's,
/// a millisecond apart from `now` so they keep their order and come after
/// the thread's earlier messages.
fn talk_rows(turns: &[(String, String)], now: chrono::DateTime<chrono::Utc>, seal: impl Fn(&str) -> String) -> Vec<serde_json::Value> {
    turns
        .iter()
        .enumerate()
        .map(|(i, (who, text))| {
            let at = (now + chrono::Duration::milliseconds(i as i64)).to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
            serde_json::json!({ "id": uuid::Uuid::new_v4().to_string(), "dir": if who == "user" { "in" } else { "out" }, "blob": seal(text), "at": at })
        })
        .collect()
}

/// The socket's request, with the session in its Authorization header and
/// never in the address, which request logs keep.
fn socket_request(device: &str) -> Option<tokio_tungstenite::tungstenite::handshake::client::Request> {
    use tokio_tungstenite::tungstenite::client::IntoClientRequest;
    let token = crate::backend::session_token()?;
    let base = crate::backend::proxy_base_public().replacen("https://", "wss://", 1).replacen("http://", "ws://", 1);
    let mut req = format!("{base}/v1/line/socket").into_client_request().ok()?;
    let bearer = tokio_tungstenite::tungstenite::http::HeaderValue::from_str(&format!("Bearer {token}")).ok()?;
    req.headers_mut().insert("authorization", bearer);
    // Which computer this is, so another computer on the account doesn't
    // replace this one's socket, nor this one the other's (continuity
    // research, 2026-11-27: two computers closed each other's socket on
    // every reconnect).
    if let Ok(dev) = tokio_tungstenite::tungstenite::http::HeaderValue::from_str(device) {
        req.headers_mut().insert("x-jelly-device", dev);
    }
    Some(req)
}

/// This computer's id on the line: random, made once, kept with this
/// account's data (so another account on the same computer is another
/// device). Not the usage ping's install id.
const DEVICE_ID_KEY: &str = "line_device_id";

pub(crate) fn device_id(storage: &Storage) -> String {
    let id = storage.get_string_setting(DEVICE_ID_KEY, "");
    if valid_device_id(&id) {
        return id;
    }
    let id = format!("d{}", uuid::Uuid::new_v4().simple());
    storage.set_string_setting(DEVICE_ID_KEY, &id);
    id
}

fn valid_device_id(id: &str) -> bool {
    (8..=64).contains(&id.len()) && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

pub fn urlencode_public(s: &str) -> String {
    urlencode(s)
}

fn urlencode(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

/// Keeps one socket to the line while the app runs, with backoff. Started
/// at launch when signed in, and right after a link; a 409 (not linked)
/// or a 401 (session gone) stops the loop until the next start.
pub fn start(app: AppHandle) {
    // Agents use the same socket (their turns, memory look-ups, and their
    // browser on this Mac), with or without the iMessage line.
    let storage = app.state::<Storage>();
    // And Jelly's cloud link: its agents' requests come over this socket too.
    // With no account the agents are this computer's own (`local_agents.rs`):
    // they need no socket.
    let cloud_agents = crate::features::enabled(&storage, "agents") && !crate::own_ai::server_off();
    if !crate::features::enabled(&storage, "line") && !cloud_agents && !crate::features::enabled(&storage, "cloud_link") {
        return;
    }
    if SOCKET_RUNNING.swap(true, Ordering::SeqCst) {
        return;
    }
    SOCKET_STOP.store(false, Ordering::SeqCst);
    let device = device_id(&storage);
    tauri::async_runtime::spawn(async move {
        let mut backoff_s = 2u64;
        loop {
            if SOCKET_STOP.load(Ordering::SeqCst) {
                break;
            }
            let Some(request) = socket_request(&device) else {
                // Signed out: try again later rather than exit, so a sign-in
                // during the session connects without a relaunch.
                tokio::time::sleep(std::time::Duration::from_secs(30)).await;
                continue;
            };
            // With a time limit: on a bad connection an attempt can hang
            // half way through its handshake and never return, and this
            // loop, the only thing that brings the line back, waited on it
            // for good (live 2026-11-18: after a minute of dropped
            // connections the line stayed down, the chat said "can't reach
            // the internet" with the internet back, until a restart).
            let attempt = match tokio::time::timeout(std::time::Duration::from_secs(20), tokio_tungstenite::connect_async(request)).await {
                Ok(r) => r.map_err(|e| e.to_string()),
                Err(_) => Err("no answer in 20 s".to_string()),
            };
            match attempt {
                Ok((ws, _)) => {
                    backoff_s = 2;
                    SOCKET_OPEN.store(true, Ordering::SeqCst);
                    println!("[line] socket open");
                    let _ = app.emit("line-status-changed", ());
                    run_socket(&app, ws).await;
                    SOCKET_OPEN.store(false, Ordering::SeqCst);
                    *outbox().lock().unwrap() = None;
                    println!("[line] socket closed");
                    let _ = app.emit("line-status-changed", ());
                }
                Err(text) => {
                    if text.contains("409") {
                        // Not linked yet: nothing to hold open. Link starts us again.
                        println!("[line] socket: not linked");
                        break;
                    }
                    println!("[line] socket could not open: {text}; again in {backoff_s}s");
                }
            }
            if SOCKET_STOP.load(Ordering::SeqCst) {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_secs(backoff_s)).await;
            backoff_s = (backoff_s * 2).min(60);
        }
        SOCKET_RUNNING.store(false, Ordering::SeqCst);
    });
}

/// How often the socket is pinged, and how long it may stay silent before
/// it is taken for dropped.
const HEARTBEAT_S: u64 = 30;
const HEARTBEAT_DEAD_S: u64 = 75;

type Ws = tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

async fn run_socket(app: &AppHandle, ws: Ws) {
    let (mut write, mut read) = ws.split();
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<String>();
    *outbox().lock().unwrap() = Some(tx.clone());
    let version = app.package_info().version.to_string();
    // This Mac's phone key, for hand-ins sealed to it while it sleeps, and
    // whether the cloud may answer the phone then (no control yet: on, as before).
    // Read off the socket's thread (the Keychain and the database).
    let a = app.clone();
    // And the phones that paired with this computer, so their questions
    // come here and not to another computer on the account.
    let (mac_pub, cloud_answers, phones) = tauri::async_runtime::spawn_blocking(move || {
        let storage = a.state::<Storage>();
        let mac_pub = crate::phone_e2e::mac_key().ok().map(|k| base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(crate::phone_e2e::public_raw(&k)));
        let phones: Vec<String> = crate::phone_e2e::devices(&storage).into_iter().map(|d| d.id).collect();
        (mac_pub, storage.get_string_setting(crate::phone_e2e::CLOUD_ANSWERS, "on") != "off", phones)
    })
    .await
    .unwrap_or((None, true, Vec::new()));
    // Its name and kind, for Settings › Your devices on every computer.
    let _ = tx.send(serde_json::json!({ "type": "hello", "version": version, "browser": crate::agent_browser::free_slots(), "mac_pub": mac_pub, "cloud_answers": cloud_answers, "phones": phones, "name": crate::account_sync::computer_name(), "platform": crate::account_sync::PLATFORM }).to_string());
    // The thread, in case anything arrived while this Mac slept; then the
    // tables, if a sync is due.
    pull_thread(app.clone());
    crate::agents::pull_events(app.clone());
    crate::agents::refresh_mirrors(app.clone());
    tick(app);
    // What came to wait on the person while this Mac was away from the line.
    crate::phone_push::soon(app);
    // Kept alive, and checked (2026-10-20: an agent's memory
    // questions waited 30 s three times and its browser fell back to the
    // cloud): an idle socket can be dropped by the network without either
    // end hearing of it, and the server then sends into nothing. A ping
    // every 30 s; nothing back for 75 s and the socket is opened again.
    let mut beat = tokio::time::interval(std::time::Duration::from_secs(HEARTBEAT_S));
    beat.tick().await;
    let mut heard = std::time::Instant::now();
    loop {
        tokio::select! {
            _ = beat.tick() => {
                if heard.elapsed() > std::time::Duration::from_secs(HEARTBEAT_DEAD_S) {
                    println!("[line] socket silent for {}s; opening it again", heard.elapsed().as_secs());
                    break;
                }
                if write.send(Message::Text(serde_json::json!({ "type": "ping" }).to_string())).await.is_err() {
                    break;
                }
            }
            out = rx.recv() => {
                match out {
                    Some(text) => {
                        if write.send(Message::Text(text)).await.is_err() {
                            break;
                        }
                    }
                    None => {
                        let _ = write.send(Message::Close(None)).await;
                        break;
                    }
                }
            }
            frame = read.next() => {
                heard = std::time::Instant::now();
                match frame {
                    Some(Ok(Message::Text(text))) => handle_frame(app, &text),
                    Some(Ok(Message::Ping(_))) | Some(Ok(Message::Pong(_))) => {}
                    Some(Ok(Message::Close(_))) | None | Some(Err(_)) => break,
                    _ => {}
                }
            }
        }
    }
}

/// The phones that paired with this computer, to the line (it routes each
/// phone's questions to its own computer).
pub(crate) fn tell_phones(storage: &Storage) {
    let phones: Vec<String> = crate::phone_e2e::devices(storage).into_iter().map(|d| d.id).collect();
    send_frame(serde_json::json!({ "type": "browser_slots", "browser": crate::agent_browser::free_slots(), "phones": phones }));
}

/// A frame to the line from elsewhere in the app (agents' browsers).
/// Whether it went to the socket (false when the line is down).
pub fn send_frame_public(frame: serde_json::Value) -> bool {
    send_frame(frame)
}

fn send_frame(frame: serde_json::Value) -> bool {
    match outbox().lock().unwrap().as_ref() {
        Some(tx) => tx.send(frame.to_string()).is_ok(),
        None => false,
    }
}

fn handle_frame(app: &AppHandle, text: &str) {
    let Ok(frame) = serde_json::from_str::<serde_json::Value>(text) else { return };
    match frame.get("type").and_then(|t| t.as_str()).unwrap_or("") {
        // Another device changed a note, a task or a chat (account_sync.rs).
        "sync" => crate::account_sync::pull_soon(),
        // A new computer asks to join the account.
        "pair" => crate::account_sync::pair_requested(app),
        "ask" => {
            let id = frame.get("id").and_then(|v| v.as_str()).unwrap_or("").to_string();
            let question = frame.get("question").and_then(|v| v.as_str()).unwrap_or("").to_string();
            if id.is_empty() || question.trim().is_empty() {
                return;
            }
            let app = app.clone();
            tauri::async_runtime::spawn(async move {
                let ask = app.clone();
                let q = question.clone();
                let answer = tauri::async_runtime::spawn_blocking(move || {
                    crate::commands::ask_jelly_core(&ask.state::<Storage>(), &ask.state::<crate::vector_store::VectorStore>(), &q, None, crate::jobs::now_ms())
                        .map(|r| crate::deliberation::plain_answer(&r.answer))
                })
                .await
                .unwrap_or_else(|e| Err(format!("ask did not run: {e}")));
                let text = match answer {
                    Ok(a) => for_imessage(&a),
                    Err(e) => {
                        println!("[line] ask failed: {e}");
                        String::new()
                    }
                };
                // An empty answer tells the line to use the cloud copy.
                send_frame(serde_json::json!({ "type": "answer", "id": id, "text": text }));
            });
        }
        // An agent's memory look-up: the raw matches, for its own model to read.
        "recall" => {
            let id = frame.get("id").and_then(|v| v.as_str()).unwrap_or("").to_string();
            let query = frame.get("query").and_then(|v| v.as_str()).unwrap_or("").to_string();
            if id.is_empty() || query.trim().is_empty() {
                return;
            }
            let app = app.clone();
            let agent = frame.get("agent_id").and_then(|v| v.as_str()).map(str::to_string);
            tauri::async_runtime::spawn(async move {
                let a = app.clone();
                let q = query.clone();
                let text = tauri::async_runtime::spawn_blocking(move || {
                    let storage = a.state::<Storage>();
                    // How they work, the skills and the ongoing work that bear
                    // on what the agent asked, first: a search never returned
                    // them (every path gets the shared memory).
                    let picked = crate::picker::pick(&storage, &q, RECALL_PICK_CAP, "agent_recall").block;
                    let found = crate::mcp_tools::search_for_agent(&storage, &a.state::<crate::vector_store::VectorStore>(), &q, crate::jobs::now_ms());
                    if picked.trim().is_empty() { found } else { format!("{}\n\n{found}", picked.trim()) }
                })
                .await
                .unwrap_or_default();
                let text: String = text.chars().take(7_000).collect();
                send_frame(serde_json::json!({ "type": "answer", "id": id, "text": text.clone() }));
                note_agent_read(&app, agent, crate::dream_work::ReadKind::Search, query, text);
            });
        }
        // An agent opens one memory in full by its ref.
        "recall_read" => {
            let id = frame.get("id").and_then(|v| v.as_str()).unwrap_or("").to_string();
            let reference = frame.get("ref").and_then(|v| v.as_str()).unwrap_or("").to_string();
            if id.is_empty() || reference.trim().is_empty() {
                return;
            }
            let app = app.clone();
            let agent = frame.get("agent_id").and_then(|v| v.as_str()).map(str::to_string);
            tauri::async_runtime::spawn(async move {
                let a = app.clone();
                let r = reference.clone();
                let text = tauri::async_runtime::spawn_blocking(move || crate::mcp_tools::read_for_agent(&a.state::<Storage>(), &r)).await.unwrap_or_default();
                let text: String = text.chars().take(8_000).collect();
                send_frame(serde_json::json!({ "type": "answer", "id": id, "text": text.clone() }));
                note_agent_read(&app, agent, crate::dream_work::ReadKind::Open, reference, text);
            });
        }
        // An agent reads the person's own data in Smart Jelly: their open
        // loops, a person's record, their notes, a day (memory_tools.rs
        // AGENT_READS, 2026-11-18).
        "jelly" => {
            let id = frame.get("id").and_then(|v| v.as_str()).unwrap_or("").to_string();
            let tool = frame.get("tool").and_then(|v| v.as_str()).unwrap_or("").to_string();
            let args = frame.get("args").cloned().unwrap_or_else(|| serde_json::json!({}));
            let approved = frame.get("approved").and_then(|v| v.as_bool()).unwrap_or(false);
            let allow = frame.get("allow").and_then(|v| v.as_bool()).unwrap_or(false);
            if id.is_empty() || tool.is_empty() {
                return;
            }
            let app = app.clone();
            let agent = frame.get("agent_id").and_then(|v| v.as_str()).map(str::to_string);
            let reads = crate::memory_tools::AGENT_READS.contains(&tool.as_str());
            tauri::async_runtime::spawn(async move {
                let a = app.clone();
                let asked = tool.clone();
                let for_whom = agent.clone();
                let text = tauri::async_runtime::spawn_blocking(move || {
                    // The person's ways it is handed are recorded as this
                    // agent's (its Skills tab).
                    crate::procedural::as_agent(for_whom.as_deref(), || {
                        crate::memory_tools::for_agent(&a.state::<Storage>(), &a.state::<crate::vector_store::VectorStore>(), &tool, &args, approved, allow, crate::jobs::now_ms())
                    })
                })
                .await
                .unwrap_or_default();
                let text: String = text.chars().take(12_000).collect();
                send_frame(serde_json::json!({ "type": "answer", "id": id, "text": text.clone() }));
                if reads {
                    note_agent_read(&app, agent, crate::dream_work::ReadKind::Tool, asked, text);
                }
            });
        }
        // An agent reads one Google app through this Mac (2026-10-28): a
        // live Gmail search, or the calendar, contacts and Drive the sync
        // keeps here.
        "google" => {
            let id = frame.get("id").and_then(|v| v.as_str()).unwrap_or("").to_string();
            let google_app = frame.get("app").and_then(|v| v.as_str()).unwrap_or("").to_string();
            let args = frame.get("args").cloned().unwrap_or_else(|| serde_json::json!({}));
            if id.is_empty() || google_app.is_empty() {
                return;
            }
            let app = app.clone();
            tauri::async_runtime::spawn(async move {
                let a = app.clone();
                let text = tauri::async_runtime::spawn_blocking(move || crate::google_sync::for_agent(&a.state::<Storage>(), &a.state::<crate::vector_store::VectorStore>(), &google_app, &args))
                    .await
                    .unwrap_or_default();
                let text: String = text.chars().take(12_000).collect();
                send_frame(serde_json::json!({ "type": "answer", "id": id, "text": text }));
            });
        }
        // An agent editing a video in Instagram's Edits on this Mac
        // (2026-11-09): one tool call on Edits' own server, answered with
        // its text and any preview frames. Never in the log.
        "edits" => {
            let id = frame.get("id").and_then(|v| v.as_str()).unwrap_or("").to_string();
            let tool = frame.get("tool").and_then(|v| v.as_str()).unwrap_or("").to_string();
            let args = frame.get("args").cloned().unwrap_or_else(|| serde_json::json!({}));
            if id.is_empty() || tool.is_empty() {
                return;
            }
            let app = app.clone();
            let agent = frame.get("agent_id").and_then(|v| v.as_str()).map(str::to_string);
            tauri::async_runtime::spawn(async move {
                let a = app.clone();
                let asked = tool.clone();
                let text = tauri::async_runtime::spawn_blocking(move || {
                    let storage = a.state::<Storage>();
                    // The job reads (or adds to) the person's video way: a
                    // use of "Your video style" by this agent.
                    if let Some(agent) = agent.as_deref().filter(|_| crate::edits::reads_the_way(&tool)) {
                        let ids: Vec<String> = crate::procedural::active(&storage).into_iter().filter(|p| crate::skills_view::way_group(p) == "videos").map(|p| p.id).collect();
                        crate::procedural::note_agent_read(&storage, &ids, "edits", agent);
                    }
                    crate::edits::for_agent(&storage, &tool, &args)
                })
                .await
                .unwrap_or_default();
                // A finished export closes the loop the video was cut for.
                if let Some(path) = crate::dream::finished_export(&asked, &text) {
                    crate::dream::video_exported(&app, path);
                }
                send_frame(serde_json::json!({ "type": "answer", "id": id, "text": text }));
            });
        }
        // An agent uses a connector's tool through this Mac, where the
        // sign-in is kept. Never in the log.
        "connector" => {
            let id = frame.get("id").and_then(|v| v.as_str()).unwrap_or("").to_string();
            let mut ask = frame.get("ask").cloned().unwrap_or_else(|| serde_json::json!({}));
            if id.is_empty() {
                return;
            }
            // The agent the Worker itself names wins over the one in the ask.
            if let (Some(agent), Some(o)) = (frame.get("agent_id").and_then(|v| v.as_str()).filter(|a| !a.is_empty()), ask.as_object_mut()) {
                o.insert("agent".into(), serde_json::Value::String(agent.to_string()));
            }
            let app = app.clone();
            tauri::async_runtime::spawn(async move {
                let a = app.clone();
                let text = tauri::async_runtime::spawn_blocking(move || crate::connectors::for_agent(&a.state::<Storage>(), &ask)).await.unwrap_or_default();
                if ask_changes_list(&text) {
                    let _ = tauri::Emitter::emit(&app, "connectors-changed", ());
                }
                send_frame(serde_json::json!({ "type": "answer", "id": id, "text": text }));
            });
        }
        // A one-time code a site just mailed to the person's Gmail, for an
        // agent's browser to type in. The code is never printed.
        "mail_code" => {
            let id = frame.get("id").and_then(|v| v.as_str()).unwrap_or("").to_string();
            let site = frame.get("site").and_then(|v| v.as_str()).unwrap_or("").to_string();
            let since = frame.get("since").and_then(|v| v.as_i64()).unwrap_or(0);
            if id.is_empty() || site.is_empty() {
                return;
            }
            let app = app.clone();
            tauri::async_runtime::spawn(async move {
                let a = app.clone();
                let code = tauri::async_runtime::spawn_blocking(move || crate::google_sync::mail_code(&a.state::<Storage>(), &site, since)).await.ok().flatten();
                send_frame(serde_json::json!({ "type": "answer", "id": id, "text": code.unwrap_or_default() }));
            });
        }
        // What an agent can read here: which Google account, which apps.
        "access" => {
            let id = frame.get("id").and_then(|v| v.as_str()).unwrap_or("").to_string();
            if id.is_empty() {
                return;
            }
            // The Worker names the agent asking; its connectors are the
            // ones the person switched on for it.
            let agent = frame.get("agent_id").and_then(|v| v.as_str()).unwrap_or("").to_string();
            let app = app.clone();
            tauri::async_runtime::spawn(async move {
                let a = app.clone();
                let text = tauri::async_runtime::spawn_blocking(move || crate::google_sync::access_for_agent(&a.state::<Storage>(), &agent)).await.unwrap_or_default();
                send_frame(serde_json::json!({ "type": "answer", "id": id, "text": text }));
            });
        }
        // The phone app (phone.rs): its tasks, agents and
        // taps, answered with JSON. Off the socket's loop.
        "phone" => {
            let id = frame.get("id").and_then(|v| v.as_str()).unwrap_or("").to_string();
            // Sealed between the phone and this Mac (phone_e2e.rs);
            // one that is not is from before and pairs again.
            let sealed = frame.get("sealed").cloned().filter(|v| v.is_object());
            if id.is_empty() {
                return;
            }
            // The phone asked to see the answer word by word:
            // its parts go back under this id, sealed.
            let stream = (frame.get("stream").and_then(|v| v.as_bool()) == Some(true)).then(|| id.clone());
            let app = app.clone();
            tauri::async_runtime::spawn(async move {
                let text = match sealed {
                    Some(s) => crate::phone::answer_sealed_streamed(&app, &s, stream).await,
                    None => serde_json::json!({ "error": crate::phone_e2e::PAIR_AGAIN, "repair": true }).to_string(),
                };
                send_frame(serde_json::json!({ "type": "answer", "id": id, "text": text }));
            });
        }
        // Talk on the phone (phone_talk.rs): its setup, a
        // tool call, or the finished conversation. Tools wait on models and
        // agents, so on a blocking thread, never on the socket's loop.
        "talk" => {
            let id = frame.get("id").and_then(|v| v.as_str()).unwrap_or("").to_string();
            let op = frame.get("op").and_then(|v| v.as_str()).unwrap_or("").to_string();
            let args = frame.get("args").cloned().unwrap_or_else(|| serde_json::json!({}));
            if id.is_empty() || op.is_empty() {
                return;
            }
            let app = app.clone();
            tauri::async_runtime::spawn(async move {
                let text = tauri::async_runtime::spawn_blocking(move || crate::phone_talk::answer(&app, &op, &args)).await.unwrap_or_default();
                send_frame(serde_json::json!({ "type": "answer", "id": id, "text": text }));
            });
        }
        // An agent on Jelly's cloud link (cloud_link.ts there): one request
        // the local socket would answer, with that agent's switches. Off the
        // socket's loop, on a blocking thread.
        "mcp" => {
            let id = frame.get("id").and_then(|v| v.as_str()).unwrap_or("").to_string();
            // "cloud:<grant id>", with its grant's name and row: never one
            // of this Mac's own apps.
            let client = crate::mcp_clients::cloud_client(
                frame.get("client").and_then(|v| v.as_str()).unwrap_or(""),
                frame.get("name").and_then(|v| v.as_str()).unwrap_or(""),
                frame.get("app").and_then(|v| v.as_str()).unwrap_or(""),
            );
            let grant = frame.get("client").and_then(|v| v.as_str()).and_then(|c| c.strip_prefix("cloud:")).unwrap_or("").to_string();
            let sealed = frame.get("sealed").cloned().filter(|v| v.is_object());
            let plain_req = frame.get("req").cloned().unwrap_or_else(|| serde_json::json!({}));
            let asked: crate::agent_apps::Perms = frame.get("perms").cloned().and_then(|p| serde_json::from_value(p).ok()).unwrap_or(crate::agent_apps::Perms { tasks: false, memory: false, handback: false });
            if id.is_empty() {
                return;
            }
            let app = app.clone();
            tauri::async_runtime::spawn(async move {
                let a = app.clone();
                let (text, unknown) = tauri::async_runtime::spawn_blocking(move || {
                    let refuse = |e: &str| (serde_json::json!({ "ok": false, "error": e }).to_string(), false);
                    let storage = a.state::<Storage>();
                    if !crate::features::enabled(&storage, "cloud_link") {
                        return refuse("Smart Jelly's cloud link is switched off for this account.");
                    }
                    // A hand-in that waited while this Mac slept, sealed to
                    // its key (phone_e2e.rs, mac_seal.ts on the Worker).
                    let req = match sealed {
                        Some(s) => match crate::phone_e2e::mac_key().ok().and_then(|k| crate::phone_e2e::open_sealed_to_mac(&k, &s)) {
                            Some(r) => r,
                            None => return refuse("Smart Jelly could not open that hand-in. Hand it in again."),
                        },
                        None => plain_req,
                    };
                    // This Mac's own switches for the agent, never wider
                    // than the line's.
                    let (perms, unknown) = match crate::agent_apps::cloud_switches(&storage, &grant) {
                        crate::agent_apps::CloudSwitches::Revoked => return refuse("This app was disconnected from Smart Jelly. Connect it again to use it."),
                        crate::agent_apps::CloudSwitches::Known(p) => (crate::agent_apps::Perms { tasks: p.tasks && asked.tasks, memory: p.memory && asked.memory, handback: p.handback && asked.handback }, false),
                        crate::agent_apps::CloudSwitches::New => (asked, true),
                    };
                    (crate::mcp_socket::answer_cloud(&a, &client, perms, req).to_string(), unknown)
                })
                    .await
                    .unwrap_or_else(|_| (serde_json::json!({ "ok": false, "error": "Smart Jelly could not answer that just now." }).to_string(), false));
                send_frame(serde_json::json!({ "type": "answer", "id": id, "text": text }));
                // An agent let in a moment ago: this Mac reads it now.
                if unknown {
                    let _ = crate::agent_apps::refresh_cloud_grants(&app).await;
                }
            });
        }
        "cloud_grants_changed" => {
            let app = app.clone();
            tauri::async_runtime::spawn(async move {
                let _ = crate::agent_apps::refresh_cloud_grants(&app).await;
            });
        }
        // The phones the line keeps: a new one as it pairs, the whole list
        // at hello and after a removal (phone_e2e.rs adds only a phone that
        // saw this Mac's code).
        "phone_paired" | "phones" => {
            let full = frame.get("type").and_then(|t| t.as_str()) == Some("phones");
            let listed: Vec<serde_json::Value> = if full {
                frame.get("devices").and_then(|d| d.as_array()).cloned().unwrap_or_default()
            } else {
                frame.get("device").cloned().into_iter().collect()
            };
            let app = app.clone();
            tauri::async_runtime::spawn_blocking(move || {
                let storage = app.state::<Storage>();
                if crate::phone_e2e::reconcile(&storage, &listed, full, crate::jobs::now_ms()) {
                    let _ = app.emit("phone-devices-changed", ());
                    // The line learns this computer's phones again, so a
                    // phone just paired asks this computer.
                    tell_phones(&storage);
                }
            });
        }
        "thread_changed" => pull_thread(app.clone()),
        "agent" => crate::agents::on_frame(app, &frame),
        "agent_event" => crate::agents::pull_events(app.clone()),
        // An agent's coding job: start, push, discard or stop (coding.rs).
        "code_start" | "code_push" | "code_discard" | "code_stop" => crate::coding::on_frame(app, &frame),
        "browser_open" => {
            if let Some(id) = frame.get("agent_id").and_then(|v| v.as_str()) {
                crate::agent_browser::on_open(app, id.to_string());
            }
        }
        "browser_close" => {
            if let Some(id) = frame.get("agent_id").and_then(|v| v.as_str()) {
                crate::agent_browser::on_close(id.to_string());
            }
        }
        "task" => {
            if let Some(task) = frame.get("task") {
                app.state::<Storage>().set_string_setting(TASK_KEY, &task.to_string());
                let _ = app.emit("line-task-changed", task.clone());
                pull_pages(app.clone());
            }
        }
        "ping" => {
            send_frame(serde_json::json!({ "type": "pong" }));
        }
        _ => {}
    }
}

/// What an agent read through this Mac, kept against the work Dream handed
/// it (the Dream page's context). After the
/// answer went, on a blocking thread: never in the socket's way.
fn note_agent_read(app: &AppHandle, agent: Option<String>, kind: crate::dream_work::ReadKind, asked: String, answer: String) {
    let app = app.clone();
    tauri::async_runtime::spawn_blocking(move || crate::dream_work::note_read(&app.state::<Storage>(), agent.as_deref(), kind, &asked, &answer, crate::jobs::now_ms()));
}

/// An Ask Jelly answer as a text bubble: no markdown, no citations, one
/// paragraph or a few short lines, cut at a sensible length.
pub fn for_imessage(answer: &str) -> String {
    let mut out = String::new();
    for raw in answer.lines() {
        let mut line = raw.trim().to_string();
        if line.is_empty() {
            if !out.ends_with("\n\n") && !out.is_empty() {
                out.push('\n');
            }
            continue;
        }
        line = line.trim_start_matches('#').trim().to_string();
        if let Some(rest) = line.strip_prefix("- ").or_else(|| line.strip_prefix("* ")) {
            line = format!("• {rest}");
        }
        line = line.replace("**", "").replace("__", "").replace('`', "");
        // "[1]" / "[source 2]" style citations mean nothing on a phone.
        let mut cleaned = String::new();
        let mut depth = 0;
        for ch in line.chars() {
            match ch {
                '[' => depth += 1,
                ']' if depth > 0 => depth -= 1,
                _ if depth == 0 => cleaned.push(ch),
                _ => {}
            }
        }
        out.push_str(cleaned.trim_end());
        out.push('\n');
    }
    let out = out.trim().to_string();
    if out.chars().count() > 1_400 {
        let mut cut: String = out.chars().take(1_399).collect();
        cut.push('…');
        cut
    } else {
        out
    }
}

/// Fetches what is new in the thread, unseals it, keeps the last 300.
fn pull_thread(app: AppHandle) {
    tauri::async_runtime::spawn(async move {
        let Some(token) = crate::backend::session_token() else { return };
        let Ok(key) = data_key() else { return };
        // What waited to go up goes first.
        flush_outbox(&app, &token).await;
        let storage = app.state::<Storage>();
        let mut have = load_thread(&storage);
        #[derive(Deserialize)]
        struct Row {
            id: String,
            dir: String,
            blob: String,
            at: String,
        }
        #[derive(Deserialize)]
        struct Body {
            messages: Vec<Row>,
        }
        let mut added = 0;
        // Page by page from a cursor a little before the newest row here,
        // so rows stamped the same moment aren't skipped; ids here are
        // dropped (continuity research, 2026-11-27).
        for _page in 0..PULL_PAGES {
            let mut url = format!("{}/v1/line/thread", crate::backend::proxy_base_public());
            if let Some(s) = pull_cursor(&have) {
                url.push_str(&format!("?since={}", urlencode(&s)));
            }
            let Ok(res) = client().get(url).bearer_auth(&token).send().await else { break };
            if !res.status().is_success() {
                break;
            }
            let Ok(body) = res.json::<Body>().await else { break };
            let full = body.messages.len() >= PULL_PAGE;
            let mut new_here = 0;
            for r in body.messages {
                if have.iter().any(|m| m.id == r.id) {
                    continue;
                }
                let Some(v) = unseal(&key, &r.blob) else { continue };
                let text = v.get("text").and_then(|t| t.as_str()).unwrap_or("").to_string();
                have.push(ThreadMessage { id: r.id, dir: r.dir, text, at: r.at });
                new_here += 1;
            }
            have.sort_by(|a, b| a.at.cmp(&b.at));
            added += new_here;
            if !full || new_here == 0 {
                break;
            }
        }
        if added > 0 {
            have.sort_by(|a, b| a.at.cmp(&b.at));
            let start = have.len().saturating_sub(THREAD_KEEP);
            let keep = &have[start..];
            storage.set_string_setting(THREAD_KEY, &serde_json::to_string(keep).unwrap_or_else(|_| "[]".into()));
            let _ = app.emit("line-thread-changed", ());
            println!("[line] thread: {added} new message(s)");
        }
        // What reached the thread another way (answered in the cloud while
        // this Mac slept), and on the first pull every earlier phone chat,
        // goes into the chat list here.
        let copied = copy_thread_to_chats(&storage);
        if copied > 0 {
            let _ = app.emit("chats-changed", ());
            println!("[line] {copied} phone message(s) kept in chats");
        }
    });
}

/// The server returns this many rows a page.
const PULL_PAGE: usize = 200;
const PULL_PAGES: usize = 10;

/// Where the next read of the thread starts: five seconds before the
/// newest row here (pure, for the tests).
fn pull_cursor(have: &[ThreadMessage]) -> Option<String> {
    let last = have.iter().map(|m| m.at.as_str()).max()?;
    let t = chrono::DateTime::parse_from_rfc3339(last).ok()?;
    Some((t - chrono::Duration::seconds(5)).with_timezone(&chrono::Utc).to_rfc3339_opts(chrono::SecondsFormat::Millis, true))
}

/// "Always allow" kept from a chat, or a connector that now wants a
/// sign-in: the Connectors tab shows it at once.
fn ask_changes_list(answer: &str) -> bool {
    answer == "kept" || answer.starts_with("NEEDS_SIGN_IN")
}

#[cfg(test)]
mod tests {
    use super::*;
    use x25519_dalek::StaticSecret;

    /// A phone Talk goes into the phone's thread in order, theirs "in" and
    /// Jelly's "out", after what was there; its rows are already in a chat
    /// (its voice conversation), so the copy into chats leaves them out and
    /// the chat list shows it once.
    #[test]
    fn a_phone_talk_reaches_the_thread_in_order_and_the_chats_once() {
        let turns = vec![("user".to_string(), "What's due today?".to_string()), ("jelly".to_string(), "Two things.".to_string()), ("user".to_string(), "Thanks".to_string())];
        let now = chrono::DateTime::parse_from_rfc3339("2026-11-27T05:00:00.000Z").unwrap().with_timezone(&chrono::Utc);
        let rows = talk_rows(&turns, now, |t| format!("sealed:{t}"));
        let dirs: Vec<&str> = rows.iter().map(|r| r["dir"].as_str().unwrap()).collect();
        assert_eq!(dirs, vec!["in", "out", "in"]);
        let ats: Vec<&str> = rows.iter().map(|r| r["at"].as_str().unwrap()).collect();
        assert!(ats.windows(2).all(|w| w[0] < w[1]), "{ats:?}");
        assert_eq!(rows[1]["blob"], "sealed:Two things.");

        let storage = Storage::in_memory_for_tests();
        let thread: Vec<ThreadMessage> = rows
            .iter()
            .zip(&turns)
            .map(|(r, (_, text))| ThreadMessage { id: r["id"].as_str().unwrap().into(), dir: r["dir"].as_str().unwrap().into(), text: text.clone(), at: r["at"].as_str().unwrap().into() })
            .collect();
        storage.set_string_setting(THREAD_KEY, &serde_json::to_string(&thread).unwrap());
        let ids: Vec<String> = thread.iter().map(|m| m.id.clone()).collect();
        mark_in_chat(&storage, &ids);
        crate::agent::keep_phone_conversation(&storage, 1_000, &turns);
        assert_eq!(copy_thread_to_chats(&storage), 0, "already in the chat list as its voice conversation");
        assert_eq!(storage.list_chats(10).len(), 1);
        assert_eq!(thread_for_phone(&storage, 40).len(), 3, "and in the phone's thread");
    }

    /// The thread's next read starts a little before the newest row here
    /// (continuity research, 2026-11-27).
    #[test]
    fn the_thread_is_read_from_a_little_before_the_newest_row() {
        let m = |id: &str, at: &str| ThreadMessage { id: id.into(), dir: "in".into(), text: "x".into(), at: at.into() };
        assert_eq!(pull_cursor(&[]), None);
        // The newest row, not the last in the list, and five seconds before
        // it, so rows the server stamped that same moment aren't skipped.
        let have = vec![m("a", "2026-11-27T10:00:09.000Z"), m("b", "2026-11-27T10:00:03.000Z")];
        assert_eq!(pull_cursor(&have).as_deref(), Some("2026-11-27T10:00:04.000Z"));
    }

    #[test]
    fn rows_that_did_not_go_up_wait_in_order_and_are_capped() {
        let storage = Storage::in_memory_for_tests();
        let row = |id: &str| serde_json::json!({ "id": id, "dir": "in", "blob": "sealed" });
        to_outbox(&storage, vec![vec![row("1"), row("2")], vec![]]);
        to_outbox(&storage, vec![vec![row("3")]]);
        let waiting = outbox_rows(&storage);
        assert_eq!(waiting.len(), 2, "an empty batch is not kept");
        assert_eq!(waiting[0][1]["id"], "2");
        assert_eq!(waiting[1][0]["id"], "3");
        to_outbox(&storage, (0..OUTBOX_MAX + 5).map(|i| vec![row(&i.to_string())]).collect());
        let waiting = outbox_rows(&storage);
        assert_eq!(waiting.len(), OUTBOX_MAX);
        assert_eq!(waiting.last().unwrap()[0]["id"], (OUTBOX_MAX + 4).to_string());
    }

    #[test]
    fn this_computers_line_id_is_made_once_and_kept() {
        let storage = Storage::in_memory_for_tests();
        let id = device_id(&storage);
        assert!(valid_device_id(&id), "{id}");
        assert_eq!(device_id(&storage), id);
        assert!(!valid_device_id("short"));
        assert!(!valid_device_id("has space in it"));
    }

    /// The phone's conversation shows in the Mac's chats:
    /// one chat per stretch without a three-hour gap, named by its first
    /// question, each message once, and what a phone question already put
    /// in its chat is not copied again.
    #[test]
    fn phone_messages_are_kept_in_the_macs_chats_once() {
        let storage = Storage::in_memory_for_tests();
        let m = |id: &str, dir: &str, text: &str, at: &str| ThreadMessage { id: id.into(), dir: dir.into(), text: text.into(), at: at.into() };
        let thread = vec![
            m("1", "in", "What is due today?", "2026-11-27T04:00:00.000Z"),
            m("2", "out", "Two things wait on you.", "2026-11-27T04:00:01.000Z"),
            m("3", "in", "And tomorrow?", "2026-11-27T04:30:00.000Z"),
            m("4", "out", "Nothing yet.", "2026-11-27T04:30:01.000Z"),
            m("5", "in", "Draft the reply to Sinead", "2026-11-27T10:00:00.000Z"),
            m("6", "out", "Here is a draft.", "2026-11-27T10:00:01.000Z"),
            m("7", "in", "Already in a chat", "2026-11-27T10:01:00.000Z"),
        ];
        storage.set_string_setting(THREAD_KEY, &serde_json::to_string(&thread).unwrap());
        mark_in_chat(&storage, &["7".to_string()]);
        assert_eq!(copy_thread_to_chats(&storage), 6);
        let chats = storage.list_chats(10);
        assert_eq!(chats.len(), 2, "a six-hour gap starts a new chat");
        let titles: Vec<&str> = chats.iter().map(|c| c.title.as_str()).collect();
        assert!(titles.contains(&"What is due today?") && titles.contains(&"Draft the reply to Sinead"), "{titles:?}");
        let morning = chats.iter().find(|c| c.title == "What is due today?").unwrap();
        let said: Vec<String> = storage.get_session_turns(&morning.id).into_iter().map(|t| format!("{}: {}", t.speaker, t.text)).collect();
        assert_eq!(said, vec!["user: What is due today?", "jelly: Two things wait on you.", "user: And tomorrow?", "jelly: Nothing yet."]);
        assert_eq!(copy_thread_to_chats(&storage), 0, "nothing is copied twice");
    }

    /// The Worker's side of `wrap`, here only to prove the format.
    fn unwrap(wrapped: &str, wrap_private: &StaticSecret) -> Result<[u8; 32], String> {
        let raw = B64.decode(wrapped).map_err(|e| e.to_string())?;
        if raw.len() < 1 + 32 + 12 + 16 || raw[0] != VERSION {
            return Err("not a wrapped key".into());
        }
        let eph_public = PublicKey::from(<[u8; 32]>::try_from(&raw[1..33]).unwrap());
        let wrap_public = PublicKey::from(wrap_private);
        let shared = wrap_private.diffie_hellman(&eph_public);
        let mut salt = [0u8; 64];
        salt[..32].copy_from_slice(eph_public.as_bytes());
        salt[32..].copy_from_slice(wrap_public.as_bytes());
        let mut okm = [0u8; 32];
        Hkdf::<Sha256>::new(Some(&salt), shared.as_bytes()).expand(WRAP_INFO, &mut okm).unwrap();
        let plain = Aes256Gcm::new(Key::<Aes256Gcm>::from_slice(&okm))
            .decrypt(Nonce::from_slice(&raw[33..45]), &raw[45..])
            .map_err(|_| "does not open".to_string())?;
        <[u8; 32]>::try_from(plain.as_slice()).map_err(|_| "wrong length".into())
    }

    #[test]
    fn the_wrapped_key_opens_only_with_the_matching_private_half() {
        let wrap_private = StaticSecret::random_from_rng(rand::rngs::OsRng);
        let wrap_public = PublicKey::from(&wrap_private).to_bytes();
        let mut data_key = [0u8; 32];
        rand::rngs::OsRng.fill_bytes(&mut data_key);
        let wrapped = wrap(&data_key, &wrap_public);
        let raw = B64.decode(&wrapped).unwrap();
        assert_eq!(raw.len(), 1 + 32 + 12 + 32 + 16);
        assert_eq!(raw[0], VERSION);
        assert_eq!(unwrap(&wrapped, &wrap_private).unwrap(), data_key);
        // Two wraps of the same key differ (fresh ephemeral + nonce) and both open.
        let again = wrap(&data_key, &wrap_public);
        assert_ne!(again, wrapped);
        assert_eq!(unwrap(&again, &wrap_private).unwrap(), data_key);
        // Another server's key does not open it; nor does a flipped byte.
        let other = StaticSecret::random_from_rng(rand::rngs::OsRng);
        assert!(unwrap(&wrapped, &other).is_err());
        let mut bent = raw.clone();
        bent[50] ^= 1;
        assert!(unwrap(&B64.encode(bent), &wrap_private).is_err());
        // The wrapped blob never contains the key itself.
        assert!(!raw.windows(32).any(|w| w == data_key));
    }

    /// The cross-language check (jellysync-proxy/scripts/line-crosscheck.mjs):
    /// with `JELLY_LINE_TEST_PUBLIC` set to a wrap public key, prints a
    /// wrapped copy of a known data key for the Worker's `unwrapDataKey`
    /// to open. Does nothing in an ordinary run.
    #[test]
    fn prints_a_wrapped_key_for_the_worker_to_open() {
        let Ok(public_b64) = std::env::var("JELLY_LINE_TEST_PUBLIC") else { return };
        let public = decode_public(&public_b64).expect("a 32-byte base64 public key");
        let data_key: [u8; 32] = core::array::from_fn(|i| i as u8);
        println!("WRAPPED={}", wrap(&data_key, &public));
    }

    #[test]
    fn a_sealed_row_opens_with_the_key_and_hides_its_text() {
        let mut key = [0u8; 32];
        rand::rngs::OsRng.fill_bytes(&mut key);
        let blob = seal_text(&key, "the coaching fee by Friday");
        let raw = B64.decode(&blob).unwrap();
        assert_eq!(raw.len(), 12 + r#"{"text":"the coaching fee by Friday"}"#.len() + 16);
        assert!(!String::from_utf8_lossy(&raw).contains("coaching"));
        assert_eq!(unseal(&key, &blob).unwrap()["text"], "the coaching fee by Friday");
        let mut other = [0u8; 32];
        rand::rngs::OsRng.fill_bytes(&mut other);
        assert!(unseal(&other, &blob).is_none());
        assert!(unseal(&key, "bm90IGEgYmxvYg==").is_none());
    }

    #[test]
    fn an_answer_becomes_a_text_bubble() {
        let a = "## What you promised\n\n- **The coaching fee** by Friday [1]\n- A look at his `launch video` cut [source 2]\n\nAnything else?";
        // Paragraph breaks stay (they read well in a bubble); markdown and citations go.
        assert_eq!(for_imessage(a), "What you promised\n\n• The coaching fee by Friday\n• A look at his launch video cut\n\nAnything else?");
        assert_eq!(for_imessage("   "), "");
        let long = "x".repeat(2_000);
        assert_eq!(for_imessage(&long).chars().count(), 1_400);
    }

    #[test]
    fn the_snapshot_reads_the_small_tables_and_counts_them() {
        let storage = Storage::in_memory_for_tests();
        let snap = snapshot(&storage, crate::jobs::now_ms());
        // An empty memory: empty tables, zero counts, and nothing panics.
        assert_eq!(snap.counts, SyncCounts::default());
        assert!(snap.people.is_empty() && snap.loops.is_empty() && snap.meetings.is_empty() && snap.notes.is_empty() && snap.procedures.is_empty());
        assert_eq!(cut("abcdef".into(), 3), "abc\n[cut]");
    }

    #[test]
    fn a_card_is_checked_and_sealed_and_its_number_never_shows() {
        assert!(luhn_ok("4111111111111111"));
        assert!(!luhn_ok("4111111111111112"));
        assert_eq!(card_brand("4111111111111111"), "visa");
        assert_eq!(card_brand("5500000000000004"), "mastercard");
        assert_eq!(card_brand("2221000000000009"), "mastercard");
        assert_eq!(card_brand("378282246310005"), "amex");
        assert_eq!(card_brand("6076500000000009"), "rupay");
        assert_eq!(normalise_expiry("8/29"), Some("08/29".into()));
        assert_eq!(normalise_expiry("08/2029"), Some("08/29".into()));
        assert_eq!(normalise_expiry("13/29"), None);
        assert_eq!(normalise_expiry("01/20"), None, "the past");
        let mut key = [0u8; 32];
        rand::rngs::OsRng.fill_bytes(&mut key);
        let v = prepare_card(&key, "Sample Holder", "4111 1111 1111 1111", "08/29", "123", "Flat 4, Example Road", 5000, 25000).unwrap();
        assert_eq!(v["brand"], "visa");
        assert_eq!(v["last4"], "1111");
        assert_eq!(v["cap_purchase"], 500_000);
        assert_eq!(v["cap_month"], 2_500_000);
        assert!(!v.to_string().contains("4111111111111111"));
        let open = unseal(&key, v["blob"].as_str().unwrap()).unwrap();
        assert_eq!(open["number"], "4111111111111111");
        assert_eq!(open["exp"], "08/29");
        assert!(prepare_card(&key, "N", "4111111111111112", "08/29", "123", "", 5000, 25000).is_err());
        assert!(prepare_card(&key, "N", "4111111111111111", "08/29", "12", "", 5000, 25000).is_err());
        assert!(prepare_card(&key, "N", "4111111111111111", "08/29", "123", "", 30000, 25000).is_err(), "month below purchase");
    }

    #[test]
    fn a_build_without_a_public_key_refuses_to_link() {
        assert!(decode_public("").is_none());
        assert!(decode_public("bm90IGEga2V5").is_none(), "wrong length");
        let good = B64.encode([7u8; 32]);
        assert_eq!(decode_public(&good), Some([7u8; 32]));
    }
}
