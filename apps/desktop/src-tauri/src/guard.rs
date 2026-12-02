//! Auto-Blinding Privacy Guard -- the state machine from
//! JELLYSYNC_AI_ARCHITECTURE_V3.md §3, described there as "the
//! highest-priority component" and required to be reliable before any
//! capture ships to real usage. Gates `capture.rs` rather than running
//! independently: the capture engine consults `evaluate()`/`should_capture()`
//! once per poll iteration, *before* doing a full AX walk, so a trip
//! prevents that walk from ever happening (§3.3.1's "Halt" step).
//!
//! Implements OFF / ACTIVE / BLINDED / PAUSED -- the four states that
//! actually gate whether capture runs. FOCUS (an ACTIVE variant restricted
//! to a user-defined app allow-list, §3.1) is not implemented -- it needs
//! its own allow-list config UI and is tracked as a follow-up, not core to
//! whether blinding itself works.
//!
//! Trigger sources implemented (§3.2): the protected-app deny-list and the
//! sensitive-filename/path pattern match. The latter is scoped down from
//! "filesystem watcher" (not built yet, no file capture layer exists) to
//! "pattern match against the window title already being read for
//! capture" -- same trigger patterns, a narrower source; a real filesystem
//! watcher is Phase 2 work.

use crate::notify;
use crate::storage::Storage;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter, Manager};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GuardState {
    Off,
    Active,
    Blinded,
    Paused,
}

impl GuardState {
    pub fn as_str(self) -> &'static str {
        match self {
            GuardState::Off => "off",
            GuardState::Active => "active",
            GuardState::Blinded => "blinded",
            GuardState::Paused => "paused",
        }
    }
}

#[derive(Clone, serde::Serialize)]
pub struct GuardStateEvent {
    pub state: String,
    pub reason: Option<String>,
}

/// Protected-app deny-list (§3.2.2) -- password managers and similar apps
/// where Jellysync should never read on-screen text. Trips purely on the
/// app being frontmost, no content inspection needed.
const PROTECTED_APPS: &[&str] = &[
    "1Password",
    "1Password 7",
    "1Password 8",
    "Bitwarden",
    "Vault",
    "KeePassXC",
    "LastPass",
    "Keychain Access",
];

/// Sensitive filename/path shapes (§3.2.1), matched against the focused
/// window's title (see module doc for the filesystem-watcher scope note).
const SENSITIVE_PATTERNS: &[&str] = &[
    ".env",
    ".pem",
    ".key",
    "id_rsa",
    "credentials.json",
    ".p12",
    ".keystore",
    // Anything that calls itself private or credential-shaped is left
    // unread. Matched case-insensitively against the
    // window's title. Over-reaching on purpose: a "Private channel" in
    // Slack goes unread rather than a password file being read.
    ".ovpn",
    "password",
    "passcode",
    "secret",
    "credential",
    "private",
    "confidential",
    "wallet",
    "seed phrase",
    "recovery code",
    "backup code",
    "authenticator",
    "2fa",
    "incognito",
    "inprivate",
    // Where a key is shown once and never again (2026-10-05: a "Save
    // your key" dialog was on screen while Jelly read the tab; the
    // scrubber took the key, but the page should never be read).
    "api key",
    "api keys",
    "access token",
    "access tokens",
    "personal access token",
    "secret key",
];

/// Banking and payments, in a window's title. The app promises that
/// banking is never read, and this is what enforces it: without it a
/// bank's one-time-password page in the browser would be read like any
/// other page.
///
/// Short words match only as whole words ("bank" in "IDFC FIRST Bank",
/// not in "Bankruptcy law.pdf"; "otp" not in "Otpinion"); phrases match
/// anywhere. Over-reaching on purpose, like `SENSITIVE_PATTERNS`: a "food
/// bank" page goes unread rather than a bank account being read.
const BANKING_WORDS: &[&str] = &["bank", "banking", "netbanking", "ebanking", "billdesk", "otp", "upi", "3ds", "ifsc", "neft", "rtgs"];
const BANKING_PHRASES: &[&str] = &[
    "net banking",
    "internet banking",
    "online banking",
    "mobile banking",
    "one time password",
    "one-time password",
    "payment gateway",
    "3d secure",
    "3-d secure",
    "verified by visa",
    "mastercard securecode",
    "mastercard id check",
    "safekey",
    "secure checkout",
    "card details",
    "account statement",
];

