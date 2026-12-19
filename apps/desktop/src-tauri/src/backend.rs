//! Where a model call goes, and what it authenticates with.
//!
//! Two modes, one seam:
//!
//! * **Hosted** — the reader signed in, we hold a session token, and calls
//!   go to our proxy, which holds the provider keys. This is what ships.
//! * **Direct** — a developer set a provider key in the environment, so
//!   calls go straight there. Not reachable from the UI.
//!
//! Both end up as `Bearer <something>` on a POST, which is why this fits
//! behind one function instead of forking every call site. The difference
//! is only the host and which secret goes in the header.
//!
//! There is no bring-your-own-key path any more. Nobody installing this
//! should have to own an OpenAI account to use it, and a second way in
//! meant a second way to be misconfigured: two credential states, two
//! failure messages, and a Settings field that most readers would never
//! fill in correctly.
//!
//! `OPENAI_API_KEY` in the environment still works, and is deliberately
//! NOT the old BYOK feature wearing a hat -- it is a developer escape
//! hatch for running against the provider directly without signing in,
//! and nothing in the UI sets it. The voice (Deepgram) has no such hatch:
//! it is reachable only through the proxy.

use crate::deliberation::DeliberationError;
use std::sync::{Mutex, OnceLock};

/// The deployed proxy. Overridable with `JELLY_PROXY_URL` so a dev build
/// can point at `http://localhost:8787` without a rebuild.
const DEFAULT_PROXY: &str = "https://jellysync-proxy.jellysync.workers.dev";
const STAGING_PROXY: &str = "https://jellysync-proxy-staging.jellysync.workers.dev";

fn proxy_base() -> String {
    // The env var stays as a developer override for pointing at a local
    // `wrangler dev`. The default follows the build: a staging binary
    // must not be able to reach production by being launched oddly.
    if let Ok(v) = std::env::var("JELLY_PROXY_URL") {
        let v = v.trim().trim_end_matches('/').to_string();
        if !v.is_empty() {
            return v;
        }
    }
    match crate::storage::build_env() {
        Some("staging") => STAGING_PROXY.to_string(),
        _ => DEFAULT_PROXY.to_string(),
    }
}

/// The session token from signing in, cached the same way the BYOK keys
/// are: read from the database once at startup, updated when it changes.
fn session_cache() -> &'static Mutex<Option<String>> {
    static CACHE: OnceLock<Mutex<Option<String>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(None))
}

/// `signin.rs` needs the same resolution; one copy, not two that drift.
pub fn proxy_base_public() -> String {
    proxy_base()
}

pub fn set_session_token(token: Option<String>) {
    *session_cache().lock().unwrap() = token.filter(|t| !t.trim().is_empty());
}

pub fn session_token() -> Option<String> {
    session_cache().lock().unwrap().clone()
}

/// Whether calls currently go through our proxy rather than direct.
pub fn is_hosted() -> bool {
    session_token().is_some()
}

/// The person chose their own AI (own_ai.rs), signed in or not: nothing
/// that thinks or listens goes to our servers, so it never spends credits
/// and never stands in when their AI fails (owner, 2026-12-03: "let jelly
/// users have the choice to use existing subscription after sign in as
/// well").
pub fn own_ai_only() -> bool {
    crate::own_ai::is_on()
}

/// The session our model relay may be called with: none while their own
/// AI is chosen. Cloud features (agents, the phone, sync) use
/// `session_token` as before.
fn relay_session() -> Option<String> {
    if own_ai_only() {
        None
    } else {
        session_token()
    }
}

/// Signed in, and our servers think: what a feature that exists only on
/// the relay (typed judgements, the voice agent) asks.
pub fn relay_thinks() -> bool {
    relay_session().is_some()
}

/// The voice agent's WebSocket, which is not a POST and so does not go
/// through `route`. The token rides in the query string: every WebSocket
/// client can set one, not every one can set headers.
pub fn agent_ws_url() -> Option<String> {
    let token = relay_session()?;
    let base = proxy_base().replacen("https://", "wss://", 1).replacen("http://", "ws://", 1);
    Some(format!("{base}/v1/agent?token={}", urlencode(&token)))
}

/// Deepgram's streaming transcription for meeting notes, relayed by the
/// proxy. `query` is the listen configuration (model, language, encoding,
/// sample rate, diarization) already URL-encoded; the proxy keeps only
/// the parameters it allows. `None` when the reader is not signed in:
/// there is no direct URL and no BYOK path, so the notetaker falls back
/// to the chunked cloud pass or, failing that, the on-device recogniser.
pub fn listen_ws_url(query: &str) -> Option<String> {
    let token = relay_session()?;
    let base = proxy_base().replacen("https://", "wss://", 1).replacen("http://", "ws://", 1);
    Some(format!("{base}/v1/listen?token={}&{query}", urlencode(&token)))
}

