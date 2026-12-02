//! What the phone and this Mac send each other is sealed between them
//! so nobody in between can read it: the Worker and the line object only carry
//! sealed bytes, and only a phone that saw this Mac's pairing code can make
//! a request it opens. The phone's side is jellysync-proxy
//! src/phone_e2e_client.html; `phone_e2e_vectors.json` keeps both the same.
//!
//! This Mac has a P-256 key in the Keychain. Its public half and a one-time
//! pairing key (ps) travel only in the QR code. The phone makes its own key
//! and proves, through the server, that it saw the code:
//! bind = HMAC-SHA256(ps, "jelly-pair-v1" | its public key). Each request:
//!   k = HKDF-SHA256(ECDH(Mac, one-time key) | ECDH(Mac, phone key),
//!                   salt = pair key, info = "jelly-phone-v1 req|dev|seq|" | one-time public key)
//!   ct = nonce (12) | AES-256-GCM({op, args}), aad "jelly-phone-v1|dev|seq"
//! answered under "resp". seq is a time in ms: one outside five minutes,
//! or seen already, is refused. A tap the phone marked, inside the seal,
//! to wait for this Mac while it sleeps (`q: 1`, kept sealed in the line
//! object: phone_queue.ts there) is opened up to a week late, still once.
//!
//! A hand-in a cloud agent made while this Mac slept is sealed to the same
//! key by the Worker (mac_seal.ts there), so the line object keeps only
//! sealed bytes until the Mac is back.

use aes_gcm::aead::{Aead, KeyInit, Payload};
use aes_gcm::{Aes256Gcm, Key, Nonce};
use base64::engine::general_purpose::URL_SAFE_NO_PAD as B64U;
use base64::Engine as _;
use hkdf::hmac::{Hmac, Mac as _};
use hkdf::Hkdf;
use p256::elliptic_curve::sec1::ToEncodedPoint;
use p256::{PublicKey, SecretKey};
use rand::RngCore;
use serde::{Deserialize, Serialize};
use sha2::Sha256;

use crate::storage::Storage;

/// Where this Mac's key lives in the Keychain (`keychain.rs` service).
const MAC_KEY_ACCOUNT: &str = "phone-mac-key";
const DEVICES: &str = "phone_e2e_devices";
const PENDING: &str = "phone_e2e_pending";
const SEEN: &str = "phone_e2e_seen";
/// A pairing key waits this long for its phone (the code shows for ten).
const PENDING_MS: i64 = 30 * 60_000;
/// A request's time may be this far from this Mac's.
const WINDOW_MS: i64 = 5 * 60_000;
/// A tap marked to wait for this Mac may be this old; the line object keeps one
/// no longer (phone_queue.ts QUEUE_MS).
pub const QUEUE_MS: i64 = 7 * 24 * 60 * 60_000;
/// The waiting taps seen, kept as long as one may come.
const SEEN_QUEUED: &str = "phone_e2e_seen_queued";
const SEEN_QUEUED_MAX: usize = 500;

/// Whether the cloud copy may answer the phone while this Mac sleeps: "on"
/// (as before) or "off". No control yet; the line object reads it at hello.
pub const CLOUD_ANSWERS: &str = "phone_cloud_answers";

/// Whether a new phone waits for the person's OK on this Mac before it may
/// ask anything: on since the confirm screen shipped. New phones wait as
/// `confirmed: false` and `confirm` lets one in; phones paired before stay in.
pub const CONFIRM_ON_MAC: bool = true;

/// "Pair this phone again once", as the phone shows it.
pub const PAIR_AGAIN: &str = "Smart Jelly on your phone now keeps what it sends private between this phone and your Mac. Pair this phone again once: on your Mac, open Settings, Connected apps, Smart Jelly on your phone, and press Add a phone.";

// ---- this Mac's key -------------------------------------------------------------------