/// Bank, card, payment and brokerage sites, matched against the page's
/// host when the browser exposes it. Any host with "bank" in it counts
/// too (hdfcbank.com, idfcfirstbank.com, bankofamerica.com).
const BANKING_HOSTS: &[&str] = &[
    "chase.com", "wellsfargo.com", "citi.com", "barclays.co.uk", "barclays.com", "hsbc.com", "hsbc.co.in", "hsbc.co.uk",
    "kotak.com", "onlinesbi.sbi", "sbi.co.in", "americanexpress.com", "capitalone.com", "discover.com", "schwab.com",
    "fidelity.com", "vanguard.com", "robinhood.com", "coinbase.com", "binance.com", "zerodha.com", "groww.in", "upstox.com",
    "revolut.com", "wise.com", "monzo.com", "n26.com", "paypal.com", "billdesk.com", "payu.in", "ccavenue.com",
    "paytm.com", "phonepe.com", "checkout.stripe.com", "checkout.razorpay.com", "api.razorpay.com", "cred.club",
];

/// Crypto and wallets: never read, in any app, on any site. Three layers, like banking: the app itself, the
/// window's title, and the page's host.
///
/// Native wallet and exchange apps, matched on the app's name. Any app
/// whose name has "wallet" or "crypto" in it counts too
/// (`crypto_app`). Not "Gemini": Google's Gemini app has that name; the
/// exchange is caught by its host.
const CRYPTO_APPS: &[&str] = &[
    "Ledger Live", "Ledger Wallet", "Trezor Suite", "Exodus", "Electrum", "Sparrow", "Wasabi Wallet", "BlueWallet",
    "Atomic Wallet", "Bitcoin Core", "Feather Wallet", "Monero GUI Wallet", "Coinbase", "Coinbase Wallet", "Binance",
    "Kraken", "Kraken Pro", "OKX", "Bybit", "KuCoin", "Bitget", "Crypto.com", "Phantom", "MetaMask", "Trust Wallet",
    "Rabby Wallet", "Rainbow", "Zerion", "Frame", "Keplr", "Backpack", "Uniswap", "WazirX", "CoinDCX", "CoinSwitch",
    "ZebPay", "Mudrex", "Giottus", "Bitbns", "Unocoin",
];

/// Crypto in a window's title. Short words match only as whole words
/// ("eth" in "ETH price", not in "Method"); phrases anywhere. "wallet" is
/// already in `SENSITIVE_PATTERNS`. Over-reaching on purpose: a news
/// article about bitcoin goes unread rather than a wallet being read.
const CRYPTO_WORDS: &[&str] = &[
    "crypto", "cryptocurrency", "cryptocurrencies", "bitcoin", "btc", "ethereum", "eth", "solana", "sol", "usdt", "usdc",
    "tether", "dogecoin", "doge", "xrp", "litecoin", "monero", "blockchain", "web3", "defi", "nft", "nfts", "dex", "dapp",
    "metamask", "coinbase", "binance", "kraken", "bybit", "kucoin", "okx", "bitget", "wazirx", "coindcx", "coinswitch",
    "zebpay", "mudrex", "giottus", "bitbns", "unocoin", "etherscan", "solscan", "bscscan", "uniswap", "opensea", "trezor",
    "staking", "airdrop", "memecoin", "altcoin", "satoshi", "sats",
];
const CRYPTO_PHRASES: &[&str] = &[
    "seed phrase", "recovery phrase", "secret recovery phrase", "mnemonic phrase", "private key", "connect wallet",
    "ledger live", "trust wallet", "phantom wallet", "crypto.com", "gas fee", "swap tokens",
];