pub(crate) fn urlencode(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

/// The proxy said this session is no longer good.
///
/// `was_hosted` must be whether THIS request went through the proxy, not
/// whether the app is hosted now. Those differ: a request can be in flight
/// against the provider directly while the reader signs in, and then its
/// 401 -- which is about a provider key, nothing to do with us -- arrives
/// to find `is_hosted()` true and throws away a session that was seconds
/// old. That happened live on 2026-09-21, and the log said "the proxy
/// rejected our session" about a 401 the proxy never saw.
pub fn session_rejected(was_hosted: bool) {
    if !was_hosted && own_openai_key().is_some() {
        note_own_key_refused("openai", "the key was refused (HTTP 401)");
    }
    if was_hosted && session_token().is_some() {
        eprintln!("[backend] the proxy rejected our session; signed out");
        set_session_token(None);
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Endpoint {
    Chat,
    Embeddings,
    Transcribe,
    /// TypeSafe's Jev: typed judgements. Proxy-only -- there is no
    /// direct URL and no BYOK path, so a reader who is not signed in
    /// simply gets no judgement, and nothing new joins the egress list.
    Judge,
    /// Aura-2 text-to-speech, for what Jelly says outside a live
    /// conversation. Proxy-only for the same reason as `Judge`: a reader
    /// who is not signed in gets the system voice instead.
    Speak,
    /// Chat Completions, streamed and metered as it goes (the meeting
    /// helper's live answers).
    ChatStream,
    /// The Responses API, for the hosted web_search tool.
    Responses,
}

impl Endpoint {
    fn proxy_path(self) -> &'static str {
        match self {
            Endpoint::Chat => "/v1/chat/completions",
            Endpoint::Embeddings => "/v1/embeddings",
            Endpoint::Transcribe => "/v1/audio/transcriptions",
            Endpoint::Judge => "/v1/systemone",
            Endpoint::Speak => "/v1/speak",
            Endpoint::ChatStream => "/v1/chat/stream",
            Endpoint::Responses => "/v1/responses",
        }
    }
}

/// Where this call goes and what authenticates it.
///
/// Signed in is the only path a reader can reach. `direct_url`/`direct_key`
/// are the developer escape hatch: they are used only when an environment
/// key is set, which nothing in the app does.
///
/// With neither, the error names the fix. "no OpenAI key" was the right
/// message when the reader was expected to supply one; now the reader is
/// expected to sign in, and telling them about an API key would send them
/// looking for a setting that no longer exists.
pub fn route(
    endpoint: Endpoint,
    direct_url: &str,
    direct_key: Result<String, DeliberationError>,
) -> Result<Routed, DeliberationError> {
    // The reader's own key first: with one, nothing goes through the relay.
    if endpoint == Endpoint::Speak {
        if let Some(k) = active_deepgram_key() {
            return Ok(Routed { url: DEEPGRAM_SPEAK_URL.to_string(), bearer: k, hosted: false, scheme: "Token" });
        }
        if using_own_keys() {
            return Err(DeliberationError(voice_unavailable_reason().unwrap_or("the voice is off").to_string()));
        }
    } else if endpoint != Endpoint::Judge && using_own_keys() {
        if let Some(k) = own_openai_key() {
            return Ok(Routed { url: direct_url.to_string(), bearer: k, hosted: false, scheme: "Bearer" });
        }
    }
    if let Some(token) = relay_session() {
        return Ok(Routed {
            url: format!("{}{}", proxy_base(), endpoint.proxy_path()),
            bearer: token,
            hosted: true,
            scheme: "Bearer",
        });
    }
    match direct_key {
        Ok(k) => Ok(Routed { url: direct_url.to_string(), bearer: k, hosted: false, scheme: "Bearer" }),
        Err(_) => Err(DeliberationError(
            "not signed in -- open Settings and sign in to let Jelly think".to_string(),
        )),
    }
}

/// Where one call is going, and whether that is us.
///
/// `hosted` travels with the request rather than being read back from
/// global state when the response lands, because by then it may have
/// changed -- see `session_rejected`.
#[derive(Debug)]
pub struct Routed {
    pub url: String,
    pub bearer: String,
    pub hosted: bool,
    /// "Bearer" for our relay and OpenAI, "Token" for Deepgram.
    pub scheme: &'static str,
}

/// The lock every test that sets or depends on the session takes.
#[cfg(test)]
pub(crate) fn test_lock() -> std::sync::MutexGuard<'static, ()> {
    tests::lock()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Serialised: the cache is process-global, so two tests mutating it
    /// concurrently would read each other's writes.
    pub(super) fn lock() -> std::sync::MutexGuard<'static, ()> {
        static L: OnceLock<Mutex<()>> = OnceLock::new();
        L.get_or_init(|| Mutex::new(()))
            .lock()
            .unwrap_or_else(|e| e.into_inner())
    }

    #[test]
    fn without_a_session_an_environment_key_still_reaches_the_provider() {
        let _g = lock();
        set_session_token(None);
        let r = route(Endpoint::Chat, "https://api.openai.com/v1/chat/completions", Ok("sk-mine".into())).unwrap();
        assert_eq!(r.url, "https://api.openai.com/v1/chat/completions");
        assert_eq!(r.bearer, "sk-mine");
        assert!(!r.hosted, "a direct call must not be marked hosted");
    }

    #[test]
    fn with_a_session_it_calls_the_proxy_and_never_sends_a_provider_key() {
        let _g = lock();
        set_session_token(Some("session-abc".into()));
        let r = route(Endpoint::Chat, "https://api.openai.com/v1/chat/completions", Ok("sk-mine".into())).unwrap();
        assert!(r.url.ends_with("/v1/chat/completions"), "{}", r.url);
        assert!(!r.url.contains("api.openai.com"), "hosted calls must not go direct: {}", r.url);
        assert_eq!(r.bearer, "session-abc", "the provider key must never leave the machine when hosted");
        assert!(r.hosted);
        set_session_token(None);
    }

    /// Signed in, so a missing provider key is irrelevant -- the whole
    /// point of hosting is that the reader does not need one.
    #[test]
    fn a_signed_in_reader_does_not_need_a_key_of_their_own() {
        let _g = lock();
        set_session_token(Some("session-abc".into()));
        let got = route(Endpoint::Embeddings, "https://api.openai.com/v1/embeddings",
                        Err(DeliberationError("no key".into())));
        assert!(got.is_ok(), "a signed-in reader hit the 'no key' error");
        set_session_token(None);
    }

    /// Neither a session nor an environment key: the message has to send
    /// the reader to sign-in, not to an API-key field that is gone.
    /// The live bug: a direct call's 401 must not sign the reader out of a
    /// session it never touched.
    #[test]
    fn a_direct_calls_401_does_not_clear_a_hosted_session() {
        let _g = lock();
        set_session_token(Some("fresh-session".into()));
        session_rejected(false); // the failing call went to the provider
        assert_eq!(session_token().as_deref(), Some("fresh-session"));
        session_rejected(true);  // this one really was ours
        assert!(session_token().is_none());
    }

    #[test]
    fn signed_out_with_no_key_says_to_sign_in() {
        let _g = lock();
        set_session_token(None);
        let err = route(Endpoint::Chat, "https://unused", Err(DeliberationError("no OpenAI key".into())))
            .unwrap_err();
        assert!(err.0.contains("sign in"), "{}", err.0);
        assert!(!err.0.to_lowercase().contains("api key"), "sends the reader to a field that no longer exists: {}", err.0);
    }

    #[test]
    fn every_endpoint_maps_to_a_route_the_proxy_actually_serves() {
        let _g = lock();
        set_session_token(Some("t".into()));
        // These strings are the contract with the proxy's ROUTES table
        // (jellysync-proxy/src/proxy.ts). A typo here is a 404 at runtime
        // on a path nothing tests.
        for (ep, want) in [
            (Endpoint::Chat, "/v1/chat/completions"),
            (Endpoint::Embeddings, "/v1/embeddings"),
            (Endpoint::Transcribe, "/v1/audio/transcriptions"),
            (Endpoint::Judge, "/v1/systemone"),
            (Endpoint::Speak, "/v1/speak"),
            (Endpoint::ChatStream, "/v1/chat/stream"),
            (Endpoint::Responses, "/v1/responses"),
        ] {
            let r = route(ep, "https://unused", Ok("k".into())).unwrap();
            assert!(r.url.ends_with(want), "{ep:?} -> {}, wanted suffix {want}", r.url);
        }
        set_session_token(None);
    }
}