/// This Mac's key: read from the Keychain, or made now and kept (read back:
/// a successful call is not proof the write landed).
pub fn mac_key() -> Result<SecretKey, String> {
    if let Some(stored) = crate::keychain::get_item(MAC_KEY_ACCOUNT) {
        let bytes = B64U.decode(stored.trim()).map_err(|_| "this Mac's phone key in the Keychain is not valid".to_string())?;
        return SecretKey::from_slice(&bytes).map_err(|_| "this Mac's phone key in the Keychain is not valid".to_string());
    }
    let key = SecretKey::random(&mut rand::rngs::OsRng);
    let text = B64U.encode(key.to_bytes());
    crate::keychain::set_item(MAC_KEY_ACCOUNT, &text)?;
    match crate::keychain::get_item(MAC_KEY_ACCOUNT) {
        Some(back) if back == text => Ok(key),
        _ => Err("this Mac's phone key was not saved to the Keychain".into()),
    }
}

/// A public key as the phone sends and reads it: 65 bytes, uncompressed.
pub fn public_raw(key: &SecretKey) -> Vec<u8> {
    key.public_key().to_encoded_point(false).as_bytes().to_vec()
}

fn ecdh(key: &SecretKey, raw: &[u8]) -> Option<[u8; 32]> {
    let public = PublicKey::from_sec1_bytes(raw).ok()?;
    let shared = p256::ecdh::diffie_hellman(key.to_nonzero_scalar(), public.as_affine());
    let mut out = [0u8; 32];
    out.copy_from_slice(shared.raw_secret_bytes());
    Some(out)
}

fn hkdf32(ikm: &[u8], salt: &[u8], info: &[u8]) -> [u8; 32] {
    let mut out = [0u8; 32];
    Hkdf::<Sha256>::new(Some(salt), ikm).expand(info, &mut out).expect("32 bytes is a valid HKDF length");
    out
}

// ---- pairing --------------------------------------------------------------------------

/// The phone's proof it saw the code.
pub fn bind_ok(ps: &[u8], dev_pub: &[u8], bind: &str) -> bool {
    let Ok(given) = B64U.decode(bind.trim()) else { return false };
    let Ok(mut mac) = <Hmac<Sha256> as hkdf::hmac::Mac>::new_from_slice(ps) else { return false };
    mac.update(b"jelly-pair-v1");
    mac.update(dev_pub);
    mac.verify_slice(&given).is_ok()
}

pub fn pair_key(ps: &[u8], dev_pub: &[u8]) -> [u8; 32] {
    hkdf32(ps, dev_pub, b"jelly-pair-key-v1")
}

/// A phone this Mac has paired with.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Device {
    pub id: String,
    pub name: String,
    /// Its public key, base64url.
    #[serde(rename = "pub")]
    pub public: String,
    pub pair_key: String,
    pub paired_at: i64,
    /// Seen and confirmed on this Mac. True for now; the confirm-with-a-code
    /// screen will set it.
    pub confirmed: bool,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
struct Pending {
    ps: String,
    until: i64,
}

pub fn devices(storage: &Storage) -> Vec<Device> {
    serde_json::from_str(&storage.get_string_setting(DEVICES, "[]")).unwrap_or_default()
}

fn save_devices(storage: &Storage, list: &[Device]) {
    storage.set_string_setting(DEVICES, &serde_json::to_string(list).unwrap_or_else(|_| "[]".into()));
}

/// A new pairing key for the code about to show, kept until its phone pairs.
pub fn new_pairing(storage: &Storage, now: i64) -> [u8; 32] {
    let mut ps = [0u8; 32];
    rand::rngs::OsRng.fill_bytes(&mut ps);
    let mut list: Vec<Pending> = serde_json::from_str(&storage.get_string_setting(PENDING, "[]")).unwrap_or_default();
    list.retain(|p| p.until > now);
    list.push(Pending { ps: B64U.encode(ps), until: now + PENDING_MS });
    let start = list.len().saturating_sub(5);
    storage.set_string_setting(PENDING, &serde_json::to_string(&list[start..]).unwrap_or_else(|_| "[]".into()));
    ps
}