/// Exchanges, wallets, DeFi, NFT markets, block explorers and price sites,
/// matched against the page's host. Any host label containing "crypto",
/// "wallet", "coin" or "bitcoin" counts too (coinbase.com, coindcx.com,
/// bitcoin.org, cryptowallet.app).
const CRYPTO_HOSTS: &[&str] = &[
    "binance.com", "kraken.com", "okx.com", "bybit.com", "kucoin.com", "gemini.com", "bitget.com", "gate.io", "htx.com",
    "mexc.com", "bitfinex.com", "bitstamp.net", "wazirx.com", "zebpay.com", "mudrex.com", "giottus.com", "bitbns.com",
    "metamask.io", "phantom.app", "phantom.com", "rabby.io", "rainbow.me", "zerion.io", "ledger.com", "trezor.io",
    "exodus.com", "electrum.org", "keplr.app", "backpack.app", "safe.global", "uniswap.org", "pancakeswap.finance",
    "1inch.io", "curve.fi", "aave.com", "lido.fi", "jup.ag", "raydium.io", "hyperliquid.xyz", "pump.fun",
    "polymarket.com", "opensea.io", "blur.io", "magiceden.io", "etherscan.io", "bscscan.com", "solscan.io",
    "polygonscan.com", "arbiscan.io", "basescan.org", "blockchain.com", "mempool.space", "blockstream.info",
    "dexscreener.com", "dextools.io", "debank.com", "walletconnect.com", "reown.com", "binance.us", "mudrex.co",
];

/// Identity and tax documents, by window title. Words match whole;
/// phrases anywhere.
const DOCUMENT_WORDS: &[&str] = &["aadhaar", "aadhar", "eaadhaar", "passport", "payslip", "ssn", "digilocker"];
const DOCUMENT_PHRASES: &[&str] = &[
    "e-aadhaar", "pan card", "bank statement", "account statement", "statement of account", "salary slip",
    "pay slip", "form 16", "form-16", "tax return", "itr-v", "driving licence", "driving license", "voter id",
    "social security",
];

/// Where identity documents are downloaded: UIDAI, DigiLocker, the income
/// tax and passport portals.
const DOCUMENT_HOSTS: &[&str] = &["uidai.gov.in", "digilocker.gov.in", "incometax.gov.in", "passportindia.gov.in", "onlineservices.proteantech.in", "ssa.gov"];

fn document_title(title: &str) -> Option<&'static str> {
    let lower = title.to_lowercase();
    if let Some(p) = DOCUMENT_PHRASES.iter().copied().find(|p| lower.contains(p)) {
        return Some(p);
    }
    let words: Vec<&str> = lower.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).collect();
    DOCUMENT_WORDS.iter().copied().find(|w| words.contains(w))
}

fn document_url(url: &str) -> Option<String> {
    let host = url_host(url)?;
    DOCUMENT_HOSTS.iter().any(|d| host == *d || host.ends_with(&format!(".{d}"))).then_some(host)
}

/// The crypto app this is, when it is one.
fn crypto_app(app_name: &str) -> Option<String> {
    if CRYPTO_APPS.iter().any(|a| app_name.eq_ignore_ascii_case(a)) {
        return Some(app_name.to_string());
    }
    let lower = app_name.to_lowercase();
    (lower.contains("wallet") || lower.contains("crypto") || lower.contains("bitcoin")).then(|| app_name.to_string())
}

fn crypto_title(title: &str) -> Option<&'static str> {
    let lower = title.to_lowercase();
    if let Some(p) = CRYPTO_PHRASES.iter().copied().find(|p| lower.contains(p)) {
        return Some(p);
    }
    let words: Vec<&str> = lower.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).collect();
    CRYPTO_WORDS.iter().copied().find(|w| words.contains(w))
}

/// The crypto site a page URL belongs to, when it is one.
pub fn crypto_url(url: &str) -> Option<String> {
    let host = url_host(url)?;
    let labels: Vec<&str> = host.split('.').collect();
    let named = labels[..labels.len().saturating_sub(1)]
        .iter()
        .any(|l| l.contains("crypto") || l.contains("wallet") || l.contains("coin") || l.contains("bitcoin"));
    if named || CRYPTO_HOSTS.iter().any(|d| host == *d || host.ends_with(&format!(".{d}"))) {
        return Some(host);
    }
    None
}

fn url_host(url: &str) -> Option<String> {
    let rest = url.split_once("://").map(|(_, r)| r).unwrap_or(url);
    let host = rest.split(['/', '?', '#']).next().unwrap_or("").split(':').next().unwrap_or("").to_lowercase();
    (!host.is_empty()).then_some(host)
}

/// A page Jelly must never read: banking or crypto.
pub fn never_read_url(url: &str) -> Option<String> {
    banking_url(url).or_else(|| crypto_url(url)).or_else(|| document_url(url))
}

/// An app Jelly must never read, whatever the reader's list says:
/// password managers and crypto. Nothing may offer to read one.
pub fn never_read_app(app_name: &str) -> bool {
    protected_app(app_name).is_some()
}

