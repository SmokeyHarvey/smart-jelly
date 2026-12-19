//! Smart Jelly on your phone with no server (the open build), over the
//! home Wi-Fi. Owner, 2026-12-12: yes to phone access for the open build
//! over home Wi-Fi.
//!
//! The hosted phone asks the Worker, and the Worker relays sealed frames to
//! this Mac (phone.rs). With no server this Mac is the relay: it serves the
//! same phone page and the same /v1/phone/* routes the page calls, on a
//! port of its own on the local network. What the phone asks and what this
//! Mac answers stays sealed between them exactly as on the relay
//! (phone_e2e.rs), so the page itself is unchanged. `phone_page/` keeps a
//! copy of it (jellysync-proxy src/phone_app.html and
//! src/phone_e2e_client.html; copy them again to refresh it) and two small
//! scripts put in front of it: `subtle_shim.js`, the sealing's crypto for a
//! plain http page, and `lan.js`, which moves the page to this Mac's
//! Bonjour name when the phone can find it.
//!
//! Pairing is the hosted one: the QR carries this Mac's key and a one-time
//! pairing key, the phone shows four numbers, the person types them in
//! Settings and presses Allow (phone.rs `phone_confirm`). Owner,
//! 2026-11-26: the code is shown on one screen and typed on the other.
//!
//! Safety:
//! - only the local network: a peer outside private, link-local or
//!   loopback addresses is dropped before anything is read, and a Host
//!   that is not this Mac's address or name is refused (no DNS rebinding);
//! - every route but the page and its pictures needs the phone's token, and
//!   what it asks opens only with its key, once (phone_e2e.rs);
//! - pairing tries and failed tries are limited per address;
//! - nothing listens unless a code shows or a phone is paired.
//!
//! Left out, as they need the server: talking on the phone, notifications
//! and taps kept while this Mac is off. Photos and files come sealed like
//! every question (`lan.js` seals what the page sends to /v1/phone/upload),
//! are kept here for an hour, and are read on this Mac as the hosted ones
//! are (phone.rs `read_given`); one sent open is refused.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use base64::engine::general_purpose::URL_SAFE_NO_PAD as B64U;
use base64::Engine as _;
use hkdf::hmac::{Hmac, Mac as _};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tauri::{AppHandle, Manager};

use crate::phone::{PhoneDevice, PhonePairing};
use crate::phone_e2e::Device;
use crate::storage::Storage;

/// The page's own scheme: the home network has no certificates.
const HTTP: &str = "http://";
/// The first port tried; the one taken is kept, so a phone's address stays.
const FIRST_PORT: u16 = 47390;
const PORT_KEY: &str = "phone_lan_port";
/// Which of the phones in phone_e2e.rs paired over the Wi-Fi.
const IDS_KEY: &str = "phone_lan_devices";
const SEEN_KEY: &str = "phone_lan_used";
/// A code shows for ten minutes, as the hosted one does.
const PAIR_MS: i64 = 10 * 60_000;
const MAX_PHONES: usize = 5;
const HEAD_MAX: usize = 16 * 1024;
/// A sealed request is at most 40,000 characters (phone.ts sealedFrom).
const BODY_MAX: usize = 96 * 1024;
const MAX_CONNECTIONS: usize = 24;
/// Failed tries from one address before it waits.
const FAILS_MAX: usize = 20;
/// Pairing tries from anywhere in that time.
const CLAIMS_MAX: usize = 10;
const TRIES_WINDOW_MS: i64 = 10 * 60_000;
/// Pictures for the phone are kept as long as phone.rs uses them again.
const OUT_KEEP_MS: i64 = 20 * 60 * 60 * 1000;
const OUT_MAX_BYTES: usize = 64 * 1024 * 1024;
/// A sealed photo or file: the page's 10 MB, in base64 twice over, read
/// only from a phone already allowed here.
const UPLOAD_BODY_MAX: usize = 20 * 1024 * 1024;
/// The largest photo or file kept, as the page allows (phone_app.html FILE_MAX).
const GIVEN_MAX: usize = 10 * 1024 * 1024;
/// Photos and files are kept this long for the message that names them.
const GIVEN_KEEP_MS: i64 = 60 * 60_000;
const GIVEN_MAX_BYTES: usize = 64 * 1024 * 1024;

const PAGE_HTML: &str = include_str!("phone_page/phone_app.html");
const E2E_HTML: &str = include_str!("phone_page/phone_e2e_client.html");
const SHIM_JS: &str = include_str!("phone_page/subtle_shim.js");
const LAN_JS: &str = include_str!("phone_page/lan.js");
const ICON_180: &[u8] = include_bytes!("phone_page/phone-icon-180.png");
const ICON_192: &[u8] = include_bytes!("phone_page/phone-icon-192.png");
const ICON_512: &[u8] = include_bytes!("phone_page/phone-icon-512.png");
const LOGO: &[u8] = include_bytes!("phone_page/phone-logo-192.png");
const PALE: &[u8] = include_bytes!("phone_page/phone-pale-192.png");

const NOT_ON_NETWORK: &str = crate::os_words::by_os!("This Mac isn't on Wi-Fi or a local network. Connect it, then try again.", "This PC isn't on Wi-Fi or a local network. Connect it, then try again.");
const COULDNT_OPEN: &str = "Smart Jelly couldn't get ready for your phone. Try again in a moment.";
const PHONES_FULL: &str = crate::os_words::by_os!("Five phones are paired already. On your Mac, remove one under Phones, then try again.", "Five phones are paired already. On your PC, remove one under Phones, then try again.");
const CODE_ENDED: &str = crate::os_words::by_os!("That pairing code has expired. Show a new one on your Mac.", "That pairing code has expired. Show a new one on your PC.");
const CANT_PAIR: &str = crate::os_words::by_os!("This page can't pair yet. Close it, then scan a new code from your Mac.", "This page can't pair yet. Close it, then scan a new code from your PC.");
const NOT_PAIRED: &str = crate::os_words::by_os!("This phone is not paired any more. Pair it again from Smart Jelly on your Mac.", "This phone is not paired any more. Pair it again from Smart Jelly on your PC.");
const WAITING: &str = crate::os_words::by_os!("Type the four numbers this phone shows on your Mac, then press Allow.", "Type the four numbers this phone shows on your PC, then press Allow.");
const TOO_MANY: &str = "Too many tries. Wait a few minutes, then try again.";
const NO_FILES: &str = "That photo or file didn't come through. Close this page, open it again, then try again.";
const FILE_TOO_BIG: &str = "That file is too big to send. Send one under 10 MB.";
const FILE_EMPTY: &str = "That file is empty.";
// The open build names the app that does it, never an account (owner, 2026-12-13).
const NEEDS_ACCOUNT: &str = if crate::own_ai::OPEN_BUILT { "Smart Jelly, the app from our website, does this. Everything else works over Wi-Fi." } else { "This needs a Smart Jelly account. Everything else works over Wi-Fi." };
const BUSY: &str = crate::os_words::by_os!("Your Mac is busy. Try again in a moment.", "Your PC is busy. Try again in a moment.");
const WENT_WRONG: &str = "Something went wrong. Try again in a moment.";
const PICTURE_GONE: &str = "That picture isn't here any more. Pull down to see the latest.";

// ---- what is running ------------------------------------------------------------------

struct Running {
    stop: Arc<AtomicBool>,
    port: u16,
}

static RUNNING: Mutex<Option<Running>> = Mutex::new(None);

/// The code showing in Settings, and until when.
struct Pairing {
    code: String,
    until: i64,
}

static PAIRING: Mutex<Option<Pairing>> = Mutex::new(None);
/// This Mac's Bonjour name, without ".local", read when the listener opens.
static NAME: Mutex<Option<String>> = Mutex::new(None);
static TRIES: Mutex<Tries> = Mutex::new(Tries { fails: Vec::new(), claims: Vec::new() });
static OPEN_CONNECTIONS: AtomicUsize = AtomicUsize::new(0);

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn now() -> i64 {
    crate::jobs::now_ms()
}

// ---- the phones paired over the Wi-Fi ----------------------------------------------------

fn lan_ids(storage: &Storage) -> Vec<String> {
    serde_json::from_str(&storage.get_string_setting(IDS_KEY, "[]")).unwrap_or_default()
}

fn save_ids(storage: &Storage, ids: &[String]) {
    storage.set_string_setting(IDS_KEY, &serde_json::to_string(ids).unwrap_or_else(|_| "[]".into()));
}

/// The phones that paired here over the Wi-Fi, waiting or allowed.
pub fn lan_devices(storage: &Storage) -> Vec<Device> {
    let ids = lan_ids(storage);
    crate::phone_e2e::devices(storage).into_iter().filter(|d| ids.contains(&d.id)).collect()
}

fn forget(storage: &Storage, id: &str) {
    crate::phone_e2e::forget_device(storage, id);
    let mut ids = lan_ids(storage);
    ids.retain(|x| x != id);
    save_ids(storage, &ids);
}