// ---- the reader's own keys ----------------------------------------------------
//
// With a key of their own (own keys lift all limits),
// a request goes straight from this Mac to the provider and nothing passes
// through our relay. The OpenAI key wins over the hosted session for every
// OpenAI call; a Deepgram key does the same for the voice and the live
// transcript. Loaded once from the Keychain at startup (`lib.rs`), set
// again on save (`commands::set_own_openai_key`). A refused key is told to
// the reader, never quietly replaced by the relay (`own_key_refused`).

#[derive(Default)]
struct OwnKeys {
    openai: Option<String>,
    /// The voice key. Signed in it is always a Deepgram key; with no
    /// account it may be any voice service's (`voice_key.rs`).
    deepgram: Option<String>,
    /// Whose the voice key is: Deepgram unless the open app's voice key
    /// said otherwise.
    voice_service: Option<crate::voice_key::VoiceService>,
    /// The model the reader chose for their own key, leaked once so it
    /// can stand in for the `&'static str` the rest of the app passes
    /// around. A few bytes per change of mind.
    model: Option<&'static str>,
    /// Which key was last refused, and what the provider said.
    refused: Option<(String, String)>,
    /// The reader chose Smart Jelly's relay in Billing although keys are
    /// saved: the keys stay, the relay is used, the
    /// plan counts. Flip it back and the keys take over again.
    prefer_relay: bool,
}

fn own_keys() -> &'static Mutex<OwnKeys> {
    static K: OnceLock<Mutex<OwnKeys>> = OnceLock::new();
    K.get_or_init(|| Mutex::new(OwnKeys::default()))
}

pub fn set_own_openai_key(key: Option<String>) {
    let mut k = own_keys().lock().unwrap();
    k.openai = key.map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
    k.refused = None;
}

/// None while an AI app on this computer thinks (`own_engine.rs`): the
/// key is kept, and nothing is sent with it until they choose it again.
pub fn own_openai_key() -> Option<String> {
    if crate::own_engine::chosen().is_some() {
        return None;
    }
    own_keys().lock().unwrap().openai.clone()
}

/// The saved key, in use or not, for Settings to show it is there.
pub fn own_openai_key_kept() -> Option<String> {
    own_keys().lock().unwrap().openai.clone()
}

pub fn own_openai_key_saved() -> bool {
    own_openai_key_kept().is_some()
}

pub fn set_own_deepgram_key(key: Option<String>) {
    set_own_voice_key(key.map(|k| (crate::voice_key::VoiceService::Deepgram, k)));
}

/// The voice key and whose it is (`voice_key.rs`).
pub fn set_own_voice_key(key: Option<(crate::voice_key::VoiceService, String)>) {
    let mut k = own_keys().lock().unwrap();
    let key = key.map(|(s, v)| (s, v.trim().to_string())).filter(|(_, v)| !v.is_empty());
    k.voice_service = key.as_ref().map(|(s, _)| *s);
    k.deepgram = key.map(|(_, v)| v);
    k.refused = None;
}

/// The saved voice key and its service, in use or not, for Settings.
pub fn own_voice_key() -> Option<(crate::voice_key::VoiceService, String)> {
    let k = own_keys().lock().unwrap();
    k.deepgram.clone().map(|v| (k.voice_service.unwrap_or(crate::voice_key::VoiceService::Deepgram), v))
}