/// A protected app, by name: password managers and crypto.
fn protected_app(app_name: &str) -> Option<String> {
    PROTECTED_APPS.iter().find(|p| app_name.eq_ignore_ascii_case(p)).map(|p| p.to_string()).or_else(|| crypto_app(app_name))
}

fn banking_title(title: &str) -> Option<&'static str> {
    let lower = title.to_lowercase();
    if let Some(p) = BANKING_PHRASES.iter().copied().find(|p| lower.contains(p)) {
        return Some(p);
    }
    let words: Vec<&str> = lower.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).collect();
    BANKING_WORDS.iter().copied().find(|w| words.contains(w))
}

/// The banking site a page URL belongs to, when it is one.
pub fn banking_url(url: &str) -> Option<String> {
    let rest = url.split_once("://").map(|(_, r)| r).unwrap_or(url);
    let host = rest.split(['/', '?', '#']).next().unwrap_or("").split(':').next().unwrap_or("").to_lowercase();
    if host.is_empty() {
        return None;
    }
    let first_label = host.split('.').next().unwrap_or("");
    let bank_in_host = host.split('.').take(host.split('.').count().saturating_sub(1)).any(|l| l.contains("bank"));
    if bank_in_host || first_label == "netbanking" {
        return Some(host);
    }
    BANKING_HOSTS
        .iter()
        .find(|d| host == **d || host.ends_with(&format!(".{d}")))
        .map(|_| host.clone())
}

/// Whether a stored event is banking: its window title, or the page URL
/// its content leads with (`URL: ...`, as capture stores it).
pub fn is_banking_event(window_title: Option<&str>, content: &str) -> bool {
    window_title.and_then(banking_title).is_some()
        || content.lines().next().and_then(|l| l.strip_prefix("URL: ")).and_then(banking_url).is_some()
}

/// Whether a stored event is anything Jelly must never read: banking or
/// crypto, by window title or page URL.
pub fn is_never_read_event(window_title: Option<&str>, content: &str) -> bool {
    is_banking_event(window_title, content)
        || window_title.and_then(crypto_title).is_some()
        || window_title.and_then(document_title).is_some()
        || content.lines().next().and_then(|l| l.strip_prefix("URL: ")).and_then(document_url).is_some()
        || crate::scrub::document_on_screen(content).is_some()
        || content.lines().next().and_then(|l| l.strip_prefix("URL: ")).and_then(crypto_url).is_some()
}

/// The same, for a stored event's app as well.
pub fn is_never_read_capture(app_name: &str, window_title: Option<&str>, content: &str) -> bool {
    crypto_app(app_name).is_some() || is_never_read_event(window_title, content)
}

/// Once, after banking started being enforced (2026-10-05): removes what
/// was read from banking before it was -- the raw captures and their place
/// in the memory index, and the episodes written about them (through the
/// same verified forget the Memory screen uses). Marked done in settings.
pub fn sweep_never_read(app: &AppHandle) {
    // v1 swept banking (2026-10-05); v2 sweeps banking and crypto, the
    // same day crypto joined the never-read list; v3 adds identity, tax and
    // bank documents (2026-10-10).
    const DONE: &str = "never_read_sweep_v3";
    let storage = app.state::<Storage>();
    if storage.get_bool_setting(DONE, false) {
        return;
    }
    let ids = storage.event_ids_where_app(is_never_read_capture);
    let removed = storage.delete_events_by_ids(&ids);
    if !ids.is_empty() {
        if let Some(vectors) = app.try_state::<crate::vector_store::VectorStore>() {
            let _ = crate::rt::block_on(vectors.delete_ids(&ids));
        }
    }
    let mut episodes = 0;
    for (id, text) in storage.episode_texts() {
        if episode_is_never_read(&text) && crate::commands::forget_apply_inner(app, &storage, "episode", &id).is_ok() {
            episodes += 1;
        }
    }
    storage.set_bool_setting(DONE, true);
    println!("[guard] never-read sweep (banking, crypto, documents): {removed} capture(s) and {episodes} episode(s) removed");
}