/// When each phone last asked, written at most once a minute.
fn seen(storage: &Storage, id: &str, at: i64) {
    static WRITTEN: Mutex<Option<HashMap<String, i64>>> = Mutex::new(None);
    {
        let mut w = lock(&WRITTEN);
        let map = w.get_or_insert_with(HashMap::new);
        if map.get(id).is_some_and(|t| at - t < 60_000) {
            return;
        }
        map.insert(id.to_string(), at);
    }
    let mut all: HashMap<String, i64> = serde_json::from_str(&storage.get_string_setting(SEEN_KEY, "{}")).unwrap_or_default();
    let ids = lan_ids(storage);
    all.retain(|k, _| ids.contains(k));
    all.insert(id.to_string(), at);
    storage.set_string_setting(SEEN_KEY, &serde_json::to_string(&all).unwrap_or_else(|_| "{}".into()));
}

// ---- the phone's token ----------------------------------------------------------------

/// The token the page sends with every request: the phone's id and a secret
/// made here from its pair key, so nothing more is kept. It alone opens
/// nothing private: what the phone asks is sealed with its own key.
fn token_for(dev: &Device) -> Option<String> {
    let key = B64U.decode(dev.pair_key.as_bytes()).ok()?;
    let mut mac = <Hmac<Sha256> as hkdf::hmac::Mac>::new_from_slice(&key).ok()?;
    mac.update(b"jelly-lan-token-v1|");
    mac.update(dev.id.as_bytes());
    Some(format!("d_{}.{}", dev.id, B64U.encode(mac.finalize().into_bytes())))
}

/// The phone a request's `authorization` names, when its token is right.
fn device_for(list: &[Device], authorization: &str) -> Option<Device> {
    let token = authorization.trim().strip_prefix("Bearer ").unwrap_or("").trim();
    let rest = token.strip_prefix("d_")?;
    let (id, secret) = rest.rsplit_once('.')?;
    let dev = list.iter().find(|d| d.id == id)?;
    let given = B64U.decode(secret.as_bytes()).ok()?;
    let key = B64U.decode(dev.pair_key.as_bytes()).ok()?;
    let mut mac = <Hmac<Sha256> as hkdf::hmac::Mac>::new_from_slice(&key).ok()?;
    mac.update(b"jelly-lan-token-v1|");
    mac.update(dev.id.as_bytes());
    mac.verify_slice(&given).ok()?;
    Some(dev.clone())
}

/// Two strings compared without stopping at the first difference.
fn same(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

// ---- who may connect ----------------------------------------------------------------

/// The home network: private, link-local and this computer. Not shared
/// carrier addresses (100.64/10), which a VPN or a phone carrier uses.
fn is_lan(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => v4.is_private() || v4.is_link_local() || v4.is_loopback(),
        IpAddr::V6(v6) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                return is_lan(IpAddr::V4(v4));
            }
            let s = v6.segments()[0];
            v6.is_loopback() || (s & 0xfe00) == 0xfc00 || (s & 0xffc0) == 0xfe80
        }
    }
}

/// The Host a request names must be this Mac: an address on the home
/// network, or its Bonjour name. A web page elsewhere that points its own
/// name at this Mac is refused.
fn host_ok(host: &str, name: Option<&str>) -> bool {
    let host = host.trim();
    let bare = if let Some(rest) = host.strip_prefix('[') {
        rest.split(']').next().unwrap_or("")
    } else {
        host.rsplit_once(':').map(|(h, port)| if port.chars().all(|c| c.is_ascii_digit()) { h } else { host }).unwrap_or(host)
    };
    if let Ok(ip) = bare.parse::<IpAddr>() {
        return is_lan(ip);
    }
    let bare = bare.trim_end_matches('.').to_ascii_lowercase();
    bare == "localhost" || name.is_some_and(|n| bare == format!("{}.local", n.to_ascii_lowercase()))
}

// ---- tries ----------------------------------------------------------------------------

struct Tries {
    fails: Vec<(IpAddr, i64)>,
    claims: Vec<i64>,
}

impl Tries {
    #[cfg(test)]
    fn new() -> Self {
        Tries { fails: Vec::new(), claims: Vec::new() }
    }

    fn forget_old(&mut self, now: i64) {
        self.fails.retain(|(_, at)| now - at < TRIES_WINDOW_MS);
        self.claims.retain(|at| now - at < TRIES_WINDOW_MS);
    }

    fn blocked(&mut self, ip: IpAddr, now: i64) -> bool {
        self.forget_old(now);
        self.fails.iter().filter(|(i, _)| *i == ip).count() >= FAILS_MAX
    }

    fn failed(&mut self, ip: IpAddr, now: i64) {
        self.fails.push((ip, now));
        let start = self.fails.len().saturating_sub(5_000);
        self.fails.drain(..start);
    }

    fn claim_ok(&mut self, now: i64) -> bool {
        self.forget_old(now);
        if self.claims.len() >= CLAIMS_MAX {
            return false;
        }
        self.claims.push(now);
        true
    }
}

// ---- requests -------------------------------------------------------------------------

struct Request {
    method: String,
    path: String,
    query: String,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
    /// Said to be larger than any request the page makes; not read.
    too_big: bool,
}

impl Request {
    fn header(&self, name: &str) -> &str {
        self.headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str()).unwrap_or("")
    }

    fn param(&self, name: &str) -> String {
        self.query.split('&').filter_map(|kv| kv.split_once('=')).find(|(k, _)| *k == name).map(|(_, v)| v.to_string()).unwrap_or_default()
    }

    fn json(&self) -> Value {
        serde_json::from_slice::<Value>(&self.body).ok().filter(|v| v.is_object()).unwrap_or_else(|| json!({}))
    }
}

/// One HTTP/1.1 request: the head up to 16 KB, a body by its length.
#[cfg(test)]
fn read_request(r: &mut impl Read) -> Result<Request, u16> {
    read_request_with(r, &|_| false)
}

/// The same; `big_ok` says from the head alone whether this request may
/// carry a sealed photo or file (`UPLOAD_BODY_MAX`), so nothing that large
/// is read before the phone's token is known.
fn read_request_with(r: &mut impl Read, big_ok: &dyn Fn(&Request) -> bool) -> Result<Request, u16> {
    let mut buf = Vec::with_capacity(2048);
    let mut chunk = [0u8; 2048];
    let end = loop {
        if let Some(at) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            if at > HEAD_MAX {
                return Err(431);
            }
            break at;
        }
        if buf.len() > HEAD_MAX {
            return Err(431);
        }
        let n = r.read(&mut chunk).map_err(|_| 408u16)?;
        if n == 0 {
            return Err(400);
        }
        buf.extend_from_slice(&chunk[..n]);
    };
    let head = std::str::from_utf8(&buf[..end]).map_err(|_| 400u16)?;
    let mut lines = head.split("\r\n");
    let mut first = lines.next().unwrap_or("").split(' ');
    let (method, target, version) = (first.next().unwrap_or(""), first.next().unwrap_or(""), first.next().unwrap_or(""));
    if method.is_empty() || !target.starts_with('/') || !version.starts_with("HTTP/1.") {
        return Err(400);
    }
    let headers: Vec<(String, String)> = lines.filter_map(|l| l.split_once(':')).map(|(k, v)| (k.trim().to_string(), v.trim().to_string())).collect();
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    let mut req = Request { method: method.to_string(), path: path.to_string(), query: query.to_string(), headers, body: Vec::new(), too_big: false };
    if !req.header("transfer-encoding").is_empty() {
        return Err(411);
    }
    let len: usize = match req.header("content-length") {
        "" => 0,
        n => n.parse().map_err(|_| 400u16)?,
    };
    let max = if len > BODY_MAX && big_ok(&req) { UPLOAD_BODY_MAX } else { BODY_MAX };
    if len > max {
        req.too_big = true;
        return Ok(req);
    }
    let mut body = buf[end + 4..].to_vec();
    while body.len() < len {
        let n = r.read(&mut chunk).map_err(|_| 408u16)?;
        if n == 0 {
            return Err(400);
        }
        body.extend_from_slice(&chunk[..n]);
    }
    body.truncate(len);
    req.body = body;
    Ok(req)
}

/// What a request comes to: an answer here, or a sealed frame for the Mac.
enum Decision {
    Reply { status: u16, kind: &'static str, headers: Vec<(&'static str, String)>, body: Vec<u8> },
    Ask { sealed: Value, stream: bool },
}

fn reply(status: u16, body: Value) -> Decision {
    Decision::Reply { status, kind: "application/json", headers: Vec::new(), body: body.to_string().into_bytes() }
}

fn refuse(status: u16, why: &str) -> Decision {
    reply(status, json!({ "error": why }))
}

/// A request sealed for the Mac, its shape only (phone.ts `sealedFrom`).
fn sealed_from(raw: &Value, dev: &str) -> Option<Value> {
    sealed_up_to(raw, dev, 40_000)
}

/// The same, for a sealed photo or file, which is larger.
fn sealed_upload(raw: &Value, dev: &str) -> Option<Value> {
    sealed_up_to(raw, dev, UPLOAD_BODY_MAX)
}

fn sealed_up_to(raw: &Value, dev: &str, ct_max: usize) -> Option<Value> {
    let f = raw.as_object()?;
    let b64 = |s: &str| s.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
    let epk = f.get("epk")?.as_str()?;
    let ct = f.get("ct")?.as_str()?;
    let seq = f.get("seq")?.as_i64()?;
    let ok = f.get("v")?.as_i64()? == 1 && f.get("dev")?.as_str()? == dev && (0..=9_007_199_254_740_991).contains(&seq) && epk.len() == 87 && b64(epk) && (38..=ct_max).contains(&ct.len()) && b64(ct);
    ok.then(|| json!({ "v": 1, "dev": dev, "seq": seq, "epk": epk, "ct": ct }))
}