/// The phones as the line object lists them. A phone this Mac has not seen
/// is added only when its bind matches a pairing key this Mac made (so the
/// server can't add one); a phone the line no longer lists is removed when
/// `full`, since it was removed or unpaired there.
pub fn reconcile(storage: &Storage, listed: &[serde_json::Value], full: bool, now: i64) -> bool {
    let mut have = devices(storage);
    let mut pending: Vec<Pending> = serde_json::from_str(&storage.get_string_setting(PENDING, "[]")).unwrap_or_default();
    pending.retain(|p| p.until > now);
    let mut changed = false;
    for d in listed {
        let s = |k: &str| d.get(k).and_then(|v| v.as_str()).unwrap_or("").to_string();
        let (id, public, bind) = (s("id"), s("dev_pub"), s("bind"));
        if id.is_empty() || have.iter().any(|x| x.id == id) {
            continue;
        }
        let Ok(raw) = B64U.decode(public.as_bytes()) else { continue };
        if PublicKey::from_sec1_bytes(&raw).is_err() {
            continue;
        }
        let Some(at) = pending.iter().position(|p| B64U.decode(p.ps.as_bytes()).is_ok_and(|ps| bind_ok(&ps, &raw, &bind))) else { continue };
        let ps = B64U.decode(pending[at].ps.as_bytes()).unwrap_or_default();
        pending.remove(at);
        let name: String = s("name").chars().take(60).collect();
        have.push(Device { id, name: if name.is_empty() { "Phone".into() } else { name }, public, pair_key: B64U.encode(pair_key(&ps, &raw)), paired_at: d.get("paired_at").and_then(|v| v.as_i64()).unwrap_or(now), confirmed: !CONFIRM_ON_MAC });
        changed = true;
    }
    if full {
        let ids: Vec<&str> = listed.iter().filter_map(|d| d.get("id").and_then(|v| v.as_str())).collect();
        let before = have.len();
        have.retain(|x| ids.contains(&x.id.as_str()));
        changed |= have.len() != before;
    }
    storage.set_string_setting(PENDING, &serde_json::to_string(&pending).unwrap_or_else(|_| "[]".into()));
    if changed {
        save_devices(storage, &have);
    }
    changed
}

/// The four digits this Mac and the phone both show after pairing, so the
/// person can tell it is their own phone (the phone page's confirmCode).
pub fn confirm_code(mac_pub: &[u8], dev_pub: &[u8]) -> String {
    use sha2::Digest;
    let d = Sha256::new().chain_update(b"jelly-confirm-v1").chain_update(mac_pub).chain_update(dev_pub).finalize();
    format!("{:04}", u32::from_be_bytes([d[0], d[1], d[2], d[3]]) % 10_000)
}

/// A phone that paired and waits for the person's OK here. Its code is not
/// sent to the screen: the person types what the phone shows and this Mac
/// checks it: the same code on both screens with a confirm button would
/// add no security.
#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct Waiting {
    pub id: String,
    pub name: String,
    pub paired_at: i64,
    /// Wrong codes it may still take before the request ends.
    pub tries_left: u32,
}

/// Wrong codes a waiting phone may take before its request ends.
pub const CODE_TRIES: u32 = 5;
const TRIES: &str = "phone_e2e_code_tries";

fn tries(storage: &Storage) -> std::collections::HashMap<String, u32> {
    serde_json::from_str(&storage.get_string_setting(TRIES, "{}")).unwrap_or_default()
}

fn save_tries(storage: &Storage, map: &std::collections::HashMap<String, u32>) {
    storage.set_string_setting(TRIES, &serde_json::to_string(map).unwrap_or_else(|_| "{}".into()));
}

pub fn waiting(storage: &Storage) -> Vec<Waiting> {
    let used = tries(storage);
    devices(storage)
        .into_iter()
        .filter(|d| !d.confirmed)
        .map(|d| Waiting { tries_left: CODE_TRIES.saturating_sub(used.get(&d.id).copied().unwrap_or(0)), id: d.id, name: d.name, paired_at: d.paired_at })
        .collect()
}

/// What a code typed on this Mac came to.
#[derive(Serialize, Clone, Debug, PartialEq)]
#[serde(tag = "is", rename_all = "snake_case")]
pub enum Code {
    /// It matches what the phone shows.
    Matches,
    /// It doesn't; this many tries are left.
    Wrong { left: u32 },
    /// The last try was wrong too: the phone is forgotten here (the caller
    /// removes it on the line as well).
    Ended,
    /// No such phone waits here.
    Gone,
}