/// An episode written about banking or crypto. Episodes are prose, so the
/// short crypto words that are fine in a window title ("sol", "eth",
/// "dex") are not used here: forgetting a day because it said "sol" would
/// lose real memory for nothing.
fn episode_is_never_read(text: &str) -> bool {
    if banking_title(text).is_some() {
        return true;
    }
    let lower = text.to_lowercase();
    // Documents by their own names only: "passport" or "social security"
    // in a day's prose is as likely travel or news as the document itself.
    if DOCUMENT_PHRASES.iter().filter(|p| **p != "social security").any(|p| lower.contains(p))
        || ["aadhaar", "aadhar", "eaadhaar", "payslip", "digilocker"].iter().any(|w| lower.contains(w))
    {
        return true;
    }
    if CRYPTO_PHRASES.iter().any(|p| lower.contains(p)) {
        return true;
    }
    let words: Vec<&str> = lower.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).collect();
    CRYPTO_WORDS.iter().filter(|w| w.len() > 4).any(|w| words.contains(w))
}

/// Case-insensitive: titles come as the app wrote them.
fn sensitive_title(title: &str) -> Option<&'static str> {
    let lower = title.to_lowercase();
    SENSITIVE_PATTERNS.iter().copied().find(|p| lower.contains(p)).or_else(|| banking_title(title)).or_else(|| crypto_title(title)).or_else(|| document_title(title))
}

/// §3.3.6 -- quiet resume after the trigger condition has been clear for
/// this long, unless the user manually paused.
const RESUME_DEBOUNCE: Duration = Duration::from_secs(2);

pub struct PrivacyGuard {
    state: Mutex<GuardState>,
    manually_paused: AtomicBool,
    trigger_clear_since: Mutex<Option<Instant>>,
    /// The window (app, title) a banking URL tripped on. Its title alone
    /// may say nothing, so without this the next poll would clear and read
    /// the page again; it stays blind until a different window is in front.
    banking_window: Mutex<Option<(String, Option<String>)>>,
}

impl PrivacyGuard {
    pub fn new() -> Self {
        Self {
            state: Mutex::new(GuardState::Off),
            manually_paused: AtomicBool::new(false),
            trigger_clear_since: Mutex::new(None),
            banking_window: Mutex::new(None),
        }
    }

    pub fn state(&self) -> GuardState {
        *self.state.lock().unwrap()
    }

    /// True only in ACTIVE -- the one state where the capture engine
    /// should actually walk AX text and emit it anywhere.
    pub fn should_capture(&self) -> bool {
        self.state() == GuardState::Active
    }

    fn set_state(&self, app: &AppHandle, new: GuardState, reason: Option<String>) {
        {
            let mut state = self.state.lock().unwrap();
            if *state == new {
                return;
            }
            *state = new;
        }
        println!("[guard] -> {} ({})", new.as_str(), reason.as_deref().unwrap_or("-"));
        // Counted for the daily usage row: how often the reader pauses,
        // and how often Jelly looks away by itself.
        match new {
            GuardState::Paused => app.state::<Storage>().mark_usage("paused"),
            GuardState::Blinded => app.state::<Storage>().mark_usage("privacy_lookaway"),
            _ => {}
        }
        let _ = app.emit(
            "guard-state",
            GuardStateEvent {
                state: new.as_str().to_string(),
                reason,
            },
        );
    }

    pub fn turn_on(&self, app: &AppHandle) {
        self.manually_paused.store(false, Ordering::SeqCst);
        *self.trigger_clear_since.lock().unwrap() = None;
        self.set_state(app, GuardState::Active, None);
    }

    pub fn turn_off(&self, app: &AppHandle) {
        self.manually_paused.store(false, Ordering::SeqCst);
        self.set_state(app, GuardState::Off, None);
    }

    pub fn pause(&self, app: &AppHandle) {
        if self.state() == GuardState::Off {
            return;
        }
        self.manually_paused.store(true, Ordering::SeqCst);
        self.set_state(app, GuardState::Paused, None);
    }

    pub fn resume(&self, app: &AppHandle) {
        if self.state() == GuardState::Off {
            return;
        }
        self.manually_paused.store(false, Ordering::SeqCst);
        *self.trigger_clear_since.lock().unwrap() = None;
        self.set_state(app, GuardState::Active, None);
    }

    /// §3.2.3 -- manual trigger (hotkey/tray in the real design; a button
    /// in the Activity Log view here, since there's no tray/hotkey yet).
    pub fn blind_now(&self, app: &AppHandle, storage: &Storage) {
        if self.state() == GuardState::Off || self.state() == GuardState::Paused {
            return;
        }
        self.trip(app, storage, "manual", "user-triggered");
    }