/// What the Mac answered, as the phone is told it (phone.ts `macAnswer`).
fn mac_answer(answer: &str) -> (u16, Value) {
    let Ok(v) = serde_json::from_str::<Value>(answer) else { return (502, json!({ "error": WENT_WRONG })) };
    if let Some(e) = v.get("error").and_then(|e| e.as_str()) {
        let mut out = json!({ "error": e, "repair": v.get("repair").and_then(|r| r.as_bool()) == Some(true) });
        if v.get("waiting").and_then(|w| w.as_bool()) == Some(true) {
            out["waiting"] = json!(true);
        }
        return (409, out);
    }
    (200, v)
}

/// Everything about a request that needs no answer from the Mac: who may
/// ask, the page, pairing, and the routes that need the server.
fn decide(storage: &Storage, req: &Request, ip: IpAddr, now: i64, name: Option<&str>, pairing: &mut Option<Pairing>, tries: &mut Tries) -> Decision {
    if !host_ok(req.header("host"), name) {
        return refuse(421, WENT_WRONG);
    }
    if tries.blocked(ip, now) {
        return refuse(429, TOO_MANY);
    }
    let get = req.method == "GET" || req.method == "HEAD";
    let post = req.method == "POST";
    // The page and its pictures: nothing private.
    if get {
        if let Some(d) = page_part(&req.path, name) {
            return d;
        }
    }
    if req.too_big {
        return refuse(413, "That is too big to send.");
    }
    if post && req.path == "/v1/phone/claim" {
        return claim(storage, &req.json(), ip, now, pairing, tries);
    }
    if !req.path.starts_with("/v1/phone/") {
        return refuse(404, "Not found.");
    }
    // Everything else is this phone's own.
    let list = lan_devices(storage);
    let Some(dev) = device_for(&list, req.header("authorization")) else {
        tries.failed(ip, now);
        return refuse(401, NOT_PAIRED);
    };
    match (req.method.as_str(), req.path.as_str()) {
        // A phone waiting for Allow may ask the Mac, which refuses it as
        // waiting: this is how the phone learns it was let in.
        ("POST", "/v1/phone/mac") => {
            let b = req.json();
            let Some(sealed) = sealed_from(b.get("sealed").unwrap_or(&Value::Null), &dev.id) else {
                tries.failed(ip, now);
                return refuse(400, crate::phone_e2e::PAIR_AGAIN);
            };
            if dev.confirmed {
                seen(storage, &dev.id, now);
            }
            Decision::Ask { sealed, stream: b.get("stream").and_then(|v| v.as_bool()) == Some(true) && b.get("queue").and_then(|v| v.as_bool()) != Some(true) }
        }
        ("POST", "/v1/phone/unpair") => {
            forget(storage, &dev.id);
            reply(200, json!({ "ok": true }))
        }
        _ if !dev.confirmed => reply(409, json!({ "error": WAITING, "waiting": true })),
        // A photo or file, sealed by the page for this Mac (lan.js): opened
        // and kept here (`keep_given`); one sent open is refused.
        ("POST", "/v1/phone/upload") => match sealed_upload(req.json().get("sealed").unwrap_or(&Value::Null), &dev.id) {
            Some(sealed) => {
                seen(storage, &dev.id, now);
                Decision::Ask { sealed, stream: false }
            }
            None => refuse(400, NO_FILES),
        },
        ("GET", "/v1/phone/status") => {
            seen(storage, &dev.id, now);
            let name = storage.get_string_setting("user_name", "");
            reply(200, json!({ "name": name.trim(), "email": "", "mac_online": true, "mac_left_at": null, "plan": null, "paired_at": dev.paired_at, "via": "web" }))
        }
        // Asked of the Mac directly, sealed, by the page itself.
        ("GET", "/v1/phone/thread") | ("POST", "/v1/phone/ask") => reply(409, json!({ "error": WENT_WRONG, "use_mac": true })),
        ("GET", "/v1/phone/out") => match take_out(&req.param("id"), now) {
            Some(bytes) => Decision::Reply { status: 200, kind: "application/octet-stream", headers: vec![("Cache-Control", "private, max-age=86400".into())], body: bytes },
            None => refuse(404, PICTURE_GONE),
        },
        _ => refuse(404, NEEDS_ACCOUNT),
    }
}

/// A pairing code traded for the phone's token (phone.ts `/v1/phone/claim`).
/// The phone is added only with this Mac's current code and a bind made
/// with the one-time key from the same QR, and waits for Allow.
fn claim(storage: &Storage, b: &Value, ip: IpAddr, now: i64, pairing: &mut Option<Pairing>, tries: &mut Tries) -> Decision {
    if !tries.claim_ok(now) {
        return refuse(429, TOO_MANY);
    }
    let s = |k: &str| b.get(k).and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
    let open = pairing.as_ref().filter(|p| p.until > now);
    let Some(p) = open else {
        tries.failed(ip, now);
        return refuse(410, CODE_ENDED);
    };
    if !same(&s("code"), &p.code) {
        tries.failed(ip, now);
        return refuse(410, CODE_ENDED);
    }
    if lan_devices(storage).len() >= MAX_PHONES {
        return refuse(409, PHONES_FULL);
    }
    let id = uuid::Uuid::new_v4().simple().to_string();
    let name: String = s("name").chars().filter(|c| !c.is_control()).take(60).collect();
    let row = json!({ "id": id, "name": name, "dev_pub": s("dev_pub"), "bind": s("bind"), "paired_at": now });
    if !crate::phone_e2e::reconcile(storage, &[row], false, now) {
        tries.failed(ip, now);
        return refuse(400, CANT_PAIR);
    }
    let mut ids = lan_ids(storage);
    ids.push(id.clone());
    save_ids(storage, &ids);
    // The code works once, for one phone.
    *pairing = None;
    let Some(token) = crate::phone_e2e::devices(storage).iter().find(|d| d.id == id).and_then(token_for) else {
        forget(storage, &id);
        return refuse(500, WENT_WRONG);
    };
    reply(200, json!({ "token": token, "device_id": id, "name": storage.get_string_setting("user_name", "").trim() }))
}

// ---- the page -------------------------------------------------------------------------