/// The voice key in use and its service. Another service than Deepgram is
/// only ever the open app's (no account): signed in, voice is as it was.
pub fn active_voice() -> Option<(crate::voice_key::VoiceService, String)> {
    let (service, key) = own_voice_key()?;
    if service != crate::voice_key::VoiceService::Deepgram {
        return crate::own_ai::server_off().then_some((service, key));
    }
    active_deepgram_key().map(|k| (service, k))
}

/// The saved Deepgram key, in use or not: another service's voice key is not one.
pub fn own_deepgram_key() -> Option<String> {
    own_voice_key().filter(|(s, _)| *s == crate::voice_key::VoiceService::Deepgram).map(|(_, k)| k)
}

pub fn set_own_model(model: Option<String>) {
    let model = model.map(|m| m.trim().to_string()).filter(|m| !m.is_empty());
    own_keys().lock().unwrap().model = model.map(|m| &*Box::leak(m.into_boxed_str()));
}

pub fn own_model() -> Option<&'static str> {
    own_keys().lock().unwrap().model
}

pub fn set_prefer_relay(on: bool) {
    own_keys().lock().unwrap().prefer_relay = on;
}

pub fn prefer_relay() -> bool {
    own_keys().lock().unwrap().prefer_relay
}

/// Whether the reader's own OpenAI key is in use -- the one fact the
/// daily usage row carries about this, so the admin can count.
pub fn using_own_keys() -> bool {
    if crate::own_engine::chosen().is_some() {
        return false;
    }
    // Their own AI chosen: the relay switch has nothing to prefer.
    let own_ai = own_ai_only();
    let k = own_keys().lock().unwrap();
    k.openai.is_some() && (!k.prefer_relay || own_ai)
}

/// The Deepgram key in use, if the reader's own keys are in use at all.
pub(crate) fn active_deepgram_key() -> Option<String> {
    let own_ai = own_ai_only();
    let k = own_keys().lock().unwrap();
    if k.prefer_relay && !own_ai {
        return None;
    }
    // Another service's voice key is never sent to Deepgram.
    if k.voice_service.is_some_and(|s| s != crate::voice_key::VoiceService::Deepgram) {
        return None;
    }
    k.deepgram.clone()
}

/// Whether anything that needs Deepgram -- talking to Jelly, meeting
/// notes, the live helper, Jelly's spoken replies -- can run. On the
/// reader's own keys it needs their own Deepgram key: those features stay
/// off rather than quietly using the relay. On the
/// relay it needs the session.
pub fn voice_available() -> bool {
    // No account: their voice key, whichever service, or nothing. Nothing
    // of the computer's own hears or speaks (owner, 2026-12-12: "no need to
    // use apple in built or any in built voice ... Keep that off by default
    // unless key added").
    if crate::own_ai::server_off() {
        return active_voice().is_some();
    }
    // Signed in on their own AI: their voice key, never our servers. (With
    // no account it stays as it was: no session, no voice.)
    if using_own_keys() || (own_ai_only() && is_hosted()) {
        return active_deepgram_key().is_some();
    }
    session_token().is_some()
}

/// Whether meeting notes can be taken. With no account the voice key hears
/// the call whatever AI app thinks: a Deepgram key streams with the
/// speakers told apart, an OpenAI, ElevenLabs or Fish Audio key sends it in pieces.
/// Without one, notes are off (owner, 2026-12-12).
pub fn meeting_notes_available() -> bool {
    voice_available()
}

/// What no account and no voice key says about meeting notes.
pub const NOTES_NEED_A_KEY: &str = "Meeting notes need a voice AI key. Add yours in Settings › How Jelly thinks.";

/// Why meeting notes cannot be taken, for the person: `None` when they can.
pub fn meeting_notes_unavailable_reason() -> Option<&'static str> {
    if meeting_notes_available() {
        return None;
    }
    if crate::own_ai::server_off() {
        return Some(NOTES_NEED_A_KEY);
    }
    voice_unavailable_reason()
}

/// With no account, a voice key that hears a meeting in pieces (OpenAI or
/// ElevenLabs or Fish Audio), whatever AI app thinks. The hosted app is as it was
/// (`None`).
pub(crate) fn meeting_piece_voice() -> Option<(crate::voice_key::VoiceService, String)> {
    if !crate::own_ai::server_off() {
        return None;
    }
    active_voice().filter(|(s, _)| *s != crate::voice_key::VoiceService::Deepgram)
}

/// The saved OpenAI key with no account, whatever AI app thinks: what the
/// live meeting cards think with (never what hears the call: that is the
/// voice key).
fn meeting_openai_key() -> Option<String> {
    if crate::own_ai::server_off() {
        own_openai_key_kept()
    } else {
        None
    }
}

/// The key a live meeting helper card goes straight to, beside the AI
/// app: the app answers one request at a time and a card is stale after
/// seconds (owner, 2026-12-11). Only with no account and a saved key.
pub(crate) fn live_card_key(purpose: &str) -> Option<String> {
    let live = purpose.starts_with("meeting_assist") || purpose == "meeting_helper";
    if live {
        meeting_openai_key()
    } else {
        None
    }
}

/// "Use my key for background work" in Settings, off by default (owner,
/// 2026-12-12: "Yes that works if user chooses it so give that option in
/// settings"). Loaded with the keys (`own_ai::load_keys`).
static BACKGROUND_ON_KEY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn set_background_on_key(on: bool) {
    BACKGROUND_ON_KEY.store(on, std::sync::atomic::Ordering::SeqCst);
}

pub fn background_on_key() -> bool {
    BACKGROUND_ON_KEY.load(std::sync::atomic::Ordering::SeqCst)
}

/// An OpenAI key background work can run on: the OpenAI key, else an
/// image key that is an OpenAI one.
pub(crate) fn background_text_key() -> Option<String> {
    own_openai_key_kept().or_else(crate::local_images::openai_image_key)
}