    /// Called once per capture poll iteration, before any AX text walk.
    /// Trips to BLINDED on a match; otherwise, if currently BLINDED, tracks
    /// how long the trigger has been clear and auto-resumes after the
    /// debounce (unless the user manually paused in the meantime).
    pub fn evaluate(&self, app: &AppHandle, storage: &Storage, app_name: &str, window_title: Option<&str>) {
        let current = self.state();
        if current == GuardState::Off || current == GuardState::Paused {
            return;
        }

        if let Some(matched) = protected_app(app_name) {
            self.trip(app, storage, "protected_app", &matched);
            return;
        }
        if let Some(pat) = window_title.and_then(sensitive_title) {
            self.trip(app, storage, "file_pattern", pat);
            return;
        }
        {
            let mut banking = self.banking_window.lock().unwrap();
            let here = (app_name.to_string(), window_title.map(str::to_string));
            if banking.as_ref() == Some(&here) {
                return; // still on the banking page: stay blind, read nothing
            }
            *banking = None;
        }

        self.note_clear(app);
    }

    /// After a browser page was read and its URL is known: a banking site
    /// blinds capture, and the caller drops what was read without storing
    /// it. Returns whether it tripped.
    pub fn evaluate_url(&self, app: &AppHandle, storage: &Storage, app_name: &str, window_title: Option<&str>, url: Option<&str>) -> bool {
        let Some(host) = url.and_then(never_read_url) else { return false };
        *self.banking_window.lock().unwrap() = Some((app_name.to_string(), window_title.map(str::to_string)));
        let kind = if url.and_then(banking_url).is_some() { "banking_site" } else { "crypto_site" };
        self.trip(app, storage, kind, &host);
        true
    }

    /// Pure version of `evaluate`'s trigger match, for capture sources
    /// that should *skip* a sensitive window rather than blind the whole
    /// engine -- a background Slack window titled ".env discussion" is a
    /// reason not to read that window, not to stop watching the screen.
    pub fn would_trip(app_name: &str, window_title: Option<&str>) -> bool {
        if protected_app(app_name).is_some() {
            return true;
        }
        window_title.and_then(sensitive_title).is_some()
    }

    fn trip(&self, app: &AppHandle, storage: &Storage, trigger_type: &str, detail: &str) {
        *self.trigger_clear_since.lock().unwrap() = None;
        let already_blinded = self.state() == GuardState::Blinded;
        self.set_state(
            app,
            GuardState::Blinded,
            Some(format!("{trigger_type}: {detail}")),
        );
        if !already_blinded {
            // Metadata only, never content (§3.3.5) -- `detail` here is
            // always an app name or a matched *pattern string* like ".env",
            // never the actual window title or captured text.
            storage.record_blind_event(trigger_type, detail);
            // Human words, not the trigger's internal name: this is read
            // in the notch island, where "matched protected_app" would be
            // a puzzle rather than reassurance.
            let body = if trigger_type == "protected_app" {
                format!("{detail} is private, so nothing is read there")
            } else {
                format!("That window looks sensitive ({detail})")
            };
            notify::show(app, "Jelly looked away", &body);
        }
    }