/// The page as this Mac serves it: its version, its scripts' hashes for
/// the CSP (phone_csp.ts), and the two scripts that go before its own.
struct Page {
    html: String,
    csp: String,
    version: String,
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn build_page(name: Option<&str>, port: u16) -> Page {
    let local = name.map(|n| format!("{n}.local"));
    let lan = json!({ "name": local, "port": port, "scheme": HTTP });
    let head = format!("<script>window.JELLY_LAN = {lan};</script>\n<script>{LAN_JS}</script>\n<script>{SHIM_JS}</script>\n{E2E_HTML}");
    let page = PAGE_HTML.replacen("</head>", &format!("{head}</head>"), 1);
    let version = hex(&Sha256::digest(page.as_bytes())[..8]);
    let html = page.replacen("<head>", &format!("<head>\n<meta name=\"jelly-version\" content=\"{version}\">"), 1);
    let mut hashes = Vec::new();
    let mut rest = html.as_str();
    while let Some(at) = rest.find("<script>") {
        let body = &rest[at + 8..];
        let Some(end) = body.find("</script>") else { break };
        hashes.push(format!("'sha256-{}'", base64::engine::general_purpose::STANDARD.encode(Sha256::digest(body[..end].as_bytes()))));
        rest = &body[end..];
    }
    // The Bonjour name may load the logo too: lan.js looks for it that way.
    let probe = local.map(|l| format!(" {HTTP}{l}:{port}")).unwrap_or_default();
    let csp = format!(
        "default-src 'self'; script-src 'self' {}; style-src 'unsafe-inline'; img-src 'self' data: blob:{probe}; connect-src 'self'; media-src 'self' blob: data:; manifest-src 'self'; worker-src 'self'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'",
        hashes.join(" ")
    );
    Page { html, csp, version }
}

fn page_cached(name: Option<&str>, port: u16) -> Arc<Page> {
    static CACHE: Mutex<Option<((Option<String>, u16), Arc<Page>)>> = Mutex::new(None);
    let key = (name.map(str::to_string), port);
    let mut c = lock(&CACHE);
    if let Some((k, p)) = c.as_ref() {
        if *k == key {
            return p.clone();
        }
    }
    let p = Arc::new(build_page(name, port));
    *c = Some((key, p.clone()));
    p
}

fn png(bytes: &'static [u8]) -> Decision {
    Decision::Reply { status: 200, kind: "image/png", headers: vec![("Cache-Control", "public, max-age=86400".into())], body: bytes.to_vec() }
}

fn page_part(path: &str, name: Option<&str>) -> Option<Decision> {
    let port = lock(&RUNNING).as_ref().map(|r| r.port).unwrap_or(FIRST_PORT);
    Some(match path {
        "/" => Decision::Reply { status: 302, kind: "text/plain", headers: vec![("Location", "/m".into())], body: Vec::new() },
        "/m" | "/m/" => {
            let p = page_cached(name, port);
            Decision::Reply {
                status: 200,
                kind: "text/html; charset=utf-8",
                headers: vec![("Content-Security-Policy", p.csp.clone()), ("X-Frame-Options", "DENY".into())],
                body: p.html.clone().into_bytes(),
            }
        }
        "/m/version" => reply(200, json!({ "version": page_cached(name, port).version })),
        "/m/manifest.webmanifest" => Decision::Reply {
            status: 200,
            kind: "application/manifest+json",
            headers: Vec::new(),
            body: json!({
                "name": "Smart Jelly", "short_name": "Smart Jelly",
                "description": "Ask Jelly, see your tasks and approve your agents' work from your phone.",
                "scope": "/m", "display": "standalone", "background_color": "#E9EEFB", "theme_color": "#E9EEFB",
                "icons": [
                    { "src": "/m/icon-192.png", "sizes": "192x192", "type": "image/png", "purpose": "any" },
                    { "src": "/m/icon-512.png", "sizes": "512x512", "type": "image/png", "purpose": "any" },
                    { "src": "/m/icon-512.png", "sizes": "512x512", "type": "image/png", "purpose": "maskable" },
                ],
            })
            .to_string()
            .into_bytes(),
        },
        "/m/icon-180.png" => png(ICON_180),
        "/m/icon-192.png" | "/favicon.ico" => png(ICON_192),
        "/m/icon-512.png" => png(ICON_512),
        "/m/logo.png" => png(LOGO),
        "/m/pale.png" => png(PALE),
        // Outside apps' icons are not kept here: the page draws a letter.
        _ if path.starts_with("/m/") => refuse(404, "Not found."),
        _ => return None,
    })
}

// ---- pictures for the phone ---------------------------------------------------------------

static OUT: Mutex<Vec<(String, Vec<u8>, i64)>> = Mutex::new(Vec::new());

/// A picture sealed for the phone (phone.rs `pictures`), kept here for the
/// phone to fetch, as the server keeps it for the hosted phone.
pub fn keep_out(sealed: Vec<u8>) -> String {
    let id = uuid::Uuid::new_v4().to_string();
    let at = now();
    let mut out = lock(&OUT);
    out.retain(|(_, _, t)| at - t < OUT_KEEP_MS);
    out.push((id.clone(), sealed, at));
    while out.iter().map(|(_, b, _)| b.len()).sum::<usize>() > OUT_MAX_BYTES && out.len() > 1 {
        out.remove(0);
    }
    id
}

fn take_out(id: &str, now: i64) -> Option<Vec<u8>> {
    lock(&OUT).iter().find(|(i, _, t)| i == id && now - t < OUT_KEEP_MS).map(|(_, b, _)| b.clone())
}

// ---- photos and files from the phone ------------------------------------------------------

/// (place "<phone id>/<file id>", bytes, when), as phone.rs names them.
static GIVEN: Mutex<Vec<(String, Vec<u8>, i64)>> = Mutex::new(Vec::new());

/// A photo or file the phone sent sealed (phone.rs op "upload", opened
/// there), kept under that phone for the message that names it. What the
/// page reads back, as the server answers it: its id, name and kind.
pub fn keep_given(dev: &str, args: &Value) -> Result<Value, String> {
    keep_given_at(dev, args, now())
}

fn keep_given_at(dev: &str, args: &Value, at: i64) -> Result<Value, String> {
    let s = |k: &str| args.get(k).and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
    if dev.is_empty() || !dev.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
        return Err(WENT_WRONG.into());
    }
    let data = s("data");
    if data.len() > GIVEN_MAX / 3 * 4 + 8 {
        return Err(FILE_TOO_BIG.into());
    }
    let bytes = B64U.decode(data.trim_end_matches('=').as_bytes()).map_err(|_| NO_FILES.to_string())?;
    if bytes.is_empty() {
        return Err(FILE_EMPTY.into());
    }
    if bytes.len() > GIVEN_MAX {
        return Err(FILE_TOO_BIG.into());
    }
    let name: String = s("name").chars().filter(|c| !c.is_control() && *c != '/' && *c != '\\').take(120).collect();
    let mime: String = s("mime").chars().filter(|c| c.is_ascii_graphic()).take(100).collect();
    // A file id as the server makes one: phone.rs `files_of` takes no other.
    let id = uuid::Uuid::new_v4().to_string();
    let mut given = lock(&GIVEN);
    given.retain(|(_, _, t)| at - t < GIVEN_KEEP_MS);
    given.push((format!("{dev}/{id}"), bytes, at));
    while given.iter().map(|(_, b, _)| b.len()).sum::<usize>() > GIVEN_MAX_BYTES && given.len() > 1 {
        given.remove(0);
    }
    Ok(json!({ "id": id, "name": if name.trim().is_empty() { "file".to_string() } else { name }, "mime": mime }))
}

/// A photo or file the phone sent here, by its place (phone.rs `phone_file`).
pub fn given_file(place: &str) -> Option<Vec<u8>> {
    given_file_at(place, now())
}

fn given_file_at(place: &str, at: i64) -> Option<Vec<u8>> {
    lock(&GIVEN).iter().find(|(p, _, t)| p == place && at - t < GIVEN_KEEP_MS).map(|(_, b, _)| b.clone())
}

// ---- answering ------------------------------------------------------------------------

fn status_text(code: u16) -> &'static str {
    match code {
        200 => "OK",
        302 => "Found",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        408 => "Request Timeout",
        409 => "Conflict",
        410 => "Gone",
        411 => "Length Required",
        413 => "Payload Too Large",
        421 => "Misdirected Request",
        429 => "Too Many Requests",
        431 => "Request Header Fields Too Large",
        502 => "Bad Gateway",
        503 => "Service Unavailable",
        _ => "Error",
    }
}

fn write_reply(w: &mut impl Write, status: u16, kind: &str, headers: &[(&str, String)], body: &[u8], head_only: bool) {
    let mut head = format!("HTTP/1.1 {status} {}\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nConnection: close\r\nX-Content-Type-Options: nosniff\r\nReferrer-Policy: no-referrer\r\n", status_text(status), body.len());
    if !headers.iter().any(|(k, _)| k.eq_ignore_ascii_case("cache-control")) {
        head.push_str("Cache-Control: no-store\r\n");
    }
    for (k, v) in headers {
        head.push_str(&format!("{k}: {v}\r\n"));
    }
    head.push_str("\r\n");
    let _ = w.write_all(head.as_bytes());
    if !head_only {
        let _ = w.write_all(body);
    }
    let _ = w.flush();
}

/// One line of an answer that comes word by word, as a chunk.
fn write_line(w: &mut impl Write, line: &Value) -> std::io::Result<()> {
    let text = format!("{line}\n");
    w.write_all(format!("{:x}\r\n", text.len()).as_bytes())?;
    w.write_all(text.as_bytes())?;
    w.write_all(b"\r\n")?;
    w.flush()
}

fn serve(app: AppHandle, mut stream: TcpStream, peer: SocketAddr) {
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_read_timeout(Some(Duration::from_secs(15)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(60)));
    let _ = stream.set_nodelay(true);
    // A sealed photo or file is read whole only from a phone allowed here.
    let big_ok = |r: &Request| r.method == "POST" && r.path == "/v1/phone/upload" && device_for(&lan_devices(&app.state::<Storage>()), r.header("authorization")).is_some_and(|d| d.confirmed);
    let req = match read_request_with(&mut stream, &big_ok) {
        Ok(r) => r,
        Err(code) => return write_reply(&mut stream, code, "application/json", &[], json!({ "error": WENT_WRONG }).to_string().as_bytes(), false),
    };
    let name = lock(&NAME).clone();
    let decision = {
        let storage = app.state::<Storage>();
        let mut pairing = lock(&PAIRING);
        let mut tries = lock(&TRIES);
        decide(&storage, &req, peer.ip(), now(), name.as_deref(), &mut pairing, &mut tries)
    };
    match decision {
        Decision::Reply { status, kind, headers, body } => write_reply(&mut stream, status, kind, &headers, &body, req.method == "HEAD"),
        Decision::Ask { sealed, stream: false } => {
            let answer = crate::rt::block_on(crate::phone::answer_sealed(&app, &sealed));
            let (status, body) = mac_answer(&answer);
            write_reply(&mut stream, status, "application/json", &[], body.to_string().as_bytes(), false);
        }
        // Word by word: each part the Mac sealed for this phone goes out as
        // it is written, then the sealed answer (phone.ts askMacFor).
        Decision::Ask { sealed, stream: true } => {
            let head = "HTTP/1.1 200 OK\r\nContent-Type: application/x-ndjson\r\nTransfer-Encoding: chunked\r\nCache-Control: no-store\r\nConnection: close\r\nX-Content-Type-Options: nosniff\r\n\r\n";
            if stream.write_all(head.as_bytes()).is_err() {
                return;
            }
            let shared = Arc::new(Mutex::new(match stream.try_clone() {
                Ok(s) => s,
                Err(_) => return,
            }));
            let to_phone = shared.clone();
            let sink: crate::phone::PartSink = Arc::new(move |n: u64, part: Value| {
                let _ = write_line(&mut *lock(&to_phone), &json!({ "part": part, "n": n }));
            });
            let answer = crate::rt::block_on(crate::phone::answer_sealed_to(&app, &sealed, Some(sink)));
            let (status, body) = mac_answer(&answer);
            let last = if status == 200 {
                json!({ "done": body })
            } else {
                let mut b = body;
                b["status"] = json!(status);
                b
            };
            let mut w = lock(&shared);
            let _ = write_line(&mut *w, &last);
            let _ = w.write_all(b"0\r\n\r\n");
            let _ = w.flush();
        }
    }
}