/// The key background work goes straight to, beside the AI app, so it
/// never waits in the app's one-at-a-time line: only with the switch on,
/// no account, an AI app thinking, and work nobody waits on. Otherwise
/// None, and nothing is sent with the key for it.
pub(crate) fn background_key(purpose: &str) -> Option<String> {
    background_key_of(background_on_key(), crate::own_ai::server_off(), crate::own_engine::chosen().is_some(), purpose)
}

fn background_key_of(on: bool, server_off: bool, app_thinks: bool, purpose: &str) -> Option<String> {
    if !(on && server_off && app_thinks) || crate::own_engine::waited_for(purpose) {
        return None;
    }
    background_text_key()
}

/// What no account and no voice key says about every voice feature.
pub const VOICE_NEEDS_A_KEY: &str = "Talking to Jelly, Jelly's spoken replies and meeting notes need a voice AI key. Add yours in Settings › How Jelly thinks.";

/// Why the voice is off, for the person: `None` when it is on.
pub fn voice_unavailable_reason() -> Option<&'static str> {
    if voice_available() {
        return None;
    }
    if crate::own_ai::server_off() {
        // No account, so no relay to offer, and nothing of the computer's
        // own hears or speaks (owner, 2026-12-12).
        Some(VOICE_NEEDS_A_KEY)
    } else if own_ai_only() && is_hosted() {
        // Signed in on their own AI: our servers are a choice, never a
        // fallback.
        Some("Talking to Jelly, meeting notes and the live helper need a voice key while Jelly thinks with your own AI. Add one in Settings › How Jelly thinks, or switch to Smart Jelly's servers there.")
    } else if using_own_keys() {
        Some("Talking to Jelly, meeting notes and the live helper need a Deepgram key while you use your own keys. Add one in Settings › How Jelly thinks, or switch to Smart Jelly's relay there.")
    } else {
        Some(crate::own_ai::or_account("The voice needs sign-in."))
    }
}

pub fn note_own_key_refused(provider: &str, what: &str) {
    eprintln!("[backend] the reader's own {provider} key was refused: {what}");
    own_keys().lock().unwrap().refused = Some((provider.to_string(), what.to_string()));
}

pub fn own_key_refused() -> Option<(String, String)> {
    own_keys().lock().unwrap().refused.clone()
}

pub const DEEPGRAM_AGENT_URL: &str = "wss://agent.deepgram.com/v1/agent/converse";
pub const DEEPGRAM_LISTEN_URL: &str = "wss://api.deepgram.com/v1/listen";
pub const DEEPGRAM_SPEAK_URL: &str = "https://api.deepgram.com/v1/speak";
#[cfg(test)]
pub const OPENAI_CHAT_URL: &str = "https://api.openai.com/v1/chat/completions";

/// A socket to open: the URL, and the `Authorization` value when the
/// provider wants one in a header (Deepgram does; our relay reads the
/// token from the URL).
pub struct WsTarget {
    pub url: String,
    pub auth: Option<String>,
}

/// The voice agent's socket: Deepgram directly with the reader's own key,
/// else our relay with the session.
pub fn agent_ws() -> Option<WsTarget> {
    if let Some(k) = active_deepgram_key() {
        return Some(WsTarget { url: DEEPGRAM_AGENT_URL.to_string(), auth: Some(format!("Token {k}")) });
    }
    if using_own_keys() || own_ai_only() {
        return None; // own keys, no Deepgram: off, never the relay
    }
    agent_ws_url().map(|url| WsTarget { url, auth: None })
}

/// The live transcript's socket, the same way.
pub fn listen_ws(query: &str) -> Option<WsTarget> {
    if let Some(k) = active_deepgram_key() {
        return Some(WsTarget { url: format!("{DEEPGRAM_LISTEN_URL}?{query}"), auth: Some(format!("Token {k}")) });
    }
    if using_own_keys() || own_ai_only() {
        return None;
    }
    listen_ws_url(query).map(|url| WsTarget { url, auth: None })
}

/// A relay refusal the person is meant to read (`{"error": "...", "code":
/// "needs_plan" | "plan_limit"}`): its own plain words, with no status,
/// no provider and no JSON (the sidebar once showed a raw
/// "returned HTTP 403 Forbidden: {...}" error).
/// `None` for any other failure.
pub fn refusal_words(text: &str) -> Option<String> {
    let v: serde_json::Value = serde_json::from_str(text.trim()).ok()?;
    let code = v.get("code")?.as_str()?;
    if code != "needs_plan" && code != "plan_limit" {
        return None;
    }
    v.get("error").and_then(|e| e.as_str()).map(|e| e.trim().to_string())
}

/// Whether an error's words are such a refusal, so the sidebar's "can't
/// think right now" stays quiet: the plans screen already says it.
pub fn is_refusal(msg: &str) -> bool {
    // The credit plan's stop says itself in its sheet,
    // and so does the Free plan's, once its free credits are used up.
    msg.starts_with("Pick a plan to carry on")
        || msg.starts_with("Your credits for this month are used up")
        || msg.starts_with("Your free credits are used up")
}

/// A relay answer that may be the plan running out: `{"error": "...",
/// "code": "plan_limit"}`. The window is told with the relay's words.
pub fn note_limit_body(text: &str) {
    if let Ok(v) = serde_json::from_str::<serde_json::Value>(text) {
        if v.get("code").and_then(|c| c.as_str()) == Some("plan_limit") {
            if let Some(msg) = v.get("error").and_then(|e| e.as_str()) {
                crate::notify::plan_limit(msg);
            }
        }
    } else if text.contains("used this month") || text.contains("your plan's allowance") || text.contains("free credits are used up") {
        crate::notify::plan_limit(text.trim());
    }
}