    fn note_clear(&self, app: &AppHandle) {
        if self.state() != GuardState::Blinded || self.manually_paused.load(Ordering::SeqCst) {
            return;
        }
        let mut clear_since = self.trigger_clear_since.lock().unwrap();
        let first_clear = *clear_since.get_or_insert_with(Instant::now);
        if first_clear.elapsed() >= RESUME_DEBOUNCE {
            *clear_since = None;
            drop(clear_since);
            self.set_state(app, GuardState::Active, None);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identity_and_bank_documents_are_never_read() {
        for title in ["e-Aadhaar_1234.pdf", "Aadhaar card.pdf", "Passport scan.pdf", "PAN Card.pdf", "Bank Statement Sep.pdf", "Payslip_Sep_2026.pdf", "Form 16 FY26"] {
            assert!(sensitive_title(title).is_some(), "{title} should not be read");
        }
        assert!(never_read_url("https://myaadhaar.uidai.gov.in/genricDownloadAadhaar").is_some());
        assert!(never_read_url("https://www.digilocker.gov.in/").is_some());
        // A capture of the letter, by its text, even under a plain file name.
        assert!(is_never_read_capture("Preview", Some("1791627398-unlocked.pdf"), "Enrolment No.: 0000/00123/45678\nAadhaar no. issued: 26/09/2017"));
        assert!(episode_is_never_read("Opened the e-Aadhaar letter in Preview."));
        // Ordinary work is untouched.
        assert!(sensitive_title("Q3 launch plan.pdf").is_none());
        assert!(!is_never_read_capture("Preview", Some("Q3 launch plan.pdf"), "Launch on Monday, deck is ready."));
    }

    #[test]
    fn banking_windows_are_never_read() {
        for title in [
            "IDFC FIRST Bank - SiHub e-Mandates - Google Chrome – Sam",
            "HDFC Bank NetBanking",
            "Internet Banking | ICICI",
            "BillDesk - Payment",
            "IDFC OTP Page - Google Chrome",
            "Enter OTP",
            "3D Secure Authentication",
            "Verified by Visa",
            "Bank of America | Online Banking",
            "UPI PIN",
            "Account Statement - Q3.pdf",
        ] {
            assert!(PrivacyGuard::would_trip("Google Chrome", Some(title)), "{title}");
        }
    }

    #[test]
    fn ordinary_windows_are_still_read() {
        for title in [
            "Bankruptcy law notes.pdf",
            "Otpinion – Mobile Survey",
            "Embankment Road cafe - Google Maps",
            "Pricing – Smart Jelly",
            "WhatsApp",
            "Q3 roadmap — Notion",
        ] {
            assert!(!PrivacyGuard::would_trip("Google Chrome", Some(title)), "{title}");
        }
    }

    /// After the staging app has run the sweep: what banking is left in its
    /// database. `JELLY_ENV=staging cargo test --lib db_banking_left -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn db_banking_left() {
        let Some(storage) = crate::storage::Storage::open_copy_for_tests() else { return };
        let events = storage.event_ids_where_app(is_never_read_capture).len();
        let episodes = storage.episode_texts().iter().filter(|(_, t)| episode_is_never_read(t)).count();
        eprintln!("sweep done: {} | banking/crypto captures left: {events} | episodes left: {episodes}", storage.get_bool_setting("never_read_sweep_v2", false));
    }

    /// What was captured from OpenAI's key pages, and whether a key got
    /// through the scrubber or out to a model.
    /// `JELLY_ENV=staging cargo test --lib db_key_page_check -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn db_key_page_check() {
        let Some(storage) = crate::storage::Storage::open_copy_for_tests() else { return };
        for row in storage.rows_as_json(
            "SELECT id, ts_utc, app_name, window_title, length(content) AS chars,
                    instr(content, 'sk-proj-') > 0 AS raw_key, instr(content, '[REDACTED:openai') > 0 AS redacted
             FROM events WHERE window_title LIKE '%OpenAI%' OR window_title LIKE '%API key%'
             ORDER BY ts_utc DESC LIMIT 15",
        ) {
            eprintln!("{row}");
        }
        eprintln!("--- ledger rows mentioning a raw key");
        for row in storage.rows_as_json("SELECT purpose, at, body FROM egress_log WHERE body LIKE '%sk-proj-%' ORDER BY at DESC LIMIT 10") {
            let body = row["body"].as_str().unwrap_or_default();
            // Never print a key: only its first characters and length.
            for (i, _) in body.match_indices("sk-proj-") {
                let tail: String = body[i + 8..].chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-').collect();
                let before: String = body[..i].chars().rev().take(50).collect::<Vec<_>>().into_iter().rev().collect();
                eprintln!("{} {}: ...{:?} sk-proj-{}… ({} chars after prefix)", row["purpose"], row["at"], before.replace('\n', " "), tail.chars().take(6).collect::<String>(), tail.len());
            }
        }
    }