/// Checks the four numbers the person typed against the code the phone
/// shows, worked out here from the two public keys (the phone page's
/// confirmCode). The typed numbers never leave this Mac.
pub fn check_code(storage: &Storage, mac_pub: &[u8], id: &str, typed: &str) -> Code {
    let Some(d) = devices(storage).into_iter().find(|d| d.id == id && !d.confirmed) else { return Code::Gone };
    let typed: String = typed.chars().filter(|c| c.is_ascii_digit()).collect();
    let want = B64U.decode(d.public.as_bytes()).map(|p| confirm_code(mac_pub, &p)).unwrap_or_default();
    let mut used = tries(storage);
    if !want.is_empty() && typed == want {
        return Code::Matches;
    }
    let n = used.get(id).copied().unwrap_or(0) + 1;
    if n >= CODE_TRIES {
        used.remove(id);
        save_tries(storage, &used);
        forget_device(storage, id);
        return Code::Ended;
    }
    used.insert(id.to_string(), n);
    save_tries(storage, &used);
    Code::Wrong { left: CODE_TRIES - n }
}

/// The person's answer on this Mac. Allow lets the phone in only with the
/// code it shows typed here; Don't allow forgets it here (the caller also
/// removes it on the line).
pub fn confirm(storage: &Storage, mac_pub: &[u8], id: &str, yes: bool, typed: &str) -> Code {
    if yes {
        let code = check_code(storage, mac_pub, id, typed);
        if code != Code::Matches {
            return code;
        }
    }
    let mut have = devices(storage);
    let Some(at) = have.iter().position(|d| d.id == id && !d.confirmed) else { return Code::Gone };
    if yes {
        have[at].confirmed = true;
    } else {
        have.remove(at);
    }
    save_devices(storage, &have);
    let mut used = tries(storage);
    if used.remove(id).is_some() {
        save_tries(storage, &used);
    }
    Code::Matches
}

pub fn forget_device(storage: &Storage, id: &str) {
    let mut have = devices(storage);
    have.retain(|d| d.id != id);
    save_devices(storage, &have);
}

// ---- requests -------------------------------------------------------------------------

/// What a sealed request carried, and how to seal its answer.
pub struct Opened {
    /// The phone that sent it.
    pub dev: String,
    pub op: String,
    pub args: serde_json::Value,
    /// Marked by the phone to wait for this Mac while it sleeps.
    pub queued: bool,
    answer: [u8; 32],
    aad: String,
    seq: i64,
}

/// Why a request was not opened, as the phone is told it.
#[derive(Debug, PartialEq)]
pub enum Refused {
    /// Not a phone this Mac paired with: it pairs again.
    Unknown,
    /// Paired, and not yet allowed on this Mac: it waits.
    Waiting,
    /// Seen already, too old, or not sealed by that phone.
    Bad,
}

fn keys(mac: &SecretKey, dev: &Device, epk: &[u8], seq: i64) -> Option<([u8; 32], [u8; 32])> {
    let dev_pub = B64U.decode(dev.public.as_bytes()).ok()?;
    let salt = B64U.decode(dev.pair_key.as_bytes()).ok()?;
    let mut ikm = Vec::with_capacity(64);
    ikm.extend_from_slice(&ecdh(mac, epk)?);
    ikm.extend_from_slice(&ecdh(mac, &dev_pub)?);
    let tail = format!("|{}|{}|", dev.id, seq);
    let info = |which: &str| [format!("jelly-phone-v1 {which}{tail}").as_bytes(), epk].concat();
    Some((hkdf32(&ikm, &salt, &info("req")), hkdf32(&ikm, &salt, &info("resp"))))
}