/// A socket handshake that failed, as words, and noted as the plan
/// running out when the relay said so (HTTP 429 with its message as the
/// body; tungstenite's Display shows only the status).
pub fn ws_connect_error(e: &tokio_tungstenite::tungstenite::Error) -> String {
    if let tokio_tungstenite::tungstenite::Error::Http(resp) = e {
        let body = resp.body().as_ref().map(|b| String::from_utf8_lossy(b).to_string()).unwrap_or_default();
        if resp.status().as_u16() == 429 {
            note_limit_body(&body);
        }
        // A plans refusal is its own words, never a status (2026-11-10:
        // dictation showed "HTTP 403 Forbidden: {...}").
        if let Some(words) = refusal_words(&body) {
            return words;
        }
        return format!("HTTP {}: {}", resp.status(), body.trim());
    }
    format!("{e}")
}

/// The handshake request for a target, header included.
pub fn ws_request(t: &WsTarget) -> Result<tokio_tungstenite::tungstenite::handshake::client::Request, String> {
    use tokio_tungstenite::tungstenite::client::IntoClientRequest;
    let mut req = t.url.as_str().into_client_request().map_err(|e| format!("bad socket url: {e}"))?;
    if let Some(auth) = &t.auth {
        req.headers_mut().insert("authorization", auth.parse().map_err(|e| format!("bad auth header: {e}"))?);
    }
    // No `openai-beta: realtime=v1` for OpenAI's realtime socket: that
    // header selects the retired beta shape, which the GA API refuses
    // ("beta_api_shape_disabled", live 2026-10-14).
    Ok(req)
}

impl Routed {
    /// The `Authorization` header value: our relay and OpenAI take
    /// `Bearer`, Deepgram takes `Token`.
    pub fn auth_value(&self) -> String {
        format!("{} {}", self.scheme, self.bearer)
    }
}

#[cfg(test)]
mod own_key_tests {
    use super::*;

    /// A key of the reader's own wins over the hosted session for every
    /// OpenAI call and for Deepgram's speak; the judge stays on the relay,
    /// which is the only place it exists. Removing the key hands the
    /// request back to the relay.
    #[test]
    fn a_readers_own_key_takes_the_request_off_the_relay() {
        let _g = tests::lock();
        set_session_token(Some("session-token".into()));
        set_own_openai_key(Some("sk-mine".into()));
        set_own_deepgram_key(Some("dg-mine".into()));
        let chat = route(Endpoint::Chat, OPENAI_CHAT_URL, Ok("unused".into())).unwrap();
        assert_eq!((chat.url.as_str(), chat.bearer.as_str(), chat.hosted, chat.scheme), (OPENAI_CHAT_URL, "sk-mine", false, "Bearer"));
        let speak = route(Endpoint::Speak, "", Err(DeliberationError("x".into()))).unwrap();
        assert_eq!((speak.url.as_str(), speak.auth_value().as_str(), speak.hosted), (DEEPGRAM_SPEAK_URL, "Token dg-mine", false));
        let judge = route(Endpoint::Judge, "https://unused", Ok("unused".into())).unwrap();
        assert!(judge.hosted, "the judge only exists on the relay");
        assert_eq!(agent_ws().unwrap().auth.as_deref(), Some("Token dg-mine"));
        assert!(listen_ws("model=x").unwrap().url.starts_with(DEEPGRAM_LISTEN_URL));
        assert!(using_own_keys());

        // Own OpenAI key, no Deepgram: the voice is off, not on the relay.
        set_own_deepgram_key(None);
        assert!(!voice_available());
        assert!(agent_ws().is_none() && listen_ws("x").is_none());
        assert!(route(Endpoint::Speak, "", Err(DeliberationError("x".into()))).is_err());
        assert!(route(Endpoint::Chat, OPENAI_CHAT_URL, Ok("unused".into())).unwrap().hosted == false);
        // Prefer the relay in Billing: keys stay saved, everything goes hosted.
        set_prefer_relay(true);
        assert!(!using_own_keys() && voice_available());
        assert!(route(Endpoint::Chat, OPENAI_CHAT_URL, Ok("unused".into())).unwrap().hosted);
        assert!(agent_ws().unwrap().auth.is_none());
        set_prefer_relay(false);

        set_own_openai_key(None);
        let chat = route(Endpoint::Chat, OPENAI_CHAT_URL, Ok("unused".into())).unwrap();
        assert!(chat.hosted, "no own key: the relay again");
        assert!(agent_ws().unwrap().auth.is_none());
        assert!(!using_own_keys());
        set_session_token(None);
    }

    #[test]
    fn a_refused_own_key_is_remembered_and_never_swapped_for_the_relay() {
        let _g = tests::lock();
        set_session_token(Some("session-token".into()));
        set_own_openai_key(Some("sk-bad".into()));
        session_rejected(false);
        assert_eq!(own_key_refused().map(|(p, _)| p), Some("openai".into()));
        assert!(session_token().is_some(), "the session is untouched");
        assert!(!route(Endpoint::Chat, OPENAI_CHAT_URL, Ok("unused".into())).unwrap().hosted, "still direct: the reader decides, not a fallback");
        set_own_openai_key(Some("sk-new".into()));
        assert!(own_key_refused().is_none(), "a new key clears the refusal");
        set_own_openai_key(None);
        set_session_token(None);
    }
}

#[cfg(test)]
mod own_ai_tests {
    use super::*;
    use crate::own_ai::{test_mode, ThinksWith};

    fn no_key() -> Result<String, DeliberationError> {
        Err(DeliberationError("no key".into()))
    }