    #[test]
    fn crypto_and_wallets_are_never_read_in_any_app_or_site() {
        // The apps themselves, and any app that calls itself a wallet.
        for app in ["Ledger Live", "Exodus", "MetaMask", "Coinbase", "WazirX", "Sparrow", "Some New Wallet", "CryptoPro Desk"] {
            assert!(PrivacyGuard::would_trip(app, None), "{app}");
        }
        // Google's Gemini app shares the exchange's name; it is not crypto.
        assert!(!PrivacyGuard::would_trip("Gemini", None));
        // A window title, in any app.
        for title in [
            "MetaMask", "Bitcoin price today - Google Chrome", "Portfolio | Coinbase", "ETH/USDT - Binance Spot",
            "Write down your Secret Recovery Phrase", "Connect wallet - Uniswap", "Phantom Wallet", "My NFTs - OpenSea",
            "API keys - OpenAI API - Google Chrome", "Personal access tokens - GitHub",
        ] {
            assert!(PrivacyGuard::would_trip("Google Chrome", Some(title)), "{title}");
        }
        // A site, from its host.
        for url in [
            "https://www.coinbase.com/home", "https://coindcx.com/trade", "https://app.uniswap.org/swap", "https://etherscan.io/address/0xabc",
            "https://www.gemini.com/", "https://portfolio.metamask.io", "https://jup.ag/", "https://mycryptowallet.app/x", "https://bitcoin.org/en/",
        ] {
            assert!(never_read_url(url).is_some(), "{url}");
        }
        // Ordinary pages stay readable: Google's Gemini, a method, a cinema.
        for url in ["https://gemini.google.com/app", "https://docs.rs/method", "https://www.solcinema.com", "https://github.com/x"] {
            assert!(never_read_url(url).is_none(), "{url}");
        }
        for title in ["Method overloading in Rust", "Ask Gemini", "Q3 roadmap — Notion", "Sola's birthday plan"] {
            assert!(!PrivacyGuard::would_trip("Google Chrome", Some(title)), "{title}");
        }
        // The sweep finds a crypto capture by app, title or page.
        assert!(is_never_read_capture("Exodus", Some("Exodus"), "Portfolio"));
        assert!(is_never_read_capture("Google Chrome", Some("Home"), "URL: https://www.kraken.com/\nBalances"));
        assert!(!is_never_read_capture("Google Chrome", Some("Home"), "URL: https://news.ycombinator.com/\nShow HN"));
        // An episode is forgotten only on unambiguous words.
        assert!(episode_is_never_read("Checked the Bitcoin balance on Coinbase"));
        assert!(!episode_is_never_read("Lunch at Sol with Dana, then the dex review"));
    }

    #[test]
    fn the_sweep_finds_and_deletes_only_banking_captures() {
        use crate::storage::{EventWrite, Storage};
        let storage = Storage::in_memory_for_tests();
        let add = |title: &str, text: &str| match storage.insert_event(
            "Google Chrome", None, Some(title), "browser", text, &format!("{title}{text}"), text.len() as i64, 0, crate::retrieval::simhash(text), 1.0,
        ) {
            EventWrite::Inserted(id) | EventWrite::Recaptured(id) => id,
        };
        let by_title = add("IDFC FIRST Bank - SiHub e-Mandates", "URL: https://my.idfcfirstbank.com/sihub\nNo records found");
        let by_url = add("Payment", "URL: https://payments.billdesk.com/pgidsk\nEnter the OTP sent to your phone");
        let ordinary = add("Q3 roadmap — Notion", "URL: https://www.notion.so/q3\nShip the onboarding by Friday");
        let ids = storage.event_ids_where(is_banking_event);
        assert!(ids.contains(&by_title) && ids.contains(&by_url) && !ids.contains(&ordinary), "{ids:?}");
        assert_eq!(storage.delete_events_by_ids(&ids), 2);
        assert_eq!(storage.event_ids_where(|_, _| true), vec![ordinary]);
    }

    #[test]
    fn banking_sites_are_known_by_their_host() {
        for url in [
            "https://my.idfcfirstbank.com/login",
            "https://netbanking.hdfcbank.com/netbanking/",
            "https://www.bankofamerica.com/",
            "https://secure.chase.com/web/auth",
            "https://payments.billdesk.com/pgidsk/PGIRedirect",
            "https://www.paypal.com/signin",
            "https://checkout.stripe.com/c/pay/cs_live_x",
            "https://retail.onlinesbi.sbi/retail/login.htm",
        ] {
            assert!(banking_url(url).is_some(), "{url}");
        }
        for url in [
            "https://smartjelly.ai/pricing",
            "https://web.whatsapp.com/",
            "https://www.example.org/bank-holidays",
            "https://docs.stripe.com/payments",
            "https://github.com/bankai/repo",
            "not a url",
        ] {
            assert!(banking_url(url).is_none(), "{url}");
        }
    }
}