/// Opens one request without checking it was not seen before (`open` does).
pub fn open_with(mac: &SecretKey, list: &[Device], frame: &serde_json::Value) -> Result<(Opened, String, i64), Refused> {
    let dev_id = frame.get("dev").and_then(|v| v.as_str()).unwrap_or("");
    let seq = frame.get("seq").and_then(|v| v.as_i64()).ok_or(Refused::Bad)?;
    if frame.get("v").and_then(|v| v.as_i64()) != Some(1) {
        return Err(Refused::Bad);
    }
    let dev = list.iter().find(|d| d.id == dev_id).ok_or(Refused::Unknown)?;
    if !dev.confirmed {
        return Err(Refused::Waiting);
    }
    let epk = B64U.decode(frame.get("epk").and_then(|v| v.as_str()).unwrap_or("").as_bytes()).map_err(|_| Refused::Bad)?;
    let raw = B64U.decode(frame.get("ct").and_then(|v| v.as_str()).unwrap_or("").as_bytes()).map_err(|_| Refused::Bad)?;
    if raw.len() < 12 + 16 {
        return Err(Refused::Bad);
    }
    let (req, answer) = keys(mac, dev, &epk, seq).ok_or(Refused::Bad)?;
    let aad = format!("jelly-phone-v1|{}|{}", dev.id, seq);
    let plain = Aes256Gcm::new(Key::<Aes256Gcm>::from_slice(&req))
        .decrypt(Nonce::from_slice(&raw[..12]), Payload { msg: &raw[12..], aad: aad.as_bytes() })
        .map_err(|_| Refused::Bad)?;
    let v: serde_json::Value = serde_json::from_slice(&plain).map_err(|_| Refused::Bad)?;
    let op = v.get("op").and_then(|o| o.as_str()).unwrap_or("").to_string();
    let args = v.get("args").cloned().filter(|a| a.is_object()).unwrap_or_else(|| serde_json::json!({}));
    let queued = v.get("q").and_then(|q| q.as_i64()) == Some(1);
    Ok((Opened { dev: dev.id.clone(), op, args, queued, answer, aad: format!("jelly-phone-v1 resp|{}|{}", dev.id, seq), seq }, dev.id.clone(), seq))
}

/// Opens a request from a paired phone, once: a seq outside five minutes
/// of now, or one seen already, is refused. A waiting tap may be a week old.
pub fn open(storage: &Storage, frame: &serde_json::Value, now: i64) -> Result<Opened, Refused> {
    let mac = mac_key().map_err(|_| Refused::Bad)?;
    let (opened, dev, seq) = open_with(&mac, &devices(storage), frame)?;
    once(storage, &dev, seq, opened.queued, now)?;
    Ok(opened)
}

/// The time and the once checks, kept apart from the Keychain for the tests.
fn once(storage: &Storage, dev: &str, seq: i64, queued: bool, now: i64) -> Result<(), Refused> {
    let (back, key) = if queued { (QUEUE_MS, SEEN_QUEUED) } else { (WINDOW_MS, SEEN) };
    if seq - now > WINDOW_MS || now - seq > back {
        return Err(Refused::Bad);
    }
    let mut seen: std::collections::HashMap<String, Vec<i64>> = serde_json::from_str(&storage.get_string_setting(key, "{}")).unwrap_or_default();
    let list = seen.entry(dev.to_string()).or_default();
    if list.contains(&seq) {
        return Err(Refused::Bad);
    }
    list.retain(|s| (now - s).abs() <= back);
    list.push(seq);
    let start = list.len().saturating_sub(SEEN_QUEUED_MAX);
    list.drain(..start);
    storage.set_string_setting(key, &serde_json::to_string(&seen).unwrap_or_else(|_| "{}".into()));
    Ok(())
}

/// The answer to an opened request, sealed for that phone only.
pub fn seal_answer(opened: &Opened, plain: &[u8]) -> serde_json::Value {
    let mut nonce = [0u8; 12];
    rand::rngs::OsRng.fill_bytes(&mut nonce);
    seal_answer_with(opened, plain, nonce)
}

fn seal_answer_with(opened: &Opened, plain: &[u8], nonce: [u8; 12]) -> serde_json::Value {
    let ct = Aes256Gcm::new(Key::<Aes256Gcm>::from_slice(&opened.answer))
        .encrypt(Nonce::from_slice(&nonce), Payload { msg: plain, aad: opened.aad.as_bytes() })
        .expect("AES-GCM cannot fail on a buffer");
    serde_json::json!({ "v": 1, "ct": B64U.encode([nonce.as_slice(), ct.as_slice()].concat()) })
}

/// The answer's words as they are written, each part sealed for that phone
/// only, so the phone shows the answer word by word: the same
/// answer key, a fresh nonce, and the part's number in what is
/// authenticated ("jelly-phone-v1 part|dev|seq|n"), so the server can
/// neither read a part nor pass one off as another.
#[derive(Clone)]
pub struct PartSealer {
    key: [u8; 32],
    dev: String,
    seq: i64,
}

impl Opened {
    pub fn part_sealer(&self) -> PartSealer {
        PartSealer { key: self.answer, dev: self.dev.clone(), seq: self.seq }
    }
}