    /// Signed in with their own AI chosen: every call that thinks or
    /// listens goes to their AI or nowhere, never to our servers, so no
    /// credit is spent; the account's session stays for the cloud.
    #[test]
    fn signed_in_on_their_own_ai_nothing_that_thinks_reaches_our_servers() {
        let _g = tests::lock();
        set_session_token(Some("session-token".into()));
        test_mode(Some(Some(ThinksWith::Key)));
        set_own_openai_key(Some("sk-mine".into()));
        // A relay switch left on from before has nothing to prefer now.
        set_prefer_relay(true);
        assert!(is_hosted() && own_ai_only() && !relay_thinks());
        assert!(using_own_keys());
        let chat = route(Endpoint::Chat, OPENAI_CHAT_URL, no_key()).unwrap();
        assert_eq!((chat.url.as_str(), chat.bearer.as_str(), chat.hosted), (OPENAI_CHAT_URL, "sk-mine", false));
        for ep in [Endpoint::Chat, Endpoint::ChatStream, Endpoint::Responses, Endpoint::Embeddings, Endpoint::Transcribe, Endpoint::Judge, Endpoint::Speak] {
            if let Ok(r) = route(ep, "https://api.openai.com/v1/x", no_key()) {
                assert!(!r.hosted && r.bearer != "session-token", "{ep:?} went to our servers");
            }
        }
        // No voice key: the voice is off and says why, never ours.
        assert!(agent_ws().is_none() && listen_ws("model=x").is_none());
        assert!(agent_ws_url().is_none() && listen_ws_url("model=x").is_none());
        assert!(!voice_available());
        let why = voice_unavailable_reason().unwrap();
        assert!(why.contains("Smart Jelly's servers") && !why.contains('\u{2014}'), "{why}");
        assert!(!crate::agent::available());
        // With a voice key it is theirs.
        set_own_deepgram_key(Some("dg-mine".into()));
        assert_eq!(agent_ws().unwrap().auth.as_deref(), Some("Token dg-mine"));
        assert!(voice_available() && crate::agent::available());
        set_own_deepgram_key(None);

        // Their key gone: an error to show, never our servers instead.
        set_own_openai_key(None);
        assert!(route(Endpoint::Chat, OPENAI_CHAT_URL, no_key()).is_err());
        assert!(route(Endpoint::Embeddings, "https://api.openai.com/v1/embeddings", no_key()).is_err());
        // An AI app thinks: the key route is not used either.
        test_mode(Some(Some(ThinksWith::Claude)));
        assert!(route(Endpoint::Chat, OPENAI_CHAT_URL, no_key()).is_err());

        // The cloud keeps its session: the phone, cloud agents and sync
        // still go to our servers, which decide on the plan.
        assert_eq!(session_token().as_deref(), Some("session-token"));
        assert!(!crate::own_ai::server_off());

        set_prefer_relay(false);
        test_mode(None);
        set_session_token(None);
    }

    /// Back to our servers: everything that thinks goes there again.
    #[test]
    fn switching_back_to_our_servers_sends_thinking_there_again() {
        let _g = tests::lock();
        set_session_token(Some("session-token".into()));
        test_mode(Some(Some(ThinksWith::Codex)));
        assert!(!relay_thinks());
        test_mode(Some(None));
        assert!(relay_thinks() && !own_ai_only());
        let chat = route(Endpoint::Chat, OPENAI_CHAT_URL, no_key()).unwrap();
        assert!(chat.hosted && chat.bearer == "session-token");
        assert!(agent_ws().unwrap().auth.is_none(), "the voice is ours again");
        assert!(voice_available() && crate::agent::available());
        test_mode(None);
        set_session_token(None);
    }

    /// With no account the voice is the voice key's, whichever service, and
    /// nothing at all without one (owner, 2026-12-12). Thinking is as it was.
    #[test]
    fn with_no_account_the_voice_is_the_voice_keys_or_off() {
        use crate::voice_key::VoiceService;
        let _g = tests::lock();
        set_session_token(None);
        test_mode(Some(Some(ThinksWith::Claude)));
        set_own_voice_key(None);
        assert!(!voice_available() && active_voice().is_none());
        let why = voice_unavailable_reason().unwrap();
        assert!(why.contains("voice AI key") && why.contains("meeting notes") && !why.contains("Mac") && !why.contains('\u{2014}'), "{why}");
        for service in VoiceService::ALL {
            set_own_voice_key(Some((service, "k-mine".into())));
            assert!(voice_available(), "{service:?}");
            assert_eq!(active_voice(), Some((service, "k-mine".to_string())));
            // Only a Deepgram key ever reaches Deepgram.
            assert_eq!(active_deepgram_key().is_some(), service == VoiceService::Deepgram);
            assert_eq!(listen_ws("model=x").is_some(), service == VoiceService::Deepgram);
            assert_eq!(agent_ws().is_some(), service == VoiceService::Deepgram);
        }
        set_own_voice_key(None);
        assert!(route(Endpoint::Chat, OPENAI_CHAT_URL, no_key()).unwrap_err().0.contains("not signed in"));
        test_mode(None);
    }

    /// Signed in, a voice key of another service is not used: the account's
    /// voice is as it was.
    #[test]
    fn signed_in_only_a_deepgram_voice_key_counts() {
        use crate::voice_key::VoiceService;
        let _g = tests::lock();
        set_session_token(Some("session-token".into()));
        set_own_voice_key(Some((VoiceService::OpenAi, "sk-voice".into())));
        assert!(active_voice().is_none() && active_deepgram_key().is_none());
        assert!(agent_ws().unwrap().auth.is_none(), "our relay, as before");
        set_own_voice_key(None);
        set_session_token(None);
    }