// ---- the listener ---------------------------------------------------------------------

/// Whether anything should listen: a code showing, or a phone paired here.
fn wanted(storage: &Storage) -> bool {
    let mut p = lock(&PAIRING);
    if p.as_ref().is_some_and(|x| x.until <= now()) {
        *p = None;
    }
    p.is_some() || !lan_devices(storage).is_empty()
}

fn bind(saved: Option<u16>) -> Result<TcpListener, String> {
    let tries = saved.into_iter().chain(FIRST_PORT..FIRST_PORT + 30).chain(std::iter::once(0));
    for port in tries {
        if let Ok(l) = TcpListener::bind((Ipv4Addr::UNSPECIFIED, port)) {
            return Ok(l);
        }
    }
    Err(COULDNT_OPEN.into())
}

/// Opens the listener if it is not open; its port.
fn ensure_running(app: &AppHandle) -> Result<u16, String> {
    if let Some(r) = lock(&RUNNING).as_ref() {
        if !r.stop.load(Ordering::SeqCst) {
            return Ok(r.port);
        }
    }
    let storage = app.state::<Storage>();
    let saved = storage.get_string_setting(PORT_KEY, "").parse::<u16>().ok().filter(|p| *p != 0);
    *lock(&NAME) = bonjour_name();
    let listener = bind(saved)?;
    let port = listener.local_addr().map_err(|_| COULDNT_OPEN.to_string())?.port();
    listener.set_nonblocking(true).map_err(|_| COULDNT_OPEN.to_string())?;
    if saved != Some(port) {
        storage.set_string_setting(PORT_KEY, &port.to_string());
    }
    let stop = Arc::new(AtomicBool::new(false));
    {
        let mut r = lock(&RUNNING);
        if let Some(x) = r.as_ref() {
            if !x.stop.load(Ordering::SeqCst) {
                return Ok(x.port);
            }
        }
        *r = Some(Running { stop: stop.clone(), port });
    }
    let app = app.clone();
    let spawned = std::thread::Builder::new().name("phone-lan".into()).spawn(move || accept_loop(app, listener, stop, port));
    if spawned.is_err() {
        *lock(&RUNNING) = None;
        return Err(COULDNT_OPEN.into());
    }
    println!("[phone-lan] listening on port {port}");
    Ok(port)
}

fn accept_loop(app: AppHandle, listener: TcpListener, stop: Arc<AtomicBool>, port: u16) {
    // Found by name on the network while it listens; gone when it stops.
    let _advert = bonjour::advertise(port);
    let mut looked = Instant::now();
    while !stop.load(Ordering::SeqCst) && crate::own_ai::server_off() {
        match listener.accept() {
            Ok((stream, peer)) => {
                // Not from the home network: dropped before anything is read.
                if !is_lan(peer.ip()) {
                    continue;
                }
                if OPEN_CONNECTIONS.fetch_add(1, Ordering::SeqCst) >= MAX_CONNECTIONS {
                    OPEN_CONNECTIONS.fetch_sub(1, Ordering::SeqCst);
                    let mut s = stream;
                    write_reply(&mut s, 503, "application/json", &[], json!({ "error": BUSY }).to_string().as_bytes(), false);
                    continue;
                }
                let a = app.clone();
                let ok = std::thread::Builder::new().name("phone-lan-ask".into()).spawn(move || {
                    serve(a, stream, peer);
                    OPEN_CONNECTIONS.fetch_sub(1, Ordering::SeqCst);
                });
                if ok.is_err() {
                    OPEN_CONNECTIONS.fetch_sub(1, Ordering::SeqCst);
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => std::thread::sleep(Duration::from_millis(120)),
            Err(_) => std::thread::sleep(Duration::from_millis(500)),
        }
        if looked.elapsed() > Duration::from_secs(5) {
            looked = Instant::now();
            if !wanted(&app.state::<Storage>()) {
                break;
            }
        }
    }
    stop.store(true, Ordering::SeqCst);
    let mut r = lock(&RUNNING);
    if r.as_ref().is_some_and(|x| Arc::ptr_eq(&x.stop, &stop)) {
        *r = None;
    }
    println!("[phone-lan] stopped listening");
}

/// Closes the listener when nothing needs it.
fn settle(storage: &Storage) {
    if wanted(storage) {
        return;
    }
    if let Some(r) = lock(&RUNNING).as_ref() {
        r.stop.store(true, Ordering::SeqCst);
    }
}

/// At launch: listens again for the phones paired here.
pub fn start_if_paired(app: AppHandle) {
    std::thread::spawn(move || {
        if !crate::own_ai::server_off() || lan_devices(&app.state::<Storage>()).is_empty() {
            return;
        }
        if let Err(e) = ensure_running(&app) {
            println!("[phone-lan] not listening: {e}");
        }
    });
}

// ---- Settings ---------------------------------------------------------------------------

async fn off_thread<T: Send + 'static>(app: &AppHandle, f: impl FnOnce(&AppHandle) -> T + Send + 'static) -> Result<T, String> {
    let a = app.clone();
    tauri::async_runtime::spawn_blocking(move || f(&a)).await.map_err(|_| WENT_WRONG.to_string())
}

/// A code for a phone: the listener opens for it, and the QR carries this
/// Mac's address, its key and a one-time pairing key.
pub async fn pair(app: AppHandle) -> Result<PhonePairing, String> {
    let link = off_thread(&app, |a| {
        let ip = lan_ipv4().ok_or(NOT_ON_NETWORK)?;
        let mac = crate::phone_e2e::mac_key().map_err(|e| {
            println!("[phone-lan] this Mac's key: {e}");
            COULDNT_OPEN.to_string()
        })?;
        let port = ensure_running(a)?;
        let storage = a.state::<Storage>();
        let at = now();
        let ps = crate::phone_e2e::new_pairing(&storage, at);
        let mut secret = [0u8; 32];
        rand::RngCore::fill_bytes(&mut rand::rngs::OsRng, &mut secret);
        let code = format!("p_{}.{}", B64U.encode("lan"), B64U.encode(secret));
        let link = format!("{HTTP}{ip}:{port}/m#pair={code}&mk={}&ps={}", B64U.encode(crate::phone_e2e::public_raw(&mac)), B64U.encode(ps));
        *lock(&PAIRING) = Some(Pairing { code, until: at + PAIR_MS });
        Ok::<_, String>(link)
    })
    .await??;
    Ok(PhonePairing { qr_svg: crate::phone::qr_svg(&link)?, link, expires_in: PAIR_MS / 1000 })
}

/// The phones allowed here, as Settings lists them.
pub fn devices(storage: &Storage) -> Vec<PhoneDevice> {
    let last: HashMap<String, i64> = serde_json::from_str(&storage.get_string_setting(SEEN_KEY, "{}")).unwrap_or_default();
    lan_devices(storage)
        .into_iter()
        .filter(|d| d.confirmed)
        .map(|d| PhoneDevice { last_seen: last.get(&d.id).copied().unwrap_or(d.paired_at), id: d.id, name: d.name, paired_at: d.paired_at })
        .collect()
}

/// Cancel in Settings: a phone that scans the code later is turned away.
pub fn cancel(storage: &Storage) {
    *lock(&PAIRING) = None;
    settle(storage);
}

pub fn revoke(storage: &Storage, id: &str) {
    forget(storage, id);
    settle(storage);
}

pub fn revoke_all(storage: &Storage) {
    for d in lan_devices(storage) {
        crate::phone_e2e::forget_device(storage, &d.id);
    }
    save_ids(storage, &[]);
    *lock(&PAIRING) = None;
    settle(storage);
}

// ---- this Mac on the network ------------------------------------------------------------

/// This Mac's address on the home network: Wi-Fi or Ethernet first.
#[cfg(unix)]
fn lan_ipv4() -> Option<Ipv4Addr> {
    let mut found: Vec<(String, Ipv4Addr)> = Vec::new();
    // SAFETY: getifaddrs hands back a list this reads and then frees once.
    unsafe {
        let mut list: *mut libc::ifaddrs = std::ptr::null_mut();
        if libc::getifaddrs(&mut list) != 0 {
            return None;
        }
        let mut at = list;
        while !at.is_null() {
            let i = &*at;
            let up = i.ifa_flags & (libc::IFF_UP as u32) != 0 && i.ifa_flags & (libc::IFF_LOOPBACK as u32) == 0;
            if up && !i.ifa_addr.is_null() && (*i.ifa_addr).sa_family as i32 == libc::AF_INET {
                let sin = &*(i.ifa_addr as *const libc::sockaddr_in);
                let ip = Ipv4Addr::from(u32::from_be(sin.sin_addr.s_addr));
                let name = std::ffi::CStr::from_ptr(i.ifa_name).to_string_lossy().into_owned();
                found.push((name, ip));
            }
            at = i.ifa_next;
        }
        libc::freeifaddrs(list);
    }
    pick_address(&found)
}

#[cfg(not(unix))]
fn lan_ipv4() -> Option<Ipv4Addr> {
    // The address the system would send from towards the home network.
    let s = std::net::UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).ok()?;
    s.connect((Ipv4Addr::new(10, 254, 254, 254), 9)).ok()?;
    match s.local_addr().ok()?.ip() {
        IpAddr::V4(v4) => pick_address(&[("".into(), v4)]),
        _ => None,
    }
}