impl PartSealer {
    pub fn seal(&self, n: u64, plain: &[u8]) -> serde_json::Value {
        let mut nonce = [0u8; 12];
        rand::rngs::OsRng.fill_bytes(&mut nonce);
        self.seal_with(n, plain, nonce)
    }

    fn seal_with(&self, n: u64, plain: &[u8], nonce: [u8; 12]) -> serde_json::Value {
        let aad = format!("jelly-phone-v1 part|{}|{}|{n}", self.dev, self.seq);
        let ct = Aes256Gcm::new(Key::<Aes256Gcm>::from_slice(&self.key))
            .encrypt(Nonce::from_slice(&nonce), Payload { msg: plain, aad: aad.as_bytes() })
            .expect("AES-GCM cannot fail on a buffer");
        serde_json::json!({ "v": 1, "ct": B64U.encode([nonce.as_slice(), ct.as_slice()].concat()) })
    }
}

// ---- hand-ins sealed to this Mac ------------------------------------------------------

/// A value the Worker sealed to this Mac's key: {v, epk, ct}.
pub fn open_sealed_to_mac(mac: &SecretKey, v: &serde_json::Value) -> Option<serde_json::Value> {
    if v.get("v").and_then(|x| x.as_i64()) != Some(1) {
        return None;
    }
    let epk = B64U.decode(v.get("epk")?.as_str()?.as_bytes()).ok()?;
    let raw = B64U.decode(v.get("ct")?.as_str()?.as_bytes()).ok()?;
    if raw.len() < 12 + 16 {
        return None;
    }
    let key = hkdf32(&ecdh(mac, &epk)?, &epk, b"jelly-queue-v1");
    let plain = Aes256Gcm::new(Key::<Aes256Gcm>::from_slice(&key)).decrypt(Nonce::from_slice(&raw[..12]), Payload { msg: &raw[12..], aad: b"jelly-queue-v1" }).ok()?;
    serde_json::from_slice(&plain).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vectors() -> serde_json::Value {
        serde_json::from_str(include_str!("phone_e2e_vectors.json")).unwrap()
    }
    fn key(hex: &str) -> SecretKey {
        let bytes: Vec<u8> = (0..hex.len()).step_by(2).map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap()).collect();
        SecretKey::from_slice(&bytes).unwrap()
    }
    fn s<'a>(v: &'a serde_json::Value, k: &str) -> &'a str {
        v[k].as_str().unwrap()
    }

    #[test]
    fn opens_what_the_phone_page_seals_and_seals_what_it_opens() {
        let v = vectors();
        let mac = key(s(&v, "mac_d"));
        assert_eq!(B64U.encode(public_raw(&mac)), s(&v, "mac_pub"));
        let dev_pub = B64U.decode(s(&v, "dev_pub")).unwrap();
        let ps = B64U.decode(s(&v, "ps")).unwrap();
        assert!(bind_ok(&ps, &dev_pub, s(&v, "bind")));
        assert!(!bind_ok(&[0u8; 32], &dev_pub, s(&v, "bind")));
        assert_eq!(B64U.encode(pair_key(&ps, &dev_pub)), s(&v, "pair_key"));
        let dev = Device { id: s(&v, "dev").into(), name: "iPhone".into(), public: s(&v, "dev_pub").into(), pair_key: s(&v, "pair_key").into(), paired_at: 0, confirmed: true };
        let (opened, id, seq) = open_with(&mac, &[dev.clone()], &v["frame"]).map_err(|e| format!("{e:?}")).unwrap();
        assert_eq!((opened.op.as_str(), id.as_str(), seq), ("approve", "dev-1", v["seq"].as_i64().unwrap()));
        assert_eq!(opened.args, v["args"]);
        let nonce: [u8; 12] = B64U.decode(s(&v, "resp_nonce")).unwrap().try_into().unwrap();
        assert_eq!(seal_answer_with(&opened, s(&v, "resp_plain").as_bytes(), nonce), v["resp"]);
        // Another Mac, another phone's id, or a changed byte opens nothing.
        assert!(open_with(&key(&"12".repeat(32)), &[dev.clone()], &v["frame"]).is_err());
        let mut other = v["frame"].clone();
        other["dev"] = "dev-2".into();
        assert_eq!(open_with(&mac, &[dev.clone()], &other).err(), Some(Refused::Unknown));
        let mut later = v["frame"].clone();
        later["seq"] = (v["seq"].as_i64().unwrap() + 1).into();
        assert_eq!(open_with(&mac, &[dev.clone()], &later).err(), Some(Refused::Bad));
        // Not yet confirmed on this Mac: nothing opens (the confirm screen will set it).
        assert_eq!(open_with(&mac, &[Device { confirmed: false, ..dev }], &v["frame"]).err(), Some(Refused::Waiting));
    }

    #[test]
    fn seals_a_part_as_the_phone_page_opens_it() {
        let v = vectors();
        let mac = key(s(&v, "mac_d"));
        let dev = Device { id: s(&v, "dev").into(), name: "iPhone".into(), public: s(&v, "dev_pub").into(), pair_key: s(&v, "pair_key").into(), paired_at: 0, confirmed: true };
        let (opened, _, _) = open_with(&mac, &[dev], &v["frame"]).map_err(|e| format!("{e:?}")).unwrap();
        let nonce: [u8; 12] = B64U.decode(s(&v, "resp_nonce")).unwrap().try_into().unwrap();
        let part = opened.part_sealer().seal_with(v["part_n"].as_u64().unwrap(), s(&v, "part_plain").as_bytes(), nonce);
        assert_eq!(part, v["part"], "the vector the phone page's test opens");
        // Not the final answer's seal, and not part 4's.
        assert_ne!(part, seal_answer_with(&opened, s(&v, "part_plain").as_bytes(), nonce));
        assert_ne!(part, opened.part_sealer().seal_with(4, s(&v, "part_plain").as_bytes(), nonce));
    }

    #[test]
    fn opens_a_waiting_tap_up_to_a_week_late_and_once() {
        let v = vectors();
        let mac = key(s(&v, "mac_d"));
        let dev = Device { id: s(&v, "dev").into(), name: "iPhone".into(), public: s(&v, "dev_pub").into(), pair_key: s(&v, "pair_key").into(), paired_at: 0, confirmed: true };
        let (tap, id, seq) = open_with(&mac, &[dev.clone()], &v["tap_frame"]).map_err(|e| format!("{e:?}")).unwrap();
        assert!(tap.queued);
        assert_eq!((tap.op.as_str(), tap.args.clone()), ("done", serde_json::json!({ "task_id": "k1" })));
        let (live, _, live_seq) = open_with(&mac, &[dev], &v["frame"]).map_err(|e| format!("{e:?}")).unwrap();
        assert!(!live.queued);
        let st = Storage::in_memory_for_tests();
        let days = |n: i64| n * 24 * 60 * 60_000;
        // Three days late: the waiting tap opens, once; a live one does not.
        assert_eq!(once(&st, &id, seq, true, seq + days(3)), Ok(()));
        assert_eq!(once(&st, &id, seq, true, seq + days(3) + 1), Err(Refused::Bad));
        assert_eq!(once(&st, &id, live_seq, false, live_seq + days(3)), Err(Refused::Bad));
        // Past the week, or from the future: refused.
        assert_eq!(once(&st, &id, seq + 7, true, seq + 7 + QUEUE_MS + 1), Err(Refused::Bad));
        assert_eq!(once(&st, &id, seq + 8, true, seq + 8 - WINDOW_MS - 1), Err(Refused::Bad));
        // A live request still opens once, within five minutes.
        assert_eq!(once(&st, &id, live_seq, false, live_seq + 1_000), Ok(()));
        assert_eq!(once(&st, &id, live_seq, false, live_seq + 2_000), Err(Refused::Bad));
    }

    #[test]
    fn shows_the_same_four_digits_as_the_phone_and_confirms_one_phone() {
        let v = vectors();
        let mac_pub = B64U.decode(s(&v, "mac_pub")).unwrap();
        let dev_pub = B64U.decode(s(&v, "dev_pub")).unwrap();
        assert_eq!(confirm_code(&mac_pub, &dev_pub), s(&v, "confirm_code"));
        let st = Storage::in_memory_for_tests();
        save_devices(&st, &[Device { id: "d1".into(), name: "iPhone".into(), public: s(&v, "dev_pub").into(), pair_key: s(&v, "pair_key").into(), paired_at: 1, confirmed: false }, Device { id: "d2".into(), name: "iPhone".into(), public: s(&v, "dev_pub").into(), pair_key: s(&v, "pair_key").into(), paired_at: 1, confirmed: false }]);
        let code = s(&v, "confirm_code");
        let wrong = format!("{:04}", (code.parse::<u32>().unwrap() + 1) % 10_000);
        // Allow needs the code the phone shows, typed here; a wrong one counts.
        assert_eq!(confirm(&st, &mac_pub, "d1", true, &wrong), Code::Wrong { left: 4 });
        assert_eq!(waiting(&st).iter().map(|w| (w.id.as_str(), w.tries_left)).collect::<Vec<_>>(), vec![("d1", 4), ("d2", 5)]);
        assert_eq!(check_code(&st, &mac_pub, "d1", &format!(" {code} ")), Code::Matches);
        assert_eq!(confirm(&st, &mac_pub, "d1", true, &code), Code::Matches);
        assert_eq!(confirm(&st, &mac_pub, "d1", true, &code), Code::Gone);
        // Five wrong tries end the request: the phone is forgotten here.
        for left in (1..5).rev() {
            assert_eq!(check_code(&st, &mac_pub, "d2", &wrong), Code::Wrong { left });
        }
        assert_eq!(check_code(&st, &mac_pub, "d2", &wrong), Code::Ended);
        assert_eq!(check_code(&st, &mac_pub, "d2", &code), Code::Gone);
        assert_eq!(devices(&st).iter().map(|d| (d.id.as_str(), d.confirmed)).collect::<Vec<_>>(), vec![("d1", true)]);
    }

    #[test]
    fn opens_a_hand_in_the_worker_sealed_to_this_mac() {
        let v = vectors();
        let mac = key(s(&v, "mac_d"));
        let plain = open_sealed_to_mac(&mac, &v["queue"]).unwrap();
        assert_eq!(plain, serde_json::from_str::<serde_json::Value>(s(&v, "queue_plain")).unwrap());
        assert!(open_sealed_to_mac(&key(&"12".repeat(32)), &v["queue"]).is_none());
    }

    #[test]
    fn adds_only_a_phone_that_saw_this_macs_code_and_drops_one_the_line_removed() {
        let s = Storage::in_memory_for_tests();
        let v = vectors();
        let ps = new_pairing(&s, 1_000);
        // A phone the server made up: no code from this Mac behind its bind.
        let forged = serde_json::json!({ "id": "x", "name": "iPhone", "dev_pub": v["dev_pub"], "bind": v["bind"] });
        assert!(!reconcile(&s, &[forged], false, 2_000));
        assert!(devices(&s).is_empty());
        // The real one, with this Mac's code.
        let dev_pub = B64U.decode(v["dev_pub"].as_str().unwrap()).unwrap();
        let mut mac = <Hmac<Sha256> as hkdf::hmac::Mac>::new_from_slice(&ps).unwrap();
        mac.update(b"jelly-pair-v1");
        mac.update(&dev_pub);
        let bind = B64U.encode(mac.finalize().into_bytes());
        let real = serde_json::json!({ "id": "d1", "name": "iPhone", "dev_pub": v["dev_pub"], "bind": bind, "paired_at": 1_500 });
        assert!(reconcile(&s, &[real.clone()], false, 2_000));
        assert_eq!(devices(&s)[0].pair_key, B64U.encode(pair_key(&ps, &dev_pub)));
        // The code works once.
        let again = serde_json::json!({ "id": "d2", "name": "iPhone", "dev_pub": v["dev_pub"], "bind": bind });
        assert!(!reconcile(&s, &[real.clone(), again], false, 2_000));
        assert_eq!(devices(&s).len(), 1);
        // Removed on the line: gone here too.
        assert!(reconcile(&s, &[], true, 3_000));
        assert!(devices(&s).is_empty());
        // A code past its half hour pairs nothing.
        let late = new_pairing(&s, 10_000);
        let mut mac = <Hmac<Sha256> as hkdf::hmac::Mac>::new_from_slice(&late).unwrap();
        mac.update(b"jelly-pair-v1");
        mac.update(&dev_pub);
        let late_bind = B64U.encode(mac.finalize().into_bytes());
        assert!(!reconcile(&s, &[serde_json::json!({ "id": "d3", "dev_pub": v["dev_pub"], "bind": late_bind })], false, 10_000 + PENDING_MS + 1));
    }
}