    /// No account, an AI app thinking and a voice key saved: meetings are
    /// heard with that key; with none, they are off.
    #[test]
    fn with_no_account_meeting_notes_use_the_voice_key_whatever_app_thinks() {
        use crate::voice_key::VoiceService;
        let _g = tests::lock();
        set_session_token(None);
        for with in [ThinksWith::Claude, ThinksWith::Key] {
            test_mode(Some(Some(with)));
            set_own_deepgram_key(Some("dg-mine".into()));
            assert!(meeting_notes_available() && meeting_notes_unavailable_reason().is_none(), "{with:?}");
            let ws = listen_ws("model=x").unwrap();
            assert_eq!((ws.url.starts_with(DEEPGRAM_LISTEN_URL), ws.auth.as_deref()), (true, Some("Token dg-mine")));
            assert!(meeting_piece_voice().is_none(), "Deepgram streams or sends its own pieces");
            // An OpenAI or ElevenLabs voice key hears it in pieces.
            for service in [VoiceService::OpenAi, VoiceService::ElevenLabs, VoiceService::FishAudio] {
                set_own_voice_key(Some((service, "k-voice".into())));
                assert!(meeting_notes_available());
                assert_eq!(meeting_piece_voice(), Some((service, "k-voice".to_string())));
            }
            // The live cards think with the thinking key, never the voice key.
            set_own_voice_key(None);
            set_own_openai_key(Some("sk-mine".into()));
            assert_eq!(live_card_key("meeting_assist").as_deref(), Some("sk-mine"));
            assert_eq!(live_card_key("meeting_helper").as_deref(), Some("sk-mine"));
            assert!(live_card_key("extraction").is_none() && live_card_key("ask").is_none());
            // A thinking key alone does not hear a meeting: no voice key, no notes.
            assert!(!meeting_notes_available() && meeting_piece_voice().is_none());
            set_own_openai_key(None);
            let why = meeting_notes_unavailable_reason().unwrap();
            assert!(why.contains("voice AI key") && !why.contains("account") && !why.contains('\u{2014}'), "{why}");
        }
        test_mode(None);
    }

    /// Signed in, nothing of the open app's way applies: the saved keys
    /// stay where the account's choices put them.
    #[test]
    fn signed_in_the_meeting_keys_are_as_they_were() {
        let _g = tests::lock();
        set_session_token(Some("session-token".into()));
        test_mode(Some(Some(ThinksWith::Claude)));
        set_own_openai_key(Some("sk-mine".into()));
        assert!(meeting_openai_key().is_none() && meeting_piece_voice().is_none() && live_card_key("meeting_assist").is_none());
        // Their own AI, no voice key: off, as before.
        assert!(!meeting_notes_available());
        assert_eq!(meeting_notes_unavailable_reason(), voice_unavailable_reason());
        set_own_openai_key(None);
        test_mode(None);
        assert!(meeting_notes_available(), "our servers hear it");
        set_session_token(None);
    }

    /// "Use my key for background work": off, nothing goes to the key;
    /// on, only background work with no account beside an AI app does.
    #[test]
    fn background_work_runs_on_their_key_only_when_they_turned_it_on() {
        let _g = tests::lock();
        assert!(!background_on_key(), "off by default");
        set_own_openai_key(Some("sk-mine".into()));
        assert!(background_key_of(false, true, true, "extraction").is_none(), "off: nothing is sent with the key");
        assert_eq!(background_key_of(true, true, true, "extraction").as_deref(), Some("sk-mine"));
        assert_eq!(background_key_of(true, true, true, "classify_mail").as_deref(), Some("sk-mine"));
        // What they wait for stays with their AI app.
        for waited in ["ask", "look_plan", "talk_reply", "route", "picture_draw"] {
            assert!(background_key_of(true, true, true, waited).is_none(), "{waited}");
        }
        // Signed in, or the key itself thinking: as it was.
        assert!(background_key_of(true, false, true, "extraction").is_none());
        assert!(background_key_of(true, true, false, "extraction").is_none());
        // No OpenAI key: nothing to run it on.
        set_own_openai_key(None);
        assert!(background_key_of(true, true, true, "extraction").is_none());
        // The live switch, under this lock.
        set_session_token(None);
        test_mode(Some(Some(ThinksWith::Claude)));
        set_own_openai_key(Some("sk-mine".into()));
        assert!(background_key("extraction").is_none(), "off by default");
        set_background_on_key(true);
        assert_eq!(background_key("extraction").as_deref(), Some("sk-mine"));
        set_background_on_key(false);
        assert!(background_key("extraction").is_none());
        set_own_openai_key(None);
        test_mode(None);
    }
}

#[cfg(test)]
mod refusal_tests {
    use super::*;

    #[test]
    fn a_refusal_is_its_own_plain_words() {
        let body = r#"{"error":"Pick a plan to carry on in Smart Jelly.","code":"needs_plan"}"#;
        let words = refusal_words(body).unwrap();
        assert!(words.starts_with("Pick a plan to carry on"));
        assert!(is_refusal(&words));
        assert!(refusal_words(r#"{"error":"boom","code":"other"}"#).is_none());
        assert!(refusal_words("not json").is_none());
        // The Free plan's stop: free credits, then a plan.
        let free = r#"{"error":"Your free credits are used up. Pick a plan in Settings to carry on.","code":"plan_limit"}"#;
        let words = refusal_words(free).unwrap();
        assert_eq!(words, "Your free credits are used up. Pick a plan in Settings to carry on.");
        assert!(is_refusal(&words));
    }
}