/// A private address, Wi-Fi or Ethernet ("en") first; link-local last.
fn pick_address(found: &[(String, Ipv4Addr)]) -> Option<Ipv4Addr> {
    let rank = |(name, ip): &(String, Ipv4Addr)| -> Option<u8> {
        if ip.is_private() {
            Some(if name.starts_with("en") { 0 } else { 1 })
        } else if ip.is_link_local() {
            Some(2)
        } else {
            None
        }
    };
    found.iter().filter_map(|f| rank(f).map(|r| (r, f.1))).min_by_key(|(r, _)| *r).map(|(_, ip)| ip)
}

/// This Mac's Bonjour name, as the phone finds it with ".local".
#[cfg(target_os = "macos")]
fn bonjour_name() -> Option<String> {
    let out = std::process::Command::new("/usr/sbin/scutil").args(["--get", "LocalHostName"]).output().ok()?;
    let name = String::from_utf8_lossy(&out.stdout).trim().to_string();
    (out.status.success() && !name.is_empty() && name.len() <= 63 && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')).then_some(name)
}

#[cfg(not(target_os = "macos"))]
fn bonjour_name() -> Option<String> {
    None
}

/// Smart Jelly on the network by name while the listener is open
/// (dns_sd.h). The system takes the name away when this is dropped or the
/// app quits.
#[cfg(target_os = "macos")]
mod bonjour {
    use std::ffi::{c_char, c_void, CString};

    type ServiceRef = *mut c_void;

    extern "C" {
        fn DNSServiceRegister(sd_ref: *mut ServiceRef, flags: u32, interface_index: u32, name: *const c_char, regtype: *const c_char, domain: *const c_char, host: *const c_char, port: u16, txt_len: u16, txt_record: *const c_void, callback: *const c_void, context: *mut c_void) -> i32;
        fn DNSServiceRefDeallocate(sd_ref: ServiceRef);
    }

    pub struct Advert(ServiceRef);

    impl Drop for Advert {
        fn drop(&mut self) {
            // SAFETY: made by DNSServiceRegister below and freed once, here.
            unsafe { DNSServiceRefDeallocate(self.0) }
        }
    }

    pub fn advertise(port: u16) -> Option<Advert> {
        let name = CString::new("Smart Jelly").ok()?;
        let kind = CString::new("_http._tcp").ok()?;
        let txt: &[u8] = b"\x07path=/m";
        let mut sd: ServiceRef = std::ptr::null_mut();
        // SAFETY: every pointer is valid for the call; no reply callback.
        let err = unsafe { DNSServiceRegister(&mut sd, 0, 0, name.as_ptr(), kind.as_ptr(), std::ptr::null(), std::ptr::null(), port.to_be(), txt.len() as u16, txt.as_ptr() as *const c_void, std::ptr::null(), std::ptr::null_mut()) };
        if err != 0 || sd.is_null() {
            println!("[phone-lan] not found by name on the network ({err})");
            return None;
        }
        Some(Advert(sd))
    }
}

#[cfg(not(target_os = "macos"))]
mod bonjour {
    pub struct Advert;

    pub fn advertise(_port: u16) -> Option<Advert> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::Ipv6Addr;

    fn vectors() -> Value {
        serde_json::from_str(include_str!("phone_e2e_vectors.json")).unwrap()
    }

    fn bind_for(ps: &[u8], dev_pub: &[u8]) -> String {
        let mut mac = <Hmac<Sha256> as hkdf::hmac::Mac>::new_from_slice(ps).unwrap();
        mac.update(b"jelly-pair-v1");
        mac.update(dev_pub);
        B64U.encode(mac.finalize().into_bytes())
    }

    fn request(raw: &str) -> Request {
        read_request(&mut raw.as_bytes()).map_err(|c| format!("{c}")).unwrap()
    }

    fn post(path: &str, token: Option<&str>, body: &Value) -> Request {
        let b = body.to_string();
        let auth = token.map(|t| format!("Authorization: Bearer {t}\r\n")).unwrap_or_default();
        request(&format!("POST {path} HTTP/1.1\r\nHost: 192.168.1.20:47390\r\n{auth}Content-Type: application/json\r\nContent-Length: {}\r\n\r\n{b}", b.len()))
    }

    fn get(path: &str, token: Option<&str>) -> Request {
        let auth = token.map(|t| format!("Authorization: Bearer {t}\r\n")).unwrap_or_default();
        request(&format!("GET {path} HTTP/1.1\r\nHost: 192.168.1.20:47390\r\n{auth}\r\n"))
    }

    fn status_of(d: &Decision) -> u16 {
        match d {
            Decision::Reply { status, .. } => *status,
            Decision::Ask { .. } => 0,
        }
    }

    fn body_of(d: &Decision) -> Value {
        match d {
            Decision::Reply { body, .. } => serde_json::from_slice(body).unwrap_or(Value::Null),
            Decision::Ask { .. } => Value::Null,
        }
    }

    const PHONE: IpAddr = IpAddr::V4(Ipv4Addr::new(192, 168, 1, 31));

    /// A phone paired through the claim route, as the page pairs: the code
    /// shown here, a bind made with the QR's one-time key. Returns its token.
    fn paired(st: &Storage, tries: &mut Tries) -> (String, String) {
        let v = vectors();
        let ps = crate::phone_e2e::new_pairing(st, 1_000);
        let dev_pub = B64U.decode(v["dev_pub"].as_str().unwrap()).unwrap();
        let mut pairing = Some(Pairing { code: "p_bGFu.secret".into(), until: 600_000 });
        let d = decide(st, &post("/v1/phone/claim", None, &json!({ "code": "p_bGFu.secret", "name": "iPhone", "dev_pub": v["dev_pub"], "bind": bind_for(&ps, &dev_pub) })), PHONE, 2_000, None, &mut pairing, tries);
        assert_eq!(status_of(&d), 200, "{}", body_of(&d));
        assert!(pairing.is_none(), "the code works once");
        let b = body_of(&d);
        (b["token"].as_str().unwrap().to_string(), b["device_id"].as_str().unwrap().to_string())
    }

    #[test]
    fn only_the_home_network_and_this_macs_names() {
        for ip in ["192.168.1.4", "10.0.0.9", "172.20.1.1", "169.254.3.3", "127.0.0.1"] {
            assert!(is_lan(ip.parse().unwrap()), "{ip}");
        }
        for ip in ["8.8.8.8", "100.64.1.1", "172.32.0.1", "1.1.1.1"] {
            assert!(!is_lan(ip.parse().unwrap()), "{ip}");
        }
        assert!(is_lan(IpAddr::V6("fe80::1".parse::<Ipv6Addr>().unwrap())));
        assert!(is_lan(IpAddr::V6("fd12::1".parse::<Ipv6Addr>().unwrap())));
        assert!(is_lan(IpAddr::V6("::ffff:192.168.0.2".parse::<Ipv6Addr>().unwrap())));
        assert!(!is_lan(IpAddr::V6("2001:db8::1".parse::<Ipv6Addr>().unwrap())));
        assert!(host_ok("192.168.1.20:47390", None));
        assert!(host_ok("My-Mac.local:47390", Some("my-mac")));
        assert!(host_ok("my-mac.local", Some("My-Mac")));
        assert!(host_ok("[fe80::1]:47390", None));
        assert!(!host_ok("evil.example:47390", Some("my-mac")), "a name pointed at this Mac by a web page elsewhere");
        assert!(!host_ok("other-mac.local:47390", Some("my-mac")));
        assert!(!host_ok("8.8.8.8:47390", None));
        assert!(!host_ok("", Some("my-mac")));
        assert_eq!(pick_address(&[("utun3".into(), Ipv4Addr::new(10, 8, 0, 2)), ("en0".into(), Ipv4Addr::new(192, 168, 1, 20)), ("en5".into(), Ipv4Addr::new(169, 254, 1, 1))]), Some(Ipv4Addr::new(192, 168, 1, 20)));
        assert_eq!(pick_address(&[("en0".into(), Ipv4Addr::new(100, 70, 1, 1))]), None);
    }

    #[test]
    fn reads_a_request_and_refuses_what_the_page_never_sends() {
        let r = request("POST /v1/phone/mac?x=1 HTTP/1.1\r\nHost: a\r\nContent-Length: 2\r\n\r\n{}");
        assert_eq!((r.method.as_str(), r.path.as_str(), r.param("x").as_str(), r.body.as_slice()), ("POST", "/v1/phone/mac", "1", b"{}".as_slice()));
        assert_eq!(read_request(&mut "GET / HTTP/1.1\r\nTransfer-Encoding: chunked\r\n\r\n".as_bytes()).err(), Some(411));
        assert_eq!(read_request(&mut "nonsense\r\n\r\n".as_bytes()).err(), Some(400));
        assert_eq!(read_request(&mut format!("GET / HTTP/1.1\r\nX: {}\r\n\r\n", "a".repeat(HEAD_MAX + 10)).as_bytes()).err(), Some(431));
        assert!(request(&format!("POST /v1/phone/upload HTTP/1.1\r\nContent-Length: {}\r\n\r\n", BODY_MAX + 1)).too_big, "a big body is not read");
    }

    #[test]
    fn pairs_only_with_the_code_showing_and_the_qrs_own_key() {
        let st = Storage::in_memory_for_tests();
        let v = vectors();
        let mut tries = Tries::new();
        let dev_pub = B64U.decode(v["dev_pub"].as_str().unwrap()).unwrap();
        let ps = crate::phone_e2e::new_pairing(&st, 1_000);
        let good = |code: &str, bind: &str| json!({ "code": code, "name": "iPhone", "dev_pub": v["dev_pub"], "bind": bind });
        // No code showing, an old code, a wrong code: refused.
        let mut none = None;
        assert_eq!(status_of(&decide(&st, &post("/v1/phone/claim", None, &good("p_bGFu.x", &bind_for(&ps, &dev_pub))), PHONE, 2_000, None, &mut none, &mut tries)), 410);
        let mut late = Some(Pairing { code: "p_bGFu.x".into(), until: 1_500 });
        assert_eq!(status_of(&decide(&st, &post("/v1/phone/claim", None, &good("p_bGFu.x", &bind_for(&ps, &dev_pub))), PHONE, 2_000, None, &mut late, &mut tries)), 410);
        let mut open = Some(Pairing { code: "p_bGFu.x".into(), until: 600_000 });
        assert_eq!(status_of(&decide(&st, &post("/v1/phone/claim", None, &good("p_bGFu.y", &bind_for(&ps, &dev_pub))), PHONE, 2_000, None, &mut open, &mut tries)), 410);
        // The right code with a key that was never in this Mac's QR.
        let d = decide(&st, &post("/v1/phone/claim", None, &good("p_bGFu.x", &bind_for(&[7u8; 32], &dev_pub))), PHONE, 2_000, None, &mut open, &mut tries);
        assert_eq!(status_of(&d), 400);
        assert!(lan_devices(&st).is_empty());
        // The right code and key: in, waiting for Allow, and the code is used.
        let d = decide(&st, &post("/v1/phone/claim", None, &good("p_bGFu.x", &bind_for(&ps, &dev_pub))), PHONE, 2_000, None, &mut open, &mut tries);
        assert_eq!(status_of(&d), 200);
        assert!(open.is_none());
        let list = lan_devices(&st);
        assert_eq!(list.len(), 1);
        assert!(!list[0].confirmed, "nothing reaches the phone until Allow");
        assert_eq!(body_of(&d)["device_id"], json!(list[0].id));
        assert!(devices(&st).is_empty(), "Settings lists it only once allowed");
        // Pairing tries are limited, whoever makes them.
        let mut t = Tries::new();
        let mut shut = None;
        for _ in 0..CLAIMS_MAX {
            decide(&st, &post("/v1/phone/claim", None, &good("p_bGFu.z", "x")), PHONE, 3_000, None, &mut shut, &mut t);
        }
        assert_eq!(status_of(&decide(&st, &post("/v1/phone/claim", None, &good("p_bGFu.z", "x")), IpAddr::V4(Ipv4Addr::new(10, 0, 0, 2)), 3_000, None, &mut shut, &mut t)), 429);
    }

    #[test]
    fn every_request_needs_the_phones_token_and_waits_for_allow() {
        let st = Storage::in_memory_for_tests();
        let mut tries = Tries::new();
        let (token, id) = paired(&st, &mut tries);
        let mut no = None;
        // No token, a made-up one, another phone's id: refused.
        for t in [None, Some("d_x.y"), Some(&*format!("d_{id}.AAAA")), Some(&*token.replace(&id, "other"))] {
            assert_eq!(status_of(&decide(&st, &get("/v1/phone/status", t), PHONE, 3_000, None, &mut no, &mut tries)), 401, "{t:?}");
        }
        // Waiting for Allow: told to wait, nothing of the person's.
        let d = decide(&st, &get("/v1/phone/status", Some(&token)), PHONE, 3_000, None, &mut no, &mut tries);
        assert_eq!((status_of(&d), body_of(&d)["waiting"].clone()), (409, json!(true)));
        // Allowed (phone_e2e::confirm, as Settings does with the typed code).
        let v = vectors();
        let mac_pub = B64U.decode(v["mac_pub"].as_str().unwrap()).unwrap();
        assert_eq!(crate::phone_e2e::confirm(&st, &mac_pub, &id, true, v["confirm_code"].as_str().unwrap()), crate::phone_e2e::Code::Matches);
        st.set_string_setting("user_name", "Nishant");
        let d = decide(&st, &get("/v1/phone/status", Some(&token)), PHONE, 3_000, None, &mut no, &mut tries);
        assert_eq!((status_of(&d), body_of(&d)["name"].clone(), body_of(&d)["mac_online"].clone()), (200, json!("Nishant"), json!(true)));
        assert_eq!(devices(&st).len(), 1);
        // What needs the server says so; a photo or file sent open is refused.
        assert_eq!(status_of(&decide(&st, &post("/v1/phone/transcribe", Some(&token), &json!({})), PHONE, 3_000, None, &mut no, &mut tries)), 404);
        assert_eq!(body_of(&decide(&st, &post("/v1/phone/upload", Some(&token), &json!({})), PHONE, 3_000, None, &mut no, &mut tries))["error"], json!(NO_FILES));
        // Unpaired from the phone: gone here, and its token opens nothing.
        assert_eq!(status_of(&decide(&st, &post("/v1/phone/unpair", Some(&token), &json!({})), PHONE, 3_000, None, &mut no, &mut tries)), 200);
        assert!(lan_devices(&st).is_empty());
        assert_eq!(status_of(&decide(&st, &get("/v1/phone/status", Some(&token)), PHONE, 3_000, None, &mut no, &mut tries)), 401);
    }

    #[test]
    fn a_sealed_request_reaches_the_mac_only_as_that_phones_own() {
        let st = Storage::in_memory_for_tests();
        let mut tries = Tries::new();
        let (token, id) = paired(&st, &mut tries);
        let v = vectors();
        let mut frame = v["frame"].clone();
        frame["dev"] = json!(id);
        let mut no = None;
        // Its own frame goes to the Mac, word by word when it asks.
        match decide(&st, &post("/v1/phone/mac", Some(&token), &json!({ "sealed": frame, "stream": true })), PHONE, 3_000, None, &mut no, &mut tries) {
            Decision::Ask { sealed, stream } => {
                assert!(stream);
                assert_eq!(sealed["ct"], v["frame"]["ct"]);
            }
            _ => panic!("the frame should go to the Mac"),
        }
        // A tap that may wait is answered whole.
        assert!(matches!(decide(&st, &post("/v1/phone/mac", Some(&token), &json!({ "sealed": frame, "stream": true, "queue": true })), PHONE, 3_000, None, &mut no, &mut tries), Decision::Ask { stream: false, .. }));
        // A frame naming another phone, or not sealed at all, never does.
        assert_eq!(status_of(&decide(&st, &post("/v1/phone/mac", Some(&token), &json!({ "sealed": v["frame"] })), PHONE, 3_000, None, &mut no, &mut tries)), 400);
        assert_eq!(status_of(&decide(&st, &post("/v1/phone/mac", Some(&token), &json!({ "sealed": { "op": "home" } })), PHONE, 3_000, None, &mut no, &mut tries)), 400);
        // And the Mac opens it only with that phone's key (phone_e2e.rs).
        let dev = crate::phone_e2e::devices(&st).into_iter().find(|d| d.id == id).unwrap();
        let other = Device { confirmed: true, ..dev };
        let mac = p256::SecretKey::from_slice(&(0..32).map(|_| 0x11u8).collect::<Vec<_>>()).unwrap();
        assert!(crate::phone_e2e::open_with(&mac, &[other], &frame).is_err(), "a frame sealed with another pairing's key opens nothing");
    }

    /// Photos and files over the Wi-Fi come sealed, larger than a question,
    /// and only an allowed phone may send that much (owner, 2026-12-13).
    #[test]
    fn a_sealed_photo_reaches_the_mac_from_an_allowed_phone_only() {
        let st = Storage::in_memory_for_tests();
        let mut tries = Tries::new();
        let (token, id) = paired(&st, &mut tries);
        let v = vectors();
        let mut no = None;
        let mut frame = v["frame"].clone();
        frame["dev"] = json!(id);
        // A big body is read only once the phone is allowed.
        let big = |auth: &str| format!("POST /v1/phone/upload HTTP/1.1\r\nHost: 192.168.1.20:47390\r\nAuthorization: Bearer {auth}\r\nContent-Length: {}\r\n\r\n", BODY_MAX + 10);
        let allowed = |r: &Request| r.path == "/v1/phone/upload" && device_for(&lan_devices(&st), r.header("authorization")).is_some_and(|d| d.confirmed);
        let head = big(&token);
        assert!(read_request_with(&mut head.as_bytes(), &allowed).unwrap().too_big, "waiting for Allow: not read");
        // Waiting for Allow: told to wait.
        assert_eq!(body_of(&decide(&st, &post("/v1/phone/upload", Some(&token), &json!({ "sealed": frame })), PHONE, 3_000, None, &mut no, &mut tries))["waiting"], json!(true));
        let mac_pub = B64U.decode(v["mac_pub"].as_str().unwrap()).unwrap();
        assert_eq!(crate::phone_e2e::confirm(&st, &mac_pub, &id, true, v["confirm_code"].as_str().unwrap()), crate::phone_e2e::Code::Matches);
        let r = read_request_with(&mut head.as_bytes(), &allowed);
        assert_eq!(r.err(), Some(400), "allowed: the body is read (here it ends early)");
        let other = big("d_x.y");
        assert!(read_request_with(&mut other.as_bytes(), &allowed).unwrap().too_big, "no token: not read");
        // Its own sealed frame goes to the Mac, a larger one than a question may be.
        let mut large = frame.clone();
        large["ct"] = json!("A".repeat(60_000));
        assert!(sealed_from(&large, &id).is_none() && sealed_upload(&large, &id).is_some());
        assert!(matches!(decide(&st, &post("/v1/phone/upload", Some(&token), &json!({ "sealed": frame })), PHONE, 3_000, None, &mut no, &mut tries), Decision::Ask { stream: false, .. }));
        // Another phone's frame, or the bytes sent open, never do.
        assert_eq!(status_of(&decide(&st, &post("/v1/phone/upload", Some(&token), &json!({ "sealed": v["frame"] })), PHONE, 3_000, None, &mut no, &mut tries)), 400);
        let open = request(&format!("POST /v1/phone/upload HTTP/1.1\r\nHost: 192.168.1.20:47390\r\nAuthorization: Bearer {token}\r\nContent-Type: image/jpeg\r\nContent-Length: 4\r\n\r\n\u{ff}\u{d8}ab"));
        assert_eq!(body_of(&decide(&st, &open, PHONE, 3_000, None, &mut no, &mut tries))["error"], json!(NO_FILES));
    }

    /// What the Mac keeps of a photo, under the phone that sent it, for the
    /// message that names it (phone.rs `files_of`, `phone_file`).
    #[test]
    fn a_photo_is_kept_under_its_phone_for_an_hour() {
        let photo = [0xFFu8, 0xD8, 0xFF, 0xE0, 7, 7];
        let kept = keep_given_at("dev1", &json!({ "name": "Photo 13 Dec.jpg", "mime": "image/jpeg", "data": B64U.encode(photo) }), 1_000).unwrap();
        let id = kept["id"].as_str().unwrap().to_string();
        assert_eq!((kept["name"].as_str(), kept["mime"].as_str()), (Some("Photo 13 Dec.jpg"), Some("image/jpeg")));
        let named = crate::phone::files_of(&json!({ "files": [{ "id": id, "name": "Photo 13 Dec.jpg", "mime": "image/jpeg" }] }), "dev1");
        assert_eq!(named.len(), 1, "the id is one the message may name");
        assert_eq!(given_file_at(&named[0].place, 2_000), Some(photo.to_vec()));
        assert_eq!(given_file_at(&format!("dev2/{id}"), 2_000), None, "another phone's place opens nothing");
        assert_eq!(given_file_at(&named[0].place, 1_000 + GIVEN_KEEP_MS), None, "gone after an hour");
        assert_eq!(keep_given_at("dev1", &json!({ "data": "" }), 1_000).unwrap_err(), FILE_EMPTY);
        assert_eq!(keep_given_at("dev1", &json!({ "data": "@@@" }), 1_000).unwrap_err(), NO_FILES);
        assert_eq!(keep_given_at("dev1", &json!({ "data": "A".repeat(GIVEN_MAX / 3 * 4 + 100) }), 1_000).unwrap_err(), FILE_TOO_BIG);
        assert!(keep_given_at("../x", &json!({ "data": "AAAA" }), 1_000).is_err());
        assert_eq!(keep_given_at("dev1", &json!({ "name": "../a/b", "data": "AAAA" }), 1_000).unwrap()["name"], json!("..ab"));
    }

    #[test]
    fn the_token_is_this_phones_alone() {
        let v = vectors();
        let dev = Device { id: "d1".into(), name: "iPhone".into(), public: v["dev_pub"].as_str().unwrap().into(), pair_key: v["pair_key"].as_str().unwrap().into(), paired_at: 0, confirmed: true };
        let t = token_for(&dev).unwrap();
        assert!(t.starts_with("d_d1."));
        assert_eq!(device_for(&[dev.clone()], &format!("Bearer {t}")).map(|d| d.id), Some("d1".into()));
        let other = Device { id: "d1".into(), pair_key: B64U.encode([9u8; 32]), ..dev.clone() };
        assert!(device_for(&[other], &format!("Bearer {t}")).is_none(), "another pairing's token");
        assert!(device_for(&[dev.clone()], &t).is_none(), "said as a bearer token");
        assert!(device_for(&[dev], "Bearer d_d1.").is_none());
    }

    #[test]
    fn failed_tries_from_one_address_wait() {
        let st = Storage::in_memory_for_tests();
        let mut tries = Tries::new();
        let mut no = None;
        for _ in 0..FAILS_MAX {
            assert_eq!(status_of(&decide(&st, &get("/v1/phone/status", Some("d_x.y")), PHONE, 5_000, None, &mut no, &mut tries)), 401);
        }
        assert_eq!(status_of(&decide(&st, &get("/m", None), PHONE, 5_000, None, &mut no, &mut tries)), 429);
        assert_eq!(status_of(&decide(&st, &get("/m", None), IpAddr::V4(Ipv4Addr::new(192, 168, 1, 32)), 5_000, None, &mut no, &mut tries)), 200, "another phone is not held up");
        assert_eq!(status_of(&decide(&st, &get("/m", None), PHONE, 5_000 + TRIES_WINDOW_MS, None, &mut no, &mut tries)), 200, "the wait ends");
    }

    #[test]
    fn answers_as_the_relay_does() {
        assert_eq!(mac_answer(r#"{"v":1,"ct":"abc"}"#), (200, json!({ "v": 1, "ct": "abc" })));
        let (s, b) = mac_answer(r#"{"error":"Check your Mac.","waiting":true}"#);
        assert_eq!((s, b["waiting"].clone(), b["repair"].clone()), (409, json!(true), json!(false)));
        assert_eq!(mac_answer(r#"{"error":"Pair again","repair":true}"#).1["repair"], json!(true));
        assert_eq!(mac_answer("not json").0, 502);
        let mut out = Vec::new();
        write_line(&mut out, &json!({ "n": 1 })).unwrap();
        assert_eq!(String::from_utf8(out).unwrap(), "8\r\n{\"n\":1}\n\r\n");
    }

    #[test]
    fn serves_the_page_with_only_its_own_scripts() {
        let p = build_page(Some("My-Mac"), 47390);
        assert!(p.html.contains(&format!("<meta name=\"jelly-version\" content=\"{}\">", p.version)));
        assert!(p.html.contains("window.JellyE2E") && p.html.contains("JELLY_LAN"));
        // The shim and the Wi-Fi script come before the sealing, which comes before the page's own.
        let (lan, shim, e2e, own) = (p.html.find("window.JELLY_LAN").unwrap(), p.html.find("crypto.getRandomValues !== \"function\"").unwrap(), p.html.find("window.JellyE2E = ").unwrap(), p.html.find("var API = ").unwrap());
        assert!(lan < shim && shim < e2e && e2e < own);
        assert_eq!(p.csp.matches("'sha256-").count(), p.html.matches("<script>").count());
        assert!(p.csp.contains("connect-src 'self'") && p.csp.contains("frame-ancestors 'none'"));
        assert!(p.csp.contains("My-Mac.local:47390"), "the Bonjour name may load the logo");
        assert!(!build_page(None, 47390).csp.contains(".local"));
        // The page and its pictures need no token; nothing else is public.
        let st = Storage::in_memory_for_tests();
        let mut tries = Tries::new();
        let mut no = None;
        for path in ["/m", "/m/version", "/m/manifest.webmanifest", "/m/logo.png"] {
            assert_eq!(status_of(&decide(&st, &get(path, None), PHONE, 1, None, &mut no, &mut tries)), 200, "{path}");
        }
        assert_eq!(status_of(&decide(&st, &get("/m/app/claude.png", None), PHONE, 1, None, &mut no, &mut tries)), 404);
        assert_eq!(status_of(&decide(&st, &get("/v1/phone/out?id=x", None), PHONE, 1, None, &mut no, &mut tries)), 401);
        let foreign = request("GET /m HTTP/1.1\r\nHost: evil.example\r\n\r\n");
        assert_eq!(status_of(&decide(&st, &foreign, PHONE, 1, None, &mut no, &mut tries)), 421);
    }

    #[test]
    fn keeps_a_sealed_picture_for_the_phone() {
        let id = keep_out(vec![1, 2, 3]);
        assert_eq!(take_out(&id, now()), Some(vec![1, 2, 3]));
        assert_eq!(take_out(&id, now() + OUT_KEEP_MS + 1), None);
        assert_eq!(take_out("nope", now()), None);
    }
}
