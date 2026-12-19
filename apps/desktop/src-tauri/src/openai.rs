//! Cloud reasoning backend for `deliberation.rs`'s two model-in-the-loop
//! judgments -- task extraction and task resolution -- proving out whether
//! a frontier model closes the accuracy gap the local Ollama models hit
//! (see `evals.rs`'s own findings: a genuine capability-limit case,
//! confirmed by direct probing, not a prompt problem). Deliberately narrow:
//! this module only answers "is OpenAI configured" and "run this system+
//! user prompt through it," using the exact same instructions
//! `deliberation.rs` already has -- the question here is whether a
//! stronger model follows the same rules better, not whether the rules
//! need rewriting.
//!
//! `OPENAI_API_KEY` in the environment is a dev override (matching this
//! codebase's existing `JELLYSYNC_OLLAMA_MODEL` precedent,
//! `deliberation.rs::pick_model`); the real, BYOK configuration source is
//! Settings' own API-key field, persisted in the app's already-encrypted
//! database -- see `resolved_key`'s doc comment for why that, not macOS
//! Keychain.

use crate::deliberation::DeliberationError;
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicU8, Ordering};

/// Runtime reasoning-engine toggle, so a tester can flip the WHOLE engine
/// between local and cloud at runtime (no rebuild) and watch the token
/// ledger diverge -- exactly the local-CPU/RAM-vs-cloud-token cost A/B this
/// exists for. 0 = auto (ship default: cloud when a key is set), 2 =
/// cloud (explicitly chosen).
///
/// 1 used to mean "local" -- everything on Ollama, zero token cost. That
/// backend is gone, and the value is deliberately left unused rather than
/// renumbered so a persisted `1` from an older install can still be
/// recognised and coerced (see `normalize_mode`).
static REASONING_MODE: AtomicU8 = AtomicU8::new(0);

/// Coerces a requested mode to one that can actually run.
///
/// `"local"` is accepted and downgraded rather than stored, because there
/// is no longer anything behind it: `is_available` returned false for it,
/// and `generate_with` has no local path, so selecting it silently
/// stopped ALL reasoning -- tasks, mail, resolution -- until the user
/// noticed and changed it back. It persisted across restarts too, so the
/// app would come up permanently mute with no error anywhere.
///
/// Returning the coerced value (rather than silently storing it) lets the
/// caller write the correction back to settings and tell the user, which
/// is what makes an install that is already stuck in local recover on its
/// next launch instead of staying dead.
pub fn normalize_mode(mode: &str) -> &'static str {
    match mode {
        "cloud" => "cloud",
        _ => "auto",
    }
}

/// Set from the UI toggle / a persisted setting on startup. Unknown
/// strings fall back to auto rather than erroring -- a bad setting must
/// never brick reasoning.
pub fn set_reasoning_mode(mode: &str) {
    let v = match normalize_mode(mode) {
        "cloud" => 2,
        _ => 0,
    };
    REASONING_MODE.store(v, Ordering::Relaxed);
}


#[cfg(test)]
fn key_cache() -> &'static std::sync::Mutex<Option<String>> {
    static CACHE: std::sync::OnceLock<std::sync::Mutex<Option<String>>> = std::sync::OnceLock::new();
    CACHE.get_or_init(|| std::sync::Mutex::new(None))
}

/// Pushes the BYOK key into the live cache `resolved_key` reads --
/// mirrors `set_reasoning_mode`'s exact pattern (a persisted
/// `Storage::get_string_setting`/`set_string_setting` value, restored
/// into a live in-process global at startup, and pushed again on every
/// change from Settings). Called from `lib.rs`'s startup restore and from
/// `commands::set_openai_api_key`/`clear_openai_api_key`, both of which
/// hold the `Storage` this module deliberately doesn't depend on.
#[cfg(test)]
pub fn set_cached_key(key: Option<String>) {
    *key_cache().lock().unwrap() = key.filter(|k| !k.trim().is_empty());
}

/// The cloud key for a DIRECT call to OpenAI -- the developer escape
/// hatch, and nothing else.
///
/// **It reads the environment and only the environment.** Until
/// 2026-09-24 it also read a key the reader could store in the app's own
/// settings. With a key of their own the app talks to OpenAI directly,
/// skipping the proxy, so nothing is metered.
///
/// The write paths are gone with it: `set_openai_api_key` and its
/// clear/status siblings are no longer commands, so the app's IPC surface
/// cannot set one either. Startup already wipes any leftover row (see
/// `lib.rs`), so an install that once had a key does not keep it.
///
/// What is deliberately still here: `OPENAI_API_KEY` in the environment.
/// Setting it means launching the binary yourself with a variable set,
/// which is a development act, and anyone who can do it can also run
/// the code.
fn resolved_key() -> Option<String> {
    #[cfg(test)]
    if let Some((_, k)) = TEST_CHAT.with(|t| t.borrow().clone()) {
        return Some(k);
    }
    if let Ok(k) = std::env::var("OPENAI_API_KEY") {
        let k = k.trim().to_string();
        if !k.is_empty() {
            return Some(k);
        }
    }
    // The reader's own key (Keychain, via `backend`): bring-your-own-key,
    // back since 2026-10-02 behind an admin switch.
    if crate::backend::using_own_keys() {
        if let Some(k) = crate::backend::own_openai_key() {
            return Some(k);
        }
    }
    // Tests reach the real backend through a key read out of the settings
    // database (see `prime_key_from_settings_for_tests`); the shipped app
    // has no such path.
    #[cfg(test)]
    {
        return key_cache().lock().unwrap().clone();
    }
    #[cfg(not(test))]
    None
}

/// A usable OpenAI key is actually present (env override or saved).
fn key_present() -> bool {
    resolved_key().is_some()
}

/// Makes the TEST process reach the same backend production does.
///
/// Found 2026-09-12, and it explains a whole class of escaped bug: a
/// test binary never runs `lib.rs`'s startup path, so nothing ever fills
/// `key_cache()`, so `is_available()` is false, so every "live model"
/// test in this crate has silently been exercising **Ollama** while the
/// shipped app runs `gpt-5.6-terra`. The two demonstrably disagree --
/// measured on one message the same day, the local model said a
/// forwarded payment receipt needed no reply (cloud said it did, which
/// opened a phantom follow-up for a user) and called a short personal
/// request to send money promotional (cloud correctly did not).
/// A suite that validates a different model than production cannot
/// catch either.
///
/// Reads the key from the same encrypted settings row Settings writes,
/// so nothing has to be pasted, exported, or stored in a second place.
/// Returns whether a key was found. `#[cfg(test)]`, so this never
/// compiles into the app -- the module's deliberate independence from
/// `Storage` (see `resolved_key`'s doc comment) still holds for every
/// shipped path.
#[cfg(test)]
pub fn prime_key_from_settings_for_tests() -> bool {
    static ONCE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ONCE.get_or_init(|| {
        // **Opt-in, because a test run spends real money.**
        //
        // Once the local backend was removed, every live test in the
        // suite became a billed cloud call. Measured 2026-09-12: a few
        // full runs put ~145 extra calls through the account. A routine
        // `cargo test` must
        // not cost anything -- the deterministic majority of the suite
        // is what runs constantly, and it needs no model at all.
        //
        // Set `JELLYSYNC_LIVE_TESTS=1` to measure against the real
        // model. Do that before trusting any live number, and expect to
        // pay for it. Without it the live tests SKIP, visibly -- which
        // is honest, unlike the earlier state where they silently
        // measured a model that is not shipped.
        if std::env::var("JELLYSYNC_LIVE_TESTS").as_deref() != Ok("1") {
            eprintln!(
                "[test] live model tests SKIPPED (free run). \
                 Set JELLYSYNC_LIVE_TESTS=1 to run them against {MODEL} -- billed."
            );
            return false;
        }
        if resolved_key().is_some() {
            return true; // an env override is already in place
        }
        // A COPY of the database, never the live file: the app holds an
        // exclusive `unix-excl` lock while running, so opening the real
        // one fails with "database is locked". Same approach the `db_*`
        // diagnostics use.
        // The hosted session first: bring-your-own-key was removed on
        // 2026-09-21, so the session token is the way a signed-in machine
        // reaches a model, and every live test silently skipped until this
        // read it (2026-09-23).
        if let Some(token) = crate::storage::read_setting_from_db_copy(crate::signin::SESSION_TOKEN_SETTING).filter(|t| !t.is_empty()) {
            crate::backend::set_session_token(Some(token));
            eprintln!("[test] hosted session loaded from settings -- live tests go through the proxy to {MODEL}");
            return true;
        }
        match crate::storage::read_setting_from_db_copy("openai_api_key") {
            Some(key) => {
                set_cached_key(Some(key));
                eprintln!("[test] cloud key loaded from settings -- live tests will use {MODEL}");
                true
            }
            None => {
                eprintln!(
                    "[test] no cloud key readable; live tests fall back to the LOCAL model, \
                     which is known to disagree with {MODEL} on real cases"
                );
                false
            }
        }
    })
}

/// Whether Jelly has a way to reach a model -- a session, or a developer
/// environment key. Never the credential itself.
pub fn has_saved_api_key() -> bool {
    crate::backend::relay_thinks() || key_present() || crate::own_engine::usable()
}

/// Whether a meeting's audio can be sent in pieces to be written down.
/// With no account an AI app is no transcriber: counting it sent every
/// piece to fail for want of a key, and the note came out empty. Signed
/// in, as it always was.
pub fn can_transcribe_meetings() -> bool {
    // With no account only the voice key hears a call: an OpenAI or
    // ElevenLabs or Fish Audio one in pieces (`backend::meeting_piece_voice`); a Deepgram
    // one streams or sends its own pieces (owner, 2026-12-12).
    if crate::own_ai::server_off() {
        return crate::backend::meeting_piece_voice().is_some();
    }
    has_saved_api_key()
}

/// The key a meeting's audio is written down with when signed in: the
/// one in use.
fn transcribe_key() -> Option<String> {
    resolved_key()
}

const OPENAI_URL: &str = "https://api.openai.com/v1/chat/completions";

#[cfg(test)]
thread_local! {
    /// A test's stand-in for the chat API, on its thread: (address, key).
    static TEST_CHAT: std::cell::RefCell<Option<(String, String)>> = const { std::cell::RefCell::new(None) };
}

/// Points the tool loop (`generate_with_tools`) at a test's own server.
#[cfg(test)]
pub(crate) fn test_chat_at(at: Option<(String, String)>) {
    TEST_CHAT.with(|t| *t.borrow_mut() = at);
}

/// Where the tool loop's rounds go with no account in between.
fn chat_url() -> String {
    #[cfg(test)]
    if let Some((url, _)) = TEST_CHAT.with(|t| t.borrow().clone()) {
        return url;
    }
    OPENAI_URL.to_string()
}
const EMBEDDINGS_URL: &str = "https://api.openai.com/v1/embeddings";
/// Speech to text. The one destination that receives AUDIO rather than
/// text, and the only one carrying other people's voices -- so it is
/// opt-in, off by default, and disclosed wherever notes are running.
const TRANSCRIBE_URL: &str = "https://api.openai.com/v1/audio/transcriptions";

/// Apple's on-device recogniser cannot do code-switched speech: it forces
/// whatever it hears into the one language it was given. This model
/// handles ~99 languages and switching between them mid-sentence, which is
/// the failure the local engine cannot be tuned out of.
/// Measured against the alternatives on real code-switched speech
/// (2026-09-18) and chosen on the result, not the spec sheet:
///
///   mini  "Bhai, ye product Friday tak ready ho jayega, but testing
///          abhi baaki hai."            -- correct, and in Latin script
///   full  "भाई, ये प्रोडक्ट फ्राइडे तक रेडी हो जाएगा..."  -- also correct, but it
///          transliterates the ENGLISH into Devanagari too
///   local "the note switch Bhaiya product Friday"  -- not close
///
/// Mini is the better answer for mixed English/Hindi speech *and* half the
/// price. Full is kept reachable for anyone whose speech is mostly one
/// non-English language, where Devanagari output is what they want.
///
/// Since 2026-11-16 that is `gpt-transcribe`: gpt-4o-mini-transcribe shuts
/// down on 26 Feb 2027 and OpenAI names it as the replacement. Its mixed
/// English/Hindi has not been measured against the above yet.
pub(crate) const TRANSCRIBE_MODEL: &str = "gpt-transcribe";

/// The form field naming the spoken language: gpt-transcribe takes a list,
/// `languages`, in place of the single `language` (OpenAI's speech-to-text
/// guide: "Don't send both fields").
fn language_field(model: &str) -> &'static str {
    if model.starts_with("gpt-transcribe") { "languages[]" } else { "language" }
}

/// The words out of a transcription answer. Asked for as JSON, the one
/// shape every model documents (`{"text": ...}`); plain text is taken as is.
fn transcript_text(body: &str) -> String {
    serde_json::from_str::<serde_json::Value>(body)
        .ok()
        .and_then(|v| v.get("text").and_then(|t| t.as_str()).map(str::to_string))
        .unwrap_or_else(|| body.to_string())
        .trim()
        .to_string()
}

/// Sends audio to OpenAI and returns what was said.
///
/// `language` is an ISO-639-1 hint ("en", "hi"). Left `None` for
/// code-switched speech, where naming one language is the very mistake
/// that makes the local engine useless here.
pub fn transcribe_audio(wav: Vec<u8>, language: Option<&str>) -> Result<String, DeliberationError> {
    transcribe_audio_with(wav, language, TRANSCRIBE_MODEL)
}

/// The same, against a named model -- so the cheap one and the good one
/// can be compared on identical audio before choosing which to run.
pub fn transcribe_audio_with(
    wav: Vec<u8>,
    language: Option<&str>,
    model: &str,
) -> Result<String, DeliberationError> {
    transcribe_audio_full(wav, language, model, None)
}

/// As above, with the tail of the previous chunk as context.
///
/// A meeting is sent in pieces, and a piece that starts mid-topic has
/// nothing to anchor an ambiguous word to. Handing the model the last
/// sentence or two of what came before is what lets "subah base" come
/// back as "Supabase" on the second pass.
pub fn transcribe_audio_full(
    wav: Vec<u8>,
    language: Option<&str>,
    model: &str,
    context: Option<&str>,
) -> Result<String, DeliberationError> {
    // No account: written down by the voice key's own service, never with
    // the key that thinks (one voice service, owner 2026-11-26).
    if crate::own_ai::server_off() {
        let (service, key) = crate::backend::meeting_piece_voice().ok_or_else(|| DeliberationError(crate::backend::NOTES_NEED_A_KEY.to_string()))?;
        return crate::voice_key::transcribe(service, &key, wav, language, Some(model), context);
    }
    let model = model.to_string();
    let context = context.map(|c| c.to_string());
    // Deliberately not `?`: route() picks the proxy when signed in, and a
    // signed-in reader has no key of their own to offer.
    let key = transcribe_key().ok_or_else(|| {
        DeliberationError("no OpenAI key: set one in Settings to use cloud transcription".into())
    });
    let seconds = wav.len() as f64 / (16_000.0 * 2.0);
    crate::rt::block_on(async move {
        let mut form = reqwest::multipart::Form::new()
            .text("model", model.clone())
            .text("response_format", "json")
            .part(
                "file",
                reqwest::multipart::Part::bytes(wav)
                    .file_name("audio.wav")
                    .mime_str("audio/wav")
                    .map_err(|e| DeliberationError(format!("bad audio part: {e}")))?,
            );
        if let Some(lang) = language {
            form = form.text(language_field(&model), lang.to_string());
        }
        if let Some(ctx) = context {
            // Bounded: the API treats this as a style/vocabulary hint, and
            // a long one starts steering the output rather than informing
            // it.
            let tail: String = ctx.chars().rev().take(400).collect::<Vec<_>>().into_iter().rev().collect();
            form = form.text("prompt", tail);
        }
        let client = reqwest::Client::builder()
            .timeout(crate::deliberation::GENERATE_TIMEOUT)
            .build()
            .map_err(|e| DeliberationError(e.to_string()))?;
        let routed = crate::backend::route(
            crate::backend::Endpoint::Transcribe, TRANSCRIBE_URL, key.clone())?;
        crate::egress::note_audio("transcribe", routed.hosted, "openai", seconds, "A recording sent to be written down.");
        let resp = client
            .post(&routed.url)
            .bearer_auth(&routed.bearer)
            .header("x-jelly-purpose", "transcribe")
            // Speech-to-text is billed per second of audio, and the proxy
            // never decodes the body, so it cannot count them. We already
            // know the number; state it. Without this the largest audio
            // cost after meetings has no quantity attached to it at all.
            .header("x-jelly-audio-seconds", format!("{seconds:.1}"))
            // And which model, because the full model costs twice the mini
            // and the proxy cannot read a multipart field off a body it
            // streams through without parsing.
            .header("x-jelly-model", model.clone())
            .multipart(form)
            .send()
            .await
            .map_err(|e| DeliberationError(format!("failed to reach OpenAI (transcribe): {e}")))?;
        if !resp.status().is_success() {
            let status = resp.status();
            // A 401 from OUR proxy means the session died, not that the
            // model refused. Drop it so the app reads as signed out rather
            // than quietly failing every call from here on.
            if status == reqwest::StatusCode::UNAUTHORIZED {
                crate::backend::session_rejected(routed.hosted);
            }
            let body = resp.text().await.unwrap_or_default();
            if let Some(words) = crate::backend::refusal_words(&body) {
                return Err(DeliberationError(words));
            }
            let snippet: String = body.chars().take(400).collect();
            return Err(DeliberationError(format!(
                "OpenAI transcription returned HTTP {status}: {snippet}"
            )));
        }
        let text = resp
            .text()
            .await
            .map_err(|e| DeliberationError(format!("bad transcription response: {e}")))?;
        // Billed by audio minute, not by token, so the usage ledger is fed
        // the duration rather than a token count it would misreport.
        crate::usage::record("cloud", "transcribe", seconds.round() as i64, 0, 0);
        crate::usage::note_last_backend("cloud", &model, "transcribe");
        Ok(transcript_text(&text))
    })
}

// The cloud reasoning model. gpt-5.6-terra balances intelligence and cost
// and verified as the correct+cheapest+fastest pick for our extraction/
// resolution calls. A single string, so swapping models later is a one-line
// change -- but note the temperature rule below: every GPT-5.x/6.x model
// REJECTS any temperature other than the default (a hard 400, confirmed
// live: "does not support 0 with this model"), so the request builder omits
// temperature for those families. gpt-4o and older still accept 0.
//
// gpt-6.1-terra since 2026-11-25 (the 5.6 models are being retired):
// what the relay already swapped it for.
pub(crate) const MODEL: &str = "gpt-6.1-terra";

/// The cheap model, for work that does not need the expensive one.
///
/// Luna is a tenth of Terra's price on both input and output ($0.20/$1.20
/// against $2.00/$12.00). That gap is large enough that routing even a few
/// purposes to it matters -- but only where quality holds, which is a
/// question for measurement rather than for a comment.
/// gpt-6-luna since 2026-11-25: gpt-5.6-luna is being retired, and 6 Luna
/// is cheaper on every axis (see `MID_MODEL`).
pub(crate) const CHEAP_MODEL: &str = MID_MODEL;

/// The cheapest tier: a closed set of answers, measured, high volume.
/// gpt-5-nano shuts down on 11 Dec 2026 and OpenAI names gpt-6-luna as its
/// replacement (deprecations page, read 2026-11-16), so this tier is the
/// middle one's model until a cheaper one exists.
pub(crate) const NANO_MODEL: &str = MID_MODEL;

/// The middle tier: real judgement, a twentieth of Terra's price.
///
/// gpt-6-luna replaced gpt-5.6-luna on 2026-09-23. It is cheaper on every
/// axis -- $0.10 against $0.20 input, $0.50 against $1.20 output, $0.01
/// against $0.02 cached -- and it is the newer family with a May 2026
/// cutoff against Luna 5.6's. There is no trade here to measure: the
/// replacement is both better and half the price, which is why this moved
/// without a scorecard run first. This tier carries extraction, the world
/// model, episodes, facts and the meeting helper.
pub(crate) const MID_MODEL: &str = "gpt-6-luna";

/// Which model answers a given purpose.
///
/// Measured 2026-09-14 against the shipped prompts (`model_matrix`). The
/// split is by CONSEQUENCE OF BEING WRONG, not by how clever the job
/// sounds:
///
/// - A wrong mail category is visible in a list the reader scans, and
///   costs one glance. Closed set, bounded damage -> cheapest tier.
/// - A missed task or a wrongly closed commitment is invisible until
///   someone has already been let down. No amount of price difference
///   justifies guessing there.
///
/// Each entry records whether it was MEASURED or INFERRED, because a
/// degradation six months from now needs to start by asking which ones
/// were never actually tested.
/// Economy tier: every purpose runs one model down from its routing --
/// terra to luna, luna to nano -- and the eval judge on nano.
///
/// For testing a feature, not for shipping it. The routing below records
/// which purposes were MEASURED to hold at a cheaper tier and which stay
/// on the flagship because the failure is invisible; economy overrides
/// all of that on purpose, so the numbers it produces are numbers about
/// the pipeline, never about answer quality. Opt-in only, with
/// `JELLY_ECONOMY=1` in the environment: the build someone evaluates
/// quality on must not be the one running a downgrade.
static ECONOMY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn set_economy(on: bool) {
    ECONOMY.store(on, std::sync::atomic::Ordering::Relaxed);
    // Stated on every launch, in both directions, so a console can be
    // read for which routing a build is on without inferring it from
    // [cache] lines after the fact.
    if economy() {
        println!("[reasoning] model routing: ECONOMY -- every purpose one model down; judge on nano");
    } else {
        println!("[reasoning] model routing: full -- identical in every build; staging and production use the same models per purpose");
    }
}

pub fn economy() -> bool {
    static ENV: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    ECONOMY.load(std::sync::atomic::Ordering::Relaxed)
        || *ENV.get_or_init(|| std::env::var("JELLY_ECONOMY").map(|v| v == "1").unwrap_or(false))
}

/// Forces one model for every purpose. Benchmarks only.
///
/// A memory benchmark measures the memory system, so the answering model
/// has to be held constant and named: a score from a different answer
/// model is not comparable however good it looks. Nothing in
/// the app sets this; the eval harness does, from an env var.
static MODEL_OVERRIDE: std::sync::Mutex<Option<&'static str>> = std::sync::Mutex::new(None);

pub(crate) fn set_model_override(model: Option<&'static str>) {
    *MODEL_OVERRIDE.lock().unwrap() = model;
}

/// The models a benchmark may pin, by name. A fixed set rather than an
/// arbitrary string: an unknown name would be priced as the flagship and
/// silently misreport the cost.
pub(crate) fn model_by_name(name: &str) -> Option<&'static str> {
    Some(match name {
        "gpt-4o" => "gpt-4o",
        "gpt-4o-mini" => "gpt-4o-mini",
        // Each name means itself, except the retired 5.6 family, which
        // OpenAI is shutting down (2026-11-25): asking for it gets its
        // replacement rather than an error.
        "gpt-6-luna" | "luna" | "gpt-5.6-luna" => MID_MODEL,
        "gpt-6-sol" => "gpt-6-sol",
        "gpt-6.1-sol" => "gpt-6.1-sol",
        "gpt-6.2-sol" => "gpt-6.2-sol",
        "gpt-6.1-terra" | "gpt-5.6-terra" | "terra" => MODEL,
        "gpt-4.1-mini" => "gpt-4.1-mini",
        _ => return None,
    })
}

/// The purpose as the relay sees it. An Ask Jelly answer's model calls go
/// out as "ask_step" (one answer can take several: the early answer, each
/// tool round, a retry) and the answer itself is counted once when shown
/// (`actions::count_answer`, the relay's /v1/asks/done). Counting every
/// call once showed 114 answers for about 80 questions.
fn wire_purpose(purpose: &str) -> &str {
    if purpose == "ask" { "ask_step" } else { purpose }
}

pub(crate) fn model_for(purpose: &str) -> &'static str {
    if let Some(forced) = *MODEL_OVERRIDE.lock().unwrap() {
        return forced;
    }
    // The model the reader chose for their own key: they pay for it.
    if let Some(own) = crate::backend::own_model() {
        if crate::backend::using_own_keys() && purpose != "eval" {
            return own;
        }
    }
    let full = model_for_full(purpose);
    if !economy() {
        return full;
    }
    match purpose {
        "eval" => NANO_MODEL,
        _ if full == MODEL => MID_MODEL,
        _ if full == MID_MODEL => NANO_MODEL,
        _ => full,
    }
}

/// Whether a purpose runs on the flagship model, for an engine with its
/// own names for the tiers (`own_engine::tier_for`).
pub(crate) fn is_flagship(purpose: &str) -> bool {
    model_for_full(purpose) != MID_MODEL
}

fn model_for_full(purpose: &str) -> &'static str {
    match purpose {
        // Look and explain: moved from 6 Sol to 6.2 Sol (2026-11-18).
        "look_explain" => "gpt-6.2-sol",
        // The 3D scene written as code for a look (2026-10-31).
        "look_scene" => "gpt-6.2-sol",
        // Jelly checking its own drawn scene against the real thing and
        // rewriting it (2026-11-05): the same eye as the one that drew it.
        "look_scene_review" => "gpt-6.2-sol",
        // Finding the named parts in a stage picture.
        "look_pins" => "gpt-6.2-sol",
        // MEASURED 7/7 and 5/5 against terra, including the two hard mail
        // cases the prompts were rewritten for (a promotional sender
        // reporting a real delivery failure; a vendor raising a genuine
        // statutory deadline). Mail is also the highest-volume purpose and
        // was the most expensive per call, so this is where the money is.
        "classify_mail" | "needs_reply" => NANO_MODEL,

        // INFERRED, not measured: same shape as the two above -- a closed
        // set of labels, a bounded wrong answer. `person_kind` sorts a
        // contact list; `review` buckets a dismissal the reader already
        // made. Neither changes what the reader is told to do.
        "person_kind" | "review" => NANO_MODEL,

        // INFERRED: a closed three-way label plus a date arithmetic step,
        // over text the reader already saw. The prompt is told to answer
        // null when no end is named, so the cheap failure is "no expiry
        // known" -- which is exactly today's behaviour.
        "status_kind" => NANO_MODEL,

        // Jelly v2 (experimental, `second_search`): whether the first
        // retrieval is enough and which second search to run -- a closed
        // label plus a few-word query, never an answer.
        "route" => NANO_MODEL,
        // Whether Talk already explained what it handed to Look: one yes
        // or no, while the plan is written (2026-11-01).
        "look_answered" => NANO_MODEL,
        // Jev's typed judgements asked of the person's own AI when the
        // relay does not think for them (typesafe.rs, 2026-12-13): numbers
        // only, and Ask Jelly waits on them.
        "judge" => NANO_MODEL,

        // A few words naming what a stretch of activity was about. The
        // cheapest thing this file routes, and the most frequent: one per
        // closed session, all day. A dull title costs nothing.
        "session_title" => NANO_MODEL,

        // "Does this message say the document is finished or delivered?"
        // A yes/no with a quote, over one outgoing message, whose only
        // consequence is a proposal in Review. Closed set, bounded damage.
        "progress_judge" => NANO_MODEL,
        // The meeting helper. The reader's rule (2026-09-22): no flagship
        // anywhere in this feature; the mid tier where words are read
        // (the live look, the verify pass, the preparation), nano for the
        // running summary, which only feeds the next look.
        // The preparation is not live and is what the reader judges the
        // feature by: one call a meeting, on MODEL (the `_` arm).
        "meeting_helper" | "meeting_verify" => MID_MODEL,

        // Does a commit finish an open task. A proposal the reader
        // confirms, never a close on its own -- but a wrong "looks
        // finished" still costs trust, so not the cheapest tier.
        "commit_closes" => MID_MODEL,

        // Judging whether two names are one thing. INFERRED, and the
        // prompt is told to answer false when unsure -- so the cheap
        // failure is a merge not happening, which is today's state.
        "entity_merge" => MID_MODEL,

        // Reading structure out of prose, held to a copy-the-sentence
        // grounding rule the parser enforces. INFERRED.
        "entity_edges" => MID_MODEL,

        // MEASURED 3/3 on extraction, matching terra. Three cases is thin
        // evidence for a purpose whose failure is silent, so this sits at
        // the middle tier rather than the cheapest, and the mail scorecard
        // is the thing to watch.
        "extraction" => MID_MODEL,

        // A quick note the reader wrote, read for its to-dos
        // (`quick_note.rs`). Extraction's shape over a few lines, so
        // extraction's tier; every to-do it adds shows its reason.
        "note_todos" => MID_MODEL,

        // INFERRED: generative, low stakes, and nobody reads the output
        // directly -- a weaker world digest or hype question costs
        // relevance, not correctness.
        // A meeting summary is the same shape as a briefing: prose drawn
        // from text the reader already has, where a weak summary is
        // visibly weak and the verbatim transcript sits right under it as
        // the correction. No reason to pay the flagship's rate.
        "meeting_summary" => MID_MODEL,
        "booking_kind" => MID_MODEL,
        // Meeting research and its relevance check reason over everything
        // known about a meeting: the flagship (2026-10-22).
        // Luna searches (the flagship refuses thinking with tools, so its
        // tool rounds ran with thinking off: 2026-10-22); the flagship then
        // reasons over everything found, with no tools, and judges what
        // matters.
        "prep_research" => MID_MODEL,
        "prep_research_plan" | "prep_research_review" | "prep_research_final" | "prep_relevance" => MODEL,

        "world" | "hype" | "briefing" | "verdict" | "fact_attribution" => MID_MODEL,

        // INFERRED: grouping moments into stretches and labelling each
        // with one of six activity kinds, plus prose over material the
        // reader can check on the same screen. A weak episode title reads
        // as vague; it does not tell anyone the wrong thing, and the
        // sessions behind it stay intact either way.
        //
        // `episode` is also the highest-volume purpose in this feature --
        // it runs over every stretch of every day -- so it is exactly
        // where the cheap tier is worth having.
        "episode" | "day_narrative" => MID_MODEL,

        // INFERRED: prose over material the code gathered, refreshed a
        // few times a day. A weak profile reads as vague, and the system
        // prompt already tells the answerer to prefer newer context over
        // it, so the failure is a duller opening line, not a wrong fact.
        "profile" => MID_MODEL,
        // A brief of one piece of ongoing work from its evidence, and which
        // pieces are the same work (work_briefs.rs, 2026-11-27): the same
        // writing as the profile, a few a pass.
        "work_brief" | "work_same" => MID_MODEL,
        // What the person decided, read out of their coding conversations
        // (coding_memory.rs, 2026-11-27): the same reading, a few a pass.
        "coding_decisions" => MID_MODEL,
        // Whether a web page's "chat name" is a person or a label on the
        // page (conversations.rs, 2026-11-28): one short reading a new name.
        "chat_title" => MID_MODEL,
        // Whether a message is that person answering an agent's own work
        // (agent_watch.rs, 2026-11-28): one short reading a candidate.
        "agent_reply" => MID_MODEL,

        // Reading episodes and meetings into the world model is the same
        // job as reading a chat into it, and `world` already sits here.
        // Tastes are generalised from a short list of titles: low stakes,
        // and the write goes to a `preference` entity the reader can see
        // and forget.
        "reconcile" | "tastes" => MID_MODEL,

        // The spoken conversation (`agent.rs`), which is a different job
        // from the typed `ask` it used to share a tier with. MEASURED
        // 2026-09-22, in characters on the wire rather than in quality:
        // Deepgram re-sends the whole system prompt and all 19 tool
        // schemas on EVERY turn -- ~2,550 tokens fixed, before the
        // profile, open loops and standing instructions ride along -- and
        // a turn with a tool call is two round trips. Terra at
        // $2.00/$12.00 made the thinking the second-largest line on a
        // conversation; luna is a tenth of that on both halves.
        //
        // Why the quality bar is different here, and not a downgrade of
        // the kind this file otherwise refuses: a spoken turn is two
        // sentences and a tool choice, held to the same grounding rules,
        // in front of the reader who can correct it immediately. A typed
        // `ask` writes prose that gets read carefully and kept. What to
        // watch: whether it picks the right tool among nineteen, and
        // whether `find_open_task` matches get vaguer. One word here
        // reverts it.
        "voice" => MID_MODEL,

        // INFERRED: grouping a handful of short strings by meaning. The
        // prompt is told to leave values apart when unsure, so the cheap
        // failure is no grouping -- today's behaviour -- rather than two
        // real facts wrongly merged.
        "fact_canonical" => MID_MODEL,

        // STAYS ON TERRA, deliberately.
        //
        // `is_broadcast` because it MEASURED WORSE on every cheap model
        // (2/4 against terra's 3/4) -- and terra failing one of four says
        // the ceiling here is the prompt, not the model. Making a weak
        // prompt cheaper is not an improvement.
        //
        // `resolution`, `reply_settles` and `mail_resolves` because they
        // decide whether something the reader is waiting on is finished.
        // Untested at the cheap tiers, and the failure is exactly the
        // invisible kind.
        //
        // `commitment_merge` for the identical reason, in the opposite
        // direction: folding two real, different commitments into one
        // silently drops whichever one the reader never sees again. Same
        // failure class as the three above, same tier.
        //
        // `ask` because the reader reads the words.
        //
        // `meeting_commitments` (2026-09-30) because what it finds becomes
        // an open loop the reader is shown and reminded about, read out of
        // a rough call transcript, and it is untested at the cheap tiers.
        // Named here rather than left to fall through, so moving it is a
        // decision someone makes on purpose.
        "meeting_commitments" => MODEL,
        // `progress_assistant` (2026-09-30): which open task a Claude or
        // ChatGPT session is work on. Matching by meaning across different
        // words for one thing ("launch film" / "launch video") is the whole
        // job; a wrong match puts false progress on the reader's list.
        "progress_assistant" => MODEL,
        // Live answers in a meeting (2026-09-30): streamed, so the first
        // words land in ~1.7 s. Measured on the same two-question moment,
        // gpt-6-luna answered as well as terra and a little faster, so
        // luna serves these and web search.
        "meeting_assist" | "meeting_assist_web" => MID_MODEL,
        // Who someone is before a meeting (meeting_brief.rs, 2026-10-16):
        // the same web search; the message the reader reads stays on MODEL.
        "meeting_research" => MID_MODEL,
        "ask_web" => MID_MODEL,
        // Decides how a question is answered, before it is (ask_plan.rs):
        // fast, and it only has to read meaning.
        "ask_plan" => MID_MODEL,
        // Which of a few named people the user means, from their profile:
        // a closed pick over a short list, one call per unresolved name.
        "who_is_meant" => MID_MODEL,
        // Whether a spoken calendar or mail action matches what was said,
        // before it is carried out: a short read of the conversation.
        "voice_check" => MID_MODEL,
        // "Your words" (vocab.rs): which fixes were mishearings, and which
        // recurring words are vocabulary. Closed labels over short lists.
        "vocab_daily" => MID_MODEL,
        // Did this request ask for text to be typed into an app (screen_look::may_type).
        "type_check" => MID_MODEL,
        // Which found photo fits the picture asked for (screen_look::find_photo).
        "image_pick" => MID_MODEL,
        // Does a job belong with this agent (agents::job_fits)?
        "agent_fit" => MID_MODEL,
        // Which of an agent's chat lines and skills answer a question
        // (agent_context::tool_agent_history): numbers picked from a list.
        "agent_history" => MID_MODEL,
        // Were these words said to Jelly (agent::for_jelly)?
        // The stronger model: the middle one judged the same line both ways
        // from one run to the next ("Mom, I'll be down for dinner", Talk
        // self-test 2026-11-05). It runs alongside the reply.
        "talk_addressee" => MODEL,
        // What a thing looks like, for Look's picture, while the plan is made.
        "look_picture_brief" => MID_MODEL,
        // A message Talk types, rewritten in the person's voice while they
        // wait (`your_voice::in_their_voice`): three takes, then code picks
        // the one that measures closest to their real messages.
        "voice_rewrite" => MID_MODEL,
        // The shadow label for "pick the action first" (ask_route.rs):
        // a closed set of eight labels, ~$0.0004 a question on luna.
        "ask_route" => MID_MODEL,
        _ => MODEL,
    }
}

/// (input, output) USD per million tokens for `MODEL`. Lives next to
/// `MODEL` on purpose: the cost dashboard was left priced at gpt-4o-mini's
/// rates after the terra swap, so every "spent"/"saved" figure was ~13-20x
/// wrong. Keeping the price beside the model, matched on the same constant,
/// means the two can never silently diverge again -- add a row when pinning
/// a new model; the guard test in usage.rs fails if `MODEL` has no row.
/// (input, output) USD per million tokens for `MODEL` -- the flagship.
pub(crate) fn cloud_rates_usd_per_mtok() -> (f64, f64) {
    rates_for_model(MODEL)
}

/// Rates for a specific model.
///
/// Needed once routing became per purpose: pricing every call at the
/// flagship's rate would have reported a saving that never happened, and
/// the ledger being wrong about cost is how a bad decision gets made
/// confidently.
pub(crate) fn rates_for_model(model: &str) -> (f64, f64) {
    /// Rows are matched exactly, then by longest prefix on a `-` boundary.
    /// OpenAI resolves an alias to a dated snapshot in the response
    /// (`gpt-5-nano` comes back as `gpt-5-nano-2025-08-07`), and the proxy
    /// prices what the model SAID it was -- so exact matching sent every
    /// snapshot to the flagship fallback. Caught 2026-09-24 on a live
    /// row: one session title priced at ~38x its real cost. Longest-prefix matters because `gpt-4o` is itself a prefix of
    /// `gpt-4o-mini`.
    const TABLE: &[(&str, f64, f64)] = &[
        ("gpt-5.6-terra", 2.00, 12.00),
        // The GPT-6 catalogue, 2026-09-23. Sol is Terra's successor at the
        // same input price and $10 output instead of $12 -- but it charges
        // $2.50/Mtok for cache WRITES where Terra charges nothing, which
        // for our input-heavy classification work is the larger number of
        // the two (see `cache_write_rate_for_model`).
        ("gpt-6-sol", 2.00, 10.00),
        // GPT-6.1 Sol (2026-10-10): 6 Sol's rates, cached input at $0.10
        // instead of $0.20 -- the relay prices that (pricing.ts).
        ("gpt-6.1-sol", 2.00, 10.00),
        // GPT-6.2 Sol (2026-11-17): the same $2 in and $10 out, cached
        // input $0.10, cache writes $2.50, as published.
        ("gpt-6.2-sol", 2.00, 10.00),
        // GPT-6.1 Terra (2026-10-28: the flagship from now on):
        // half of 6.1 Sol on input and output, cached input $0.05, cache
        // writes $1.25 (the relay prices both, pricing.ts).
        ("gpt-6.1-terra", 1.00, 5.00),
        ("gpt-6-luna", 0.10, 0.50),
        ("gpt-5.6-luna", 0.20, 1.20),
        // From the published catalogue, 2026-09-14.
        ("gpt-5-nano", 0.05, 0.40),
        ("gpt-5-mini", 0.25, 2.00),
        // Deck pictures (actions.rs via the relay's /v1/images); 1.5 at
        // 1's rates until its own are confirmed, as on the Worker.
        ("gpt-image-1", 5.00, 40.00),
        ("gpt-image-1.5", 5.00, 40.00),
        // Their replacements (2026-11-16), the relay's rates.
        ("gpt-image-2.6-sunburst", 5.00, 30.00),
        ("gpt-image-2.6-flare", 5.00, 30.00),
        // Input rate published; output not seen, so it is pinned to luna's
        // rather than invented. Nothing routes here today -- if something
        // does, verify this first.
        ("gpt-5.4-nano", 0.20, 1.20),
        ("gpt-6-astra", 10.00, 50.00),
        ("gpt-4o-mini", 0.15, 0.60),
        ("gpt-4o", 2.50, 10.00),
        // BEAM's judge (its src/llm.py), published rates.
        ("gpt-4.1-mini", 0.40, 1.60),
    ];
    let mut best: Option<(usize, f64, f64)> = None;
    for &(name, input, output) in TABLE {
        if model == name {
            return (input, output);
        }
        // The boundary check keeps a shorter family name from swallowing a
        // longer one that merely starts the same way.
        if model.len() > name.len()
            && model.starts_with(name)
            && model.as_bytes()[name.len()] == b'-'
            && best.is_none_or(|(len, _, _)| name.len() > len)
        {
            best = Some((name.len(), input, output));
        }
    }
    // Unknown model: the flagship's rates rather than $0, so a forgotten
    // row overstates the bill instead of hiding it.
    best.map_or((2.00, 12.00), |(_, input, output)| (input, output))
}

/// USD per million tokens for input the provider served from its cached
/// prefix. Lives beside the full rates for the same reason they live
/// beside `MODEL`: a discount that drifts from the shipped model is how
/// the dashboard ends up confidently wrong.
///
/// **Verify this against the current price list before trusting a
/// savings figure.** It is a published discount off the input rate, not
/// a number this code can derive, and providers change it. The ratio is
/// stated explicitly (rather than a hardcoded dollar figure) so that a
/// model swap carries it correctly, and so that the one number needing
/// human confirmation is visible on one line.
const CACHED_INPUT_DISCOUNT: f64 = 0.10; // cached input billed at 10% of full input rate

/// What a cache WRITE costs relative to the uncached input rate.
///
/// 1.25x, from OpenAI's published pricing for the gpt-5.6 family:
/// uncached input $2.00/Mtok, cache write $2.50/Mtok, cached read
/// $0.20/Mtok (0.1x). Models before gpt-5.6 charged nothing extra to
/// write.
///
/// This was previously 2.2, derived from one day's dashboard totals
/// rather than looked up, and it was wrong by 76%. The arithmetic it
/// supports is what tells the reader whether a change saved money, so a
/// guessed constant is worse than no constant.
const CACHE_WRITE_PREMIUM: f64 = 1.25;

/// Below this, a prompt is not cache-eligible at all, so it neither hits
/// nor incurs a write charge. OpenAI's documented minimum.
pub const CACHE_MIN_PROMPT_TOKENS: i64 = 1024;

/// Rate for input tokens written to the prompt cache.
pub fn cache_write_rate_usd_per_mtok() -> f64 {
    cache_write_rate_for_model(model_for("ask"))
}

/// What one model charges to WRITE a prompt prefix into the cache.
///
/// Not one number for the catalogue, and not a surcharge either: every
/// input token is billed at exactly ONE of three rates -- uncached,
/// cached-read (0.1x), or cache-write (1.25x). The caching guide draws
/// the line at the model family: **gpt-5.6 and later charge to write,
/// earlier models do not.**
///
/// Corrected 2026-09-23, twice in one evening. First this was a flat
/// constant, which overstated every pre-5.6 model. Then it was narrowed
/// to gpt-6 only, on the strength of a dash in the model-compare table --
/// and the pricing page and the caching guide both say gpt-5.6-terra
/// charges the same $2.50 as Sol. That error mattered: it is the exact
/// term that decides whether Sol is cheaper than Terra, and with it wrong
/// the answer came out backwards.
pub(crate) fn cache_write_rate_for_model(model: &str) -> f64 {
    let input = rates_for_model(model).0;
    if model.starts_with("gpt-6") || model.starts_with("gpt-5.6") {
        input * CACHE_WRITE_PREMIUM
    } else {
        // gpt-5-nano, gpt-4o and older: a write costs plain input.
        input
    }
}

pub(crate) fn cached_rate_usd_per_mtok() -> f64 {
    cloud_rates_usd_per_mtok().0 * CACHED_INPUT_DISCOUNT
}

/// Whether `model` accepts a `temperature` override. The GPT-5.x/6.x
/// families do not -- they 400 on anything but the default 1 -- so we must
/// OMIT the field for them rather than send our usual deterministic 0. Older
/// families (gpt-4o, gpt-4, gpt-3.5) accept it. Detected by prefix so a
/// future gpt-5/6 point release does not silently re-break every cloud call.
fn supports_temperature(model: &str) -> bool {
    !(model.starts_with("gpt-5") || model.starts_with("gpt-6"))
}

/// Whether Jelly can reason at all.
///
/// Signed in is the normal answer: the proxy holds the key, so the app
/// needs nothing of its own. `key_present()` is now only the developer
/// environment override.
///
/// This checked `key_present()` alone until 2026-09-21 and was left saying
/// "no API key is set" to a reader who had just signed in successfully --
/// the credential had moved, and the question had not moved with it.
pub fn is_available() -> bool {
    crate::backend::relay_thinks() || key_present() || crate::own_engine::usable()
}

/// The key, for the batch path.
///
/// Same resolution as the synchronous path -- settings, then environment,
/// then Keychain -- exposed separately only because `batch.rs` is a
/// different module and the synchronous one is private by design.
pub fn api_key_for_batch() -> Result<String, DeliberationError> {
    api_key()
}

/// No account and no key of their own: search by meaning runs on this
/// Mac's own encoder (`embeddings.rs`), which needs neither. Every
/// embedding failed with "not signed in" before, every minute (owner,
/// 2026-12-10: yes to "search by meaning on the Mac's own model").
pub(crate) fn device_embeds() -> bool {
    cfg!(target_os = "macos") && !cfg!(test) && crate::own_ai::server_off() && resolved_key().is_none()
}

/// Whether anything here can make a vector now.
pub fn can_embed() -> bool {
    crate::backend::relay_thinks() || key_present() || device_embeds()
}

/// The texts through the Mac's encoder, in one space (Latin), widened
/// with zeros to the index's width: zeros change no cosine, so these
/// vectors compare with each other exactly as at their own width. A
/// failure to load the encoder is an error, never a made-up vector.
fn embed_on_device(texts: &[String]) -> Result<Vec<Vec<f32>>, DeliberationError> {
    std::panic::catch_unwind(|| {
        texts
            .iter()
            .map(|t| {
                let mut v = crate::embeddings::embed_latin(t);
                v.resize(EMBED_DIMENSION, 0.0);
                v
            })
            .collect::<Vec<_>>()
    })
    .map_err(|_| DeliberationError("this Mac's own search model could not load".into()))
}

/// The embedding model.
///
/// 8,191-token context against the on-device encoder's 256, one vector
/// space across every language instead of two that cannot be compared,
/// and $0.02 per million tokens. The 256-token ceiling is what made a
/// 12,000-character capture 90% invisible to semantic search and what the
/// deleted chunking work existed to route around; at 8,191 tokens the
/// problem does not arise.
pub(crate) const EMBED_MODEL: &str = "text-embedding-3-small";

/// Its width. Larger than the on-device encoder's 512, so the vector
/// index is rebuilt rather than migrated.
pub(crate) const EMBED_DIMENSION: usize = 1536;

/// One client for every embedding, so its connection stays open between
/// searches instead of each one paying a new TLS handshake.
fn embed_client() -> Result<reqwest::Client, DeliberationError> {
    static CLIENT: std::sync::OnceLock<reqwest::Client> = std::sync::OnceLock::new();
    if let Some(c) = CLIENT.get() {
        return Ok(c.clone());
    }
    let c = reqwest::Client::builder()
        .timeout(crate::deliberation::GENERATE_TIMEOUT)
        .pool_idle_timeout(std::time::Duration::from_secs(300))
        .tcp_keepalive(std::time::Duration::from_secs(30))
        .build()
        .map_err(|e| DeliberationError(e.to_string()))?;
    Ok(CLIENT.get_or_init(|| c).clone())
}

/// A question's embedding, made once. One Ask Jelly answer embedded the
/// same question up to three times (memory search, the events search,
/// procedural memory), each a ~1 s network call (2026-10-21); and
/// `prefetch_query` starts it the moment the question is sent, while the
/// routing step runs, so the search finds it ready. A second caller while
/// the first is still waiting shares its answer instead of asking again.
pub fn embed_query(text: &str) -> Result<Vec<f32>, DeliberationError> {
    use std::sync::{Arc, Condvar, Mutex};
    type Slot = Arc<(Mutex<Option<Result<Vec<f32>, String>>>, Condvar)>;
    struct Entry {
        at: std::time::Instant,
        slot: Slot,
    }
    static CACHE: Mutex<Option<std::collections::HashMap<String, Entry>>> = Mutex::new(None);
    const TTL: std::time::Duration = std::time::Duration::from_secs(600);
    const MAX: usize = 256;

    let key = text.trim().to_string();
    let (slot, mine) = {
        let mut guard = CACHE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let map = guard.get_or_insert_with(Default::default);
        match map.get(&key) {
            Some(e) if e.at.elapsed() < TTL => (e.slot.clone(), false),
            _ => {
                if map.len() >= MAX {
                    map.retain(|_, e| e.at.elapsed() < TTL);
                    if map.len() >= MAX {
                        map.clear();
                    }
                }
                let slot: Slot = Arc::new((Mutex::new(None), Condvar::new()));
                map.insert(key.clone(), Entry { at: std::time::Instant::now(), slot: slot.clone() });
                (slot, true)
            }
        }
    };
    if mine {
        let made = embed_batch(&[key.clone()])
            .and_then(|mut v| if v.is_empty() { Err(DeliberationError("no embedding came back".into())) } else { Ok(v.remove(0)) });
        if made.is_err() {
            // A failure is not remembered: the next caller asks again.
            if let Some(map) = CACHE.lock().unwrap_or_else(std::sync::PoisonError::into_inner).as_mut() {
                map.remove(&key);
            }
        }
        let (lock, ready) = &*slot;
        *lock.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(made.clone().map_err(|e| e.0));
        ready.notify_all();
        return made;
    }
    let (lock, ready) = &*slot;
    // Bounded: if the caller making it never finishes (a panic), this one
    // asks for itself rather than waiting forever.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    let mut got = lock.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    while got.is_none() {
        let left = deadline.saturating_duration_since(std::time::Instant::now());
        if left.is_zero() {
            drop(got);
            if let Some(map) = CACHE.lock().unwrap_or_else(std::sync::PoisonError::into_inner).as_mut() {
                map.remove(&key);
            }
            return embed_batch(&[key]).and_then(|mut v| if v.is_empty() { Err(DeliberationError("no embedding came back".into())) } else { Ok(v.remove(0)) });
        }
        got = ready.wait_timeout(got, left).map(|(g, _)| g).unwrap_or_else(|e| e.into_inner().0);
    }
    got.clone().unwrap().map_err(DeliberationError)
}

/// Starts `embed_query` for a question in the background and returns.
pub fn prefetch_query(text: &str) {
    let text = text.trim().to_string();
    if text.is_empty() || cfg!(test) {
        return;
    }
    std::thread::spawn(move || {
        let _ = embed_query(&text);
    });
}

/// Embeds a batch of texts in one request.
///
/// Batched because the API accepts an array and the per-request overhead
/// dwarfs the tokens for short inputs -- and because embedding is the one
/// place this app has thousands of small items to process at once.
pub fn embed_batch(texts: &[String]) -> Result<Vec<Vec<f32>>, DeliberationError> {
    if texts.is_empty() {
        return Ok(Vec::new());
    }
    // Capped by ESTIMATED TOKENS, not characters.
    //
    // Live 2026-09-14: a flat 24,000-character cap still tripped
    // `maximum input length is 8192 tokens`. Characters are the wrong unit
    // -- English prose runs about four characters per token, but Devanagari
    // and dense interface fragments (names, numbers, timestamps, attachment
    // filenames) tokenise at closer to one and a half. A cap that is
    // generous for a paragraph of English is far too generous for a Hindi
    // message or a mailbox scrape.
    //
    // Truncating here rather than at each call site means one oversized
    // capture cannot fail a batch of good ones, and no caller has to know
    // the limit exists.
    const MAX_EMBED_TOKENS: usize = 7_500; // headroom under the model's 8,192
    fn estimated_tokens(s: &str) -> usize {
        let mut ascii = 0usize;
        let mut wide = 0usize;
        for c in s.chars() {
            if c.is_ascii() { ascii += 1 } else { wide += 1 }
        }
        // Two characters per token for ASCII, not four.
        //
        // Four is right for English prose and wrong for this corpus. A
        // screen capture is largely identifiers, timestamps and reference
        // numbers -- "74119666239001795625153", "rfnd_TUl7pqUwnd8EfM",
        // "4Septemberat12:22" -- and those tokenise near one character per
        // token. Estimating generously means the request is rejected, and a
        // rejection fails the whole batch, so the estimate is deliberately
        // pessimistic: a little wasted window costs nothing, an HTTP 400
        // costs every good item alongside it.
        ascii / 2 + (wide * 2) / 3
    }
    let capped: Vec<String> = texts
        .iter()
        .map(|t| {
            if estimated_tokens(t) <= MAX_EMBED_TOKENS {
                return t.clone();
            }
            // Walk the characters, stopping at the budget, so a mixed-script
            // capture is cut where its real cost runs out rather than at a
            // character count that means different things in each script.
            let mut budget = MAX_EMBED_TOKENS * 2;
            let mut out = String::new();
            for c in t.chars() {
                let cost = if c.is_ascii() { 1 } else { 3 };
                if budget < cost {
                    break;
                }
                budget -= cost;
                out.push(c);
            }
            out
        })
        .collect();
    if device_embeds() {
        return embed_on_device(&capped);
    }
    // Not `?` -- route() decides whether a provider key is needed at all.
    // With `?` here, a signed-in reader with no key of their own never
    // reached the proxy: the error fired one line too early.
    let key = api_key();
    let capped: Vec<String> = capped.iter().map(|t| crate::scrub::for_model(t)).collect();
    let body = serde_json::json!({ "model": EMBED_MODEL, "input": capped });

    crate::rt::block_on(async move {
        let client = embed_client()?;
        let routed = crate::backend::route(
            crate::backend::Endpoint::Embeddings, EMBEDDINGS_URL, key.clone())?;
        crate::egress::note_text("embedding", routed.hosted, "openai", &capped.join("\n---\n"));
        let resp = client
            .post(&routed.url)
            .bearer_auth(&routed.bearer)
            .header("x-jelly-purpose", "embedding")
            .json(&body)
            .send()
            .await
            .map_err(|e| DeliberationError(format!("embedding request failed: {}", why(&e))))?;

        let status = resp.status();
        if status == reqwest::StatusCode::UNAUTHORIZED {
            crate::backend::session_rejected(routed.hosted);
        }
        if !status.is_success() {
            let text = resp.text().await.unwrap_or_default();
            if let Some(words) = crate::backend::refusal_words(&text) {
                return Err(DeliberationError(words));
            }
            let msg = format!("embeddings returned HTTP {status}: {text}");
            crate::usage::note_reasoning_failure(&msg);
            return Err(DeliberationError(msg));
        }
        let v: serde_json::Value = resp
            .json()
            .await
            .map_err(|e| DeliberationError(format!("embeddings returned no JSON: {e}")))?;

        if let Some(u) = v.get("usage").and_then(|u| u.get("prompt_tokens")).and_then(|t| t.as_i64()) {
            crate::usage::record("cloud", "embedding", u, 0, 0);
        }

        let data = v
            .get("data")
            .and_then(|d| d.as_array())
            .ok_or_else(|| DeliberationError("embeddings response had no data array".into()))?;

        // Ordered by index, not by arrival: the API documents that the
        // array may come back out of order, and a silently shuffled batch
        // would attach every vector to the wrong text.
        let mut out: Vec<(usize, Vec<f32>)> = data
            .iter()
            .filter_map(|row| {
                let idx = row.get("index")?.as_u64()? as usize;
                let vec = row
                    .get("embedding")?
                    .as_array()?
                    .iter()
                    .filter_map(|n| n.as_f64().map(|f| f as f32))
                    .collect::<Vec<f32>>();
                Some((idx, vec))
            })
            .collect();
        out.sort_by_key(|(i, _)| *i);

        if out.len() != texts.len() {
            return Err(DeliberationError(format!(
                "embeddings returned {} vectors for {} inputs",
                out.len(),
                texts.len()
            )));
        }
        Ok(out.into_iter().map(|(_, v)| v).collect())
    })
}

fn api_key() -> Result<String, DeliberationError> {
    resolved_key().ok_or_else(|| DeliberationError(
        "no OpenAI key: set it in Settings, or set OPENAI_API_KEY / the 'cloud-reasoning-api-key-openai' Keychain item".to_string(),
    ))
}

#[derive(Serialize)]
struct ChatMessage<'a> {
    role: &'a str,
    content: &'a str,
}

#[derive(Serialize)]
struct ChatRequest<'a> {
    model: &'a str,
    messages: [ChatMessage<'a>; 2],
    /// Routing hint so requests sharing a prefix land on the same cache
    /// node. Does not change what the model sees; it raises the hit rate
    /// for prompts that are already cacheable.
    ///
    /// Worth having because the account was measured at 0.53 cache reads
    /// per write on 2026-09-13 -- below 1.0, caching costs more than it
    /// saves, since gpt-5.6 bills writes as well as discounting reads.
    /// Keyed per purpose: every call of one purpose shares an identical
    /// system prompt, so that is exactly the group whose prefixes repeat.
    prompt_cache_key: &'a str,
    /// Omitted entirely (not sent as null) for models that reject overrides
    /// -- see `supports_temperature`.
    #[serde(skip_serializing_if = "Option::is_none")]
    temperature: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    response_format: Option<serde_json::Value>,
    /// Sent only for purposes listed in `reasoning_for`; every other call
    /// keeps the model's default, as before.
    #[serde(skip_serializing_if = "Option::is_none")]
    reasoning_effort: Option<&'static str>,
}

/// Reasoning effort for a purpose that must be fast more than deep. Only
/// the v2 router so far: a routing label measured 11.9 s on gpt-5-nano at
/// its default effort (2026-09-29), longer than the answer it gates.
fn reasoning_for(purpose: &str) -> Option<&'static str> {
    match purpose {
        // "none", not "minimal": both run on gpt-6-luna since 2026-11-16,
        // which refuses "minimal" (HTTP 400, 2026-10-14).
        "route" => Some("none"),
        "look_answered" => Some("none"),
        // Typed judgements on the person's own key: numbers, before Ask
        // Jelly reads (typesafe.rs).
        "judge" => Some("none"),
        // Writing down what a window shows: reading, not reasoning; the
        // person is waiting for the answer (2026-10-30).
        // "none" since 2026-11-19: measured on one real window, the same
        // reading took 9.7 s at "low" and 6.2 s at "none".
        "screen_read" => Some("none"),
        // A photo from the phone, written down the same way (2026-11-26).
        "photo_read" => Some("none"),
        // A person is holding a key and waiting to be taught.
        "look_explain" => Some("low"),
        "look_scene" => Some("low"),
        "look_scene_review" => Some("low"),
        "look_pins" => Some("low"),
        // Meeting notes are a rewrite of text already in hand, not a
        // puzzle: on gpt-5-nano the default effort spent ~7.8k output
        // tokens and over a minute per call (staging log, 2026-10-22),
        // most of it thinking. A short think writes the same notes fast.
        "meeting_summary" => Some("low"),
        // Picking a route is reading, not solving: at "low" the first live
        // plan took over 5 s for 158 tokens and missed its cap (2026-10-23).
        // gpt-5-nano was compared beside it on three live questions
        // (2026-10-23): it agreed on one route, dropped the web search on
        // both "current pricing" questions, and was no faster.
        "ask_plan" => Some("none"),
        // Both stand between a spoken line and Jelly's reply: at the
        // default effort the addressee check took 3 to 4.6 s per line
        // (Talk self-test, 2026-11-04). Reading one line for who it is to
        // needs no long think.
        "agent_fit" => Some("none"),
        // Judged alongside the reply, so a little thought costs no wait;
        // at "none" it threw out their corrections (2026-11-05).
        "talk_addressee" => Some("low"),
        "who_is_meant" => Some("low"),
        "voice_check" => Some("low"),
        "vocab_daily" => Some("low"),
        "type_check" => Some("low"),
        "voice_rewrite" => Some("low"),
        _ => None,
    }
}

#[derive(Deserialize)]
struct ChatResponse {
    choices: Vec<ChatChoice>,
    /// The model that ACTUALLY answered, as OpenAI reports it.
    ///
    /// Not the same thing as the model we asked for. The proxy can
    /// repoint the flagship from its admin panel (see the Worker's
    /// `flagship_model`), so a build compiled against gpt-5.6-terra may
    /// legitimately be answered by gpt-6-sol -- and logging the request's
    /// model made that swap invisible from this side, and would have
    /// priced it wrong too. Whatever comes back here is the truth.
    #[serde(default)]
    model: Option<String>,
    /// Exact billed counts, straight from the API -- the ledger's cloud
    /// side (see usage.rs) is real numbers, never estimates.
    usage: Option<ChatUsage>,
}

#[derive(Deserialize)]
struct ChatUsage {
    prompt_tokens: i64,
    completion_tokens: i64,
    #[serde(default)]
    prompt_tokens_details: Option<PromptTokensDetails>,
    #[serde(default)]
    completion_tokens_details: Option<CompletionTokensDetails>,
}

#[derive(Deserialize, Default)]
struct CompletionTokensDetails {
    #[serde(default)]
    reasoning_tokens: i64,
}

#[derive(Deserialize, Default)]
struct PromptTokensDetails {
    #[serde(default)]
    cached_tokens: i64,
}

#[derive(Deserialize)]
struct ChatChoice {
    message: ChatChoiceMessage,
}

#[derive(Deserialize)]
struct ChatChoiceMessage {
    /// Absent when the model answered with tool calls instead of words.
    #[serde(default)]
    content: Option<String>,
    #[serde(default)]
    tool_calls: Option<Vec<ToolCall>>,
}

#[derive(Deserialize, Clone)]
struct ToolCall {
    id: String,
    function: ToolFunction,
}

#[derive(Deserialize, Clone)]
struct ToolFunction {
    name: String,
    /// A JSON string, as the API sends it -- parsed by the handler.
    arguments: String,
}

/// A request whose message list can grow: one round of tool calls
/// appends the assistant's turn and one tool result per call.

/// The thinking settings a tool call may carry, in the order they are
/// tried: "none" first (gpt-5.6-terra takes nothing else with tools), then
/// "low", then none at all.
const EFFORTS_WITH_TOOLS: [Option<&str>; 3] = [Some("none"), Some("low"), None];

/// The setting the flagship last took with tools, so a refusal is paid for
/// once per run rather than on every round of every question.
static EFFORT_FOR_TOOLS: std::sync::Mutex<Option<Option<&'static str>>> = std::sync::Mutex::new(None);

fn effort_for_tools() -> Option<&'static str> {
    EFFORT_FOR_TOOLS.lock().unwrap().unwrap_or(Some("none"))
}

fn remember_effort_for_tools(e: Option<&'static str>) {
    *EFFORT_FOR_TOOLS.lock().unwrap() = Some(e);
}

#[derive(Serialize)]
struct ToolChatRequest<'a> {
    model: &'a str,
    messages: Vec<serde_json::Value>,
    /// Left out when there are none: a request with tools, even an empty
    /// list, may be refused a thinking setting (ask_decide.rs).
    #[serde(skip_serializing_if = "no_tools")]
    tools: &'a [serde_json::Value],
    prompt_cache_key: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    temperature: Option<f32>,
    /// `"none"` whenever tools are sent, and absent otherwise.
    ///
    /// A reasoning model applies its own default reasoning effort, and
    /// OpenAI refuses that together with function tools on chat
    /// completions: "Function tools with reasoning_effort are not
    /// supported for gpt-5.6-terra in /v1/chat/completions. To use
    /// function tools, use /v1/responses or set reasoning_effort to
    /// 'none'." Nothing here ever set the field, so nothing here ever
    /// suspected it -- and every tool-calling ask came back 400 while
    /// `ask_jelly_core` swallowed the error and returned an empty one
    /// (found 2026-09-23 by the first benchmark run; the same refusal
    /// had already been fixed once on the proxy's voice route).
    #[serde(skip_serializing_if = "Option::is_none")]
    reasoning_effort: Option<&'a str>,
    /// Set only under `SearchPolicy::Fixed`, to make the round's one call
    /// a search. Never sent by the shipped path.
    #[serde(skip_serializing_if = "Option::is_none")]
    tool_choice: Option<serde_json::Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    parallel_tool_calls: Option<bool>,
}

fn no_tools(t: &&[serde_json::Value]) -> bool {
    t.is_empty()
}

thread_local! {
    /// The thinking an answer with no tools runs at, when the question was
    /// judged to need it (ask_decide.rs): lighter thinking wherever
    /// possible.
    static THINKING: std::cell::Cell<Option<&'static str>> = const { std::cell::Cell::new(None) };
}

/// Runs `f` with `generate_with_tools`'s tool-less answers on this thread
/// thinking at `effort`.
pub fn with_thinking<R>(effort: &'static str, f: impl FnOnce() -> R) -> R {
    let before = THINKING.with(|t| t.replace(Some(effort)));
    let out = f();
    THINKING.with(|t| t.set(before));
    out
}

/// How the answering model may search before it answers. `Normal` is the
/// app; the other two exist so the benchmark can hold search constant
/// while it changes the prompt (evals.rs, `longmemeval_conditions`).
///
/// Both controlled policies answer at reasoning effort "none", the effort
/// every tool-offering round already runs at: a shipped answer is given at
/// "none" unless the model spends all `MAX_TOOL_ROUNDS` (no question in
/// the 2026-09-27 and -29 runs did). Letting a no-search answer reason
/// would change two things at once.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SearchPolicy {
    /// As shipped: the model decides, up to `MAX_TOOL_ROUNDS` rounds.
    Normal,
    /// No tools at all; the model answers from the prompt.
    Off,
    /// Exactly this many rounds of one `search_memory` call each, the
    /// query the model's own, then an answer with no tools.
    Fixed(usize),
    /// The model decides, up to this many rounds (meeting research,
    /// `prep_research.rs`, which plans and investigates).
    UpTo(usize),
}

/// How many rounds of tool calls one question may spend. Enough to
/// search, look someone up, and search again; not enough to wander.
const MAX_TOOL_ROUNDS: usize = 4;

/// A chat completion that may call tools before answering.
///
/// This is the difference between retrieval and memory. `generate_text`
/// hands the model whatever one search guessed was relevant and hopes;
/// here the model reads that, decides what it is missing, and asks for
/// it -- another search, a person, the open loops -- up to
/// `MAX_TOOL_ROUNDS` times. `handler` runs each call locally and returns
/// the tool's text; nothing about the tools leaves the machine except
/// their names and the arguments the model chose.
///
/// The proxy forwards request bodies verbatim and parses responses only
/// for usage counts, so `tools` and `tool_calls` pass through it
/// untouched (checked against `proxy.ts` before this was written).
thread_local! {
    /// Where a tool-loop answer's words go as they are written, when the
    /// caller wants them (`with_text_sink`). Chat shows them as they come
    /// so the wait feels shorter.
    static TEXT_SINK: std::cell::RefCell<Option<std::rc::Rc<dyn Fn(&str)>>> = std::cell::RefCell::new(None);
}

/// Runs `f` with the answer's words streamed to `sink` (the whole text so
/// far, each time it grows). Only `generate_with_tools` on this thread
/// streams; everything else is unchanged.
thread_local! {
    /// Set by a tool handler to end the answer running on this thread
    /// after the current round: the early answer, when it reaches for an
    /// action it may not take (2026-10-25: it was told "not available",
    /// wrote "I can't make the doc", and that flashed on screen before
    /// the real answer replaced it).
    static ABANDON: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Answers the reader stopped (Stop), by chat. Checked between
/// tool rounds and while words stream in; the answer then ends with an
/// error that says "stopped".
static STOPPED: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

thread_local! {
    /// The chat the answer on this thread belongs to, for `STOPPED`.
    static STOP_KEY: std::cell::RefCell<Option<String>> = const { std::cell::RefCell::new(None) };
}

pub const STOPPED_ERROR: &str = "stopped";

pub fn stop_answer(chat_id: &str) {
    let mut s = STOPPED.lock().unwrap();
    if !s.iter().any(|k| k == chat_id) {
        s.push(chat_id.to_string());
    }
}

pub fn clear_stop(chat_id: &str) {
    STOPPED.lock().unwrap().retain(|k| k != chat_id);
}

fn is_stopped(chat_id: &str) -> bool {
    STOPPED.lock().unwrap().iter().any(|k| k == chat_id)
}

fn stop_now() -> bool {
    STOP_KEY.with(|k| k.borrow().as_deref().is_some_and(is_stopped))
}

/// Runs `f` as the answer for `chat_id`: Stop on that chat ends it.
pub fn with_stop_key<R>(chat_id: &str, f: impl FnOnce() -> R) -> R {
    let before = STOP_KEY.with(|k| k.replace(Some(chat_id.to_string())));
    let out = f();
    STOP_KEY.with(|k| *k.borrow_mut() = before);
    out
}

/// Ends the answer running on this thread after the current tool round,
/// with an error, so nothing more of it is written or shown.
pub fn abandon_answer() {
    ABANDON.with(|a| a.set(true));
}

pub fn with_text_sink<R>(sink: std::rc::Rc<dyn Fn(&str)>, f: impl FnOnce() -> R) -> R {
    TEXT_SINK.with(|s| *s.borrow_mut() = Some(sink));
    let out = f();
    TEXT_SINK.with(|s| *s.borrow_mut() = None);
    out
}

/// One round of the tool loop over the streamed route: the same request,
/// read as it is written. Words go to `sink`; tool calls are assembled
/// from their pieces. Returned in the shape the unstreamed route returns,
/// so the loop after it is the same. Any failure (a refused thinking
/// setting, a dropped stream) returns `Err`, and the round is asked again
/// unstreamed.
async fn stream_round(client: &reqwest::Client, purpose: &'static str, key: Result<String, DeliberationError>, body: &ToolChatRequest<'_>, sink: &dyn Fn(&str), stop: Option<&str>) -> Result<ChatResponse, String> {
    let routed = crate::backend::route(crate::backend::Endpoint::ChatStream, OPENAI_URL, key).map_err(|e| e.0)?;
    let mut value = serde_json::to_value(body).map_err(|e| e.to_string())?;
    value["stream"] = serde_json::json!(true);
    value["stream_options"] = serde_json::json!({"include_usage": true});
    let sent = std::time::Instant::now();
    let mut r = client.post(&routed.url).bearer_auth(&routed.bearer).header("x-jelly-purpose", wire_purpose(purpose)).header("content-type", "application/json").body(crate::prompts::wire(&value, routed.hosted)).send().await.map_err(|e| e.to_string())?;
    if !r.status().is_success() {
        return Err(format!("HTTP {}", r.status()));
    }
    // Where a round's seconds go, for perf.log.
    ROUND_MARKS.with(|m| m.set((Some(sent.elapsed().as_millis()), None)));
    let mut buf = String::new();
    let mut text = String::new();
    let mut model: Option<String> = None;
    let mut usage = serde_json::Value::Null;
    // index -> (id, name, arguments so far)
    let mut calls: std::collections::BTreeMap<u64, (String, String, String)> = std::collections::BTreeMap::new();
    let mut done = false;
    while let Some(chunk) = r.chunk().await.map_err(|e| e.to_string())? {
        if stop.is_some_and(is_stopped) {
            return Err(STOPPED_ERROR.into());
        }
        buf.push_str(&String::from_utf8_lossy(&chunk));
        while let Some(i) = buf.find('\n') {
            let line = buf[..i].trim().to_string();
            buf.drain(..=i);
            let Some(data) = line.strip_prefix("data:") else { continue };
            let data = data.trim();
            if data == "[DONE]" {
                done = true;
                continue;
            }
            let Ok(j) = serde_json::from_str::<serde_json::Value>(data) else { continue };
            if let Some(m) = j["model"].as_str() {
                model = Some(m.to_string());
            }
            if j["usage"].is_object() {
                usage = j["usage"].clone();
            }
            let delta = &j["choices"][0]["delta"];
            let said = delta["content"].as_str().is_some_and(|d| !d.is_empty()) || delta["tool_calls"].is_array();
            if said && ROUND_MARKS.with(|m| m.get().1.is_none()) {
                ROUND_MARKS.with(|m| m.set((m.get().0, Some(sent.elapsed().as_millis()))));
            }
            if let Some(d) = delta["content"].as_str() {
                text.push_str(d);
                sink(&plain_dashes(&text));
            }
            if let Some(parts) = delta["tool_calls"].as_array() {
                for part in parts {
                    let entry = calls.entry(part["index"].as_u64().unwrap_or(0)).or_default();
                    if let Some(id) = part["id"].as_str() {
                        entry.0 = id.to_string();
                    }
                    if let Some(n) = part["function"]["name"].as_str() {
                        entry.1.push_str(n);
                    }
                    if let Some(a) = part["function"]["arguments"].as_str() {
                        entry.2.push_str(a);
                    }
                }
            }
            if j["choices"][0]["finish_reason"].is_string() && !j["choices"][0]["finish_reason"].is_null() {
                done = true;
            }
        }
    }
    if !done && text.is_empty() && calls.is_empty() {
        return Err("the stream ended before an answer".into());
    }
    let tool_calls: Vec<serde_json::Value> = calls
        .into_values()
        .map(|(id, name, args)| serde_json::json!({"id": id, "type": "function", "function": {"name": name, "arguments": args}}))
        .collect();
    let message = if tool_calls.is_empty() {
        serde_json::json!({"content": text})
    } else {
        serde_json::json!({"content": if text.is_empty() { serde_json::Value::Null } else { serde_json::json!(text) }, "tool_calls": tool_calls})
    };
    let shaped = serde_json::json!({"choices": [{"message": message}], "model": model, "usage": if usage.is_object() { usage } else { serde_json::Value::Null }});
    serde_json::from_value::<ChatResponse>(shaped).map_err(|e| e.to_string())
}

thread_local! {
    /// The streamed round's reply headers and first written piece (words
    /// or a tool call), in ms after it was sent.
    static ROUND_MARKS: std::cell::Cell<(Option<u128>, Option<u128>)> = const { std::cell::Cell::new((None, None)) };
}

thread_local! {
    /// Tools a handler opened during the running answer (`memory_tools`'
    /// `more_tools`). The handler runs on the loop's own thread, so the
    /// loop picks them up before its next round.
    static OFFERED: std::cell::RefCell<Vec<serde_json::Value>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// Adds tools to the answer running on this thread, from its next round.
pub fn offer_tools(tools: Vec<serde_json::Value>) {
    OFFERED.with(|o| o.borrow_mut().extend(tools));
}

#[cfg(test)]
pub fn take_offered_for_tests() -> Vec<serde_json::Value> {
    OFFERED.with(|o| std::mem::take(&mut *o.borrow_mut()))
}

fn tool_name(t: &serde_json::Value) -> &str {
    t.pointer("/function/name").and_then(|n| n.as_str()).unwrap_or("")
}

pub fn generate_with_tools(
    system: &str,
    prompt: &str,
    tools: &[serde_json::Value],
    purpose: &'static str,
    handler: &dyn Fn(&str, &serde_json::Value) -> String,
    policy: SearchPolicy,
) -> Result<String, DeliberationError> {
    // An AI app on this computer thinks (`own_engine.rs`): it reads
    // Jelly's memory through the app's own relay, and the tools Jelly runs
    // itself come through it too (`own_engine::Acting`).
    if crate::own_engine::chosen().is_some() {
        let sink = TEXT_SINK.with(|s| s.borrow().clone());
        let show = |so_far: &str| {
            if let Some(sink) = sink.as_ref() {
                sink(so_far)
            }
        };
        let wants_tools = !tools.is_empty() && policy != SearchPolicy::Off;
        // Only with no account for now: the open app (owner, 2026-12-10).
        let acting = crate::own_ai::server_off().then_some(crate::own_engine::Acting { tools, run: handler });
        return crate::own_engine::answer(system, prompt, purpose, wants_tools, acting, sink.is_some().then_some(&show as &dyn Fn(&str)), &stop_now);
    }
    let key = api_key();
    let model = model_for(purpose);
    let client = reqwest::Client::builder()
        .timeout(crate::deliberation::GENERATE_TIMEOUT)
        .build()
        .unwrap_or_else(|_| reqwest::Client::new());
    // The last pass before anything leaves (`scrub::for_model`).
    let prompt_scrubbed = crate::scrub::for_model(prompt);
    let prompt = prompt_scrubbed.as_str();
    let mut messages: Vec<serde_json::Value> = vec![
        serde_json::json!({"role": "system", "content": system}),
        serde_json::json!({"role": "user", "content": prompt}),
    ];

    let mut last = match policy {
        SearchPolicy::Normal => MAX_TOOL_ROUNDS,
        SearchPolicy::Off => 0,
        SearchPolicy::Fixed(n) => n,
        SearchPolicy::UpTo(n) => n,
    };
    // The tools in force: the caller's, plus any group opened on the way.
    // Anything left over from an earlier answer on this thread is dropped.
    OFFERED.with(|o| o.borrow_mut().clear());
    ABANDON.with(|a| a.set(false));
    let mut tools: Vec<serde_json::Value> = tools.to_vec();
    let mut opened_rounds = 0usize;
    let started_ms = crate::jobs::now_ms() as i64;
    let started = std::time::Instant::now();
    // Token counts across every round of the exchange, for `answers`.
    let mut spent = (0i64, 0i64, 0i64, 0i64);
    let mut round = 0usize;
    let first_words_noted = std::cell::Cell::new(false);
    while round <= last {
        let forced = matches!(policy, SearchPolicy::Fixed(_)) && round < last;
        let body = ToolChatRequest {
            model,
            messages: messages.clone(),
            // On the last permitted round the model gets no tools, so it
            // must answer with what it has rather than ask again.
            tools: if round == last { &[] } else { &tools },
            prompt_cache_key: purpose,
            temperature: if supports_temperature(model) { Some(0.0) } else { None },
            reasoning_effort: match policy {
                SearchPolicy::Normal => (round < last && !tools.is_empty()).then_some("none"),
                SearchPolicy::Off => Some(THINKING.with(|t| t.get()).unwrap_or("none")),
                SearchPolicy::Fixed(_) => Some("none"),
                // Research reasons about what is missing and what matters:
                // it thinks, every round.
                SearchPolicy::UpTo(_) => Some("medium"),
            },
            tool_choice: forced.then(|| serde_json::json!({"type": "function", "function": {"name": "search_memory"}})),
            parallel_tool_calls: forced.then_some(false),
        };
        let mut body = body;
        if body.reasoning_effort == Some("none") {
            body.reasoning_effort = effort_for_tools();
        }
        if stop_now() {
            return Err(DeliberationError(STOPPED_ERROR.to_string()));
        }
        let sink = TEXT_SINK.with(|s| s.borrow().clone());
        let stop_key = STOP_KEY.with(|k| k.borrow().clone());
        let sent_chars = body.messages.iter().map(|m| m.to_string().len()).sum::<usize>() + body.tools.iter().map(|t| t.to_string().len()).sum::<usize>();
        ROUND_MARKS.with(|m| m.set((None, None)));
        let round_started = std::time::Instant::now();
        let response = crate::rt::block_on(async {
            if let Some(sink) = sink.as_ref() {
                crate::egress::note_text(purpose, crate::backend::session_token().is_some(), "openai", &crate::egress::render_messages(&messages));
                // When the first words are seen, for perf.log.
                let timed = |so_far: &str| {
                    if !so_far.is_empty() && !first_words_noted.replace(true) {
                        crate::db_lock::note_timing(&format!(
                            "[ask] first words after {} ms ({purpose}, round {}, {} ms into the round)",
                            started.elapsed().as_millis(),
                            round + 1,
                            round_started.elapsed().as_millis()
                        ));
                    }
                    sink(so_far)
                };
                match stream_round(&client, purpose, key.clone(), &body, &timed, stop_key.as_deref()).await {
                    Ok(r) => return Ok(r),
                    Err(e) if e == STOPPED_ERROR => return Err(DeliberationError(STOPPED_ERROR.to_string())),
                    Err(e) => println!("[ask] streaming did not work ({e}); asking again without it"),
                }
            }
            let routed = crate::backend::route(crate::backend::Endpoint::Chat, &chat_url(), key.clone())?;
            crate::egress::note_text(purpose, routed.hosted, "openai", &crate::egress::render_messages(&messages));
            let send = |b: &ToolChatRequest| {
                client.post(&routed.url).bearer_auth(&routed.bearer).header("x-jelly-purpose", wire_purpose(purpose)).header("content-type", "application/json").body(crate::prompts::wire(b, routed.hosted)).send()
            };
            let mut resp = send(&body).await.map_err(|e| DeliberationError(format!("failed to reach OpenAI: {}", why(&e))))?;
            // The model behind the flagship decides which thinking settings
            // it takes with tools: gpt-5.6-terra only "none", gpt-6.1-sol
            // never "none" (live 2026-10-16: every Ask Jelly answer that
            // needed memory failed in production from 10 Oct, when the
            // flagship became 6.1-sol). A refusal of the setting is tried
            // again with the others, and the one that works is kept.
            if resp.status() == reqwest::StatusCode::BAD_REQUEST && body.reasoning_effort.is_some() {
                let text = resp.text().await.unwrap_or_default();
                if !text.contains("reasoning_effort") {
                    let msg = format!("OpenAI returned HTTP 400 Bad Request: {text}");
                    crate::usage::note_reasoning_failure(&msg);
                    return Err(DeliberationError(msg));
                }
                let tried = body.reasoning_effort;
                let mut last = text;
                let mut answered = None;
                for next in EFFORTS_WITH_TOOLS.iter().copied().filter(|e| *e != tried) {
                    body.reasoning_effort = next;
                    let r = send(&body).await.map_err(|e| DeliberationError(format!("failed to reach OpenAI: {}", why(&e))))?;
                    if r.status() == reqwest::StatusCode::BAD_REQUEST {
                        last = r.text().await.unwrap_or_default();
                        if last.contains("reasoning") {
                            continue;
                        }
                        let msg = format!("OpenAI returned HTTP 400 Bad Request: {last}");
                        crate::usage::note_reasoning_failure(&msg);
                        return Err(DeliberationError(msg));
                    }
                    // Kept for the next call with tools; a call without
                    // them was refused something else (ask_decide.rs).
                    if !body.tools.is_empty() {
                        println!("[ask] the model refused thinking setting {tried:?} with tools; {next:?} works, kept");
                        remember_effort_for_tools(next);
                    } else {
                        println!("[ask] the model refused thinking setting {tried:?}; answered at {next:?}");
                    }
                    answered = Some(r);
                    break;
                }
                resp = match answered {
                    Some(r) => r,
                    None => {
                        let msg = format!("OpenAI returned HTTP 400 Bad Request: {last}");
                        crate::usage::note_reasoning_failure(&msg);
                        return Err(DeliberationError(msg));
                    }
                };
            }
            if !resp.status().is_success() {
                let status = resp.status();
                if status == reqwest::StatusCode::UNAUTHORIZED {
                    crate::backend::session_rejected(routed.hosted);
                }
                let text = resp.text().await.unwrap_or_default();
                if let Some(words) = crate::backend::refusal_words(&text) {
                    return Err(DeliberationError(words));
                }
                let msg = format!("OpenAI returned HTTP {status}: {text}");
                crate::usage::note_reasoning_failure(&msg);
                return Err(DeliberationError(msg));
            }
            resp.json::<ChatResponse>().await.map_err(|e| DeliberationError(format!("bad response from OpenAI: {e}")))
        })?;

        let answered = response.model.as_deref().unwrap_or(model);
        if answered != model {
            println!("[reasoning] asked for {model}, answered by {answered} (the proxy's flagship setting)");
        }
        if let Some(u) = &response.usage {
            let cached = u.prompt_tokens_details.as_ref().map_or(0, |d| d.cached_tokens);
            crate::usage::log_cache(purpose, answered, u.prompt_tokens, cached, u.completion_tokens);
            crate::usage::record("cloud", purpose, u.prompt_tokens, cached, u.completion_tokens);
        }
        crate::usage::note_reasoning_success();
        crate::usage::note_last_backend("cloud", answered, purpose);
        let answered = answered.to_string();
        if let Some(u) = &response.usage {
            spent.0 += u.prompt_tokens;
            spent.1 += u.prompt_tokens_details.as_ref().map_or(0, |d| d.cached_tokens);
            spent.2 += u.completion_tokens;
            spent.3 += u.completion_tokens_details.as_ref().map_or(0, |d| d.reasoning_tokens);
        }

        let no_usage = response.usage.is_none();
        let Some(choice) = response.choices.into_iter().next() else {
            return Err(DeliberationError("OpenAI returned no choices".to_string()));
        };
        let calls = choice.message.tool_calls.unwrap_or_default();
        if sink.is_some() {
            let (headers, first) = ROUND_MARKS.with(|m| m.get());
            let ms = |v: Option<u128>| v.map(|v| format!("{v} ms")).unwrap_or_else(|| "-".into());
            crate::db_lock::note_timing(&format!(
                "[ask] round {} ({purpose}) took {} ms, ~{} chars sent, thinking {}: reply began {}, first piece {}; {}",
                round + 1,
                round_started.elapsed().as_millis(),
                sent_chars,
                body.reasoning_effort.unwrap_or("default"),
                ms(headers),
                ms(first),
                if calls.is_empty() { "answered".to_string() } else { format!("asked for {}", calls.iter().map(|c| c.function.name.as_str()).collect::<Vec<_>>().join(", ")) }
            ));
        }
        // A streamed round's usage stays with the relay, which meters it
        // and takes the count out of the stream. A timed run prices it from
        // its size instead (ask_decide_eval.rs), high: about three
        // characters a token, and thinking at its most.
        #[cfg(test)]
        if no_usage {
            let out_chars = choice.message.content.as_deref().map_or(0, str::len) + calls.iter().map(|c| c.function.arguments.len() + c.function.name.len()).sum::<usize>();
            let thought = match body.reasoning_effort {
                Some("low") => 1_000,
                Some("medium") => 3_000,
                Some("high") => 8_000,
                _ => 0,
            };
            crate::usage::record("cloud", purpose, sent_chars as i64 / 3, 0, out_chars as i64 / 3 + thought);
        }
        #[cfg(not(test))]
        let _ = no_usage;
        if calls.is_empty() {
            let text = plain_dashes(choice.message.content.unwrap_or_default().trim());
            // Staging only. The user side is the whole exchange the final
            // answer was written from -- the question plus every tool
            // call and result -- rendered as the ledger shows it.
            if crate::answers::enabled() {
                crate::answers::note(crate::answers::Answer {
                    purpose: purpose.to_string(),
                    at_ms: started_ms,
                    model_asked: model.to_string(),
                    model_answered: answered,
                    system_sha: crate::answers::sha(system),
                    user_prompt: crate::egress::render_messages(&messages[1..]),
                    ok: crate::answers::usable(&text, false),
                    response: text.clone(),
                    prompt_tokens: spent.0,
                    cached_tokens: spent.1,
                    completion_tokens: spent.2,
                    reasoning_tokens: spent.3,
                    latency_ms: started.elapsed().as_millis() as i64,
                    messages_json: serde_json::to_string(&messages[1..]).ok(),
                    tools_sha: Some(crate::answers::sha(&serde_json::Value::Array(tools.clone()).to_string())),
                });
            }
            return Ok(text);
        }

        // The assistant's turn must be echoed back verbatim, tool calls
        // included, or the API rejects the tool results that follow it.
        messages.push(serde_json::json!({
            "role": "assistant",
            "content": choice.message.content,
            "tool_calls": calls.iter().map(|c| serde_json::json!({
                "id": c.id, "type": "function",
                "function": {"name": c.function.name, "arguments": c.function.arguments}
            })).collect::<Vec<_>>(),
        }));
        for call in &calls {
            let args: serde_json::Value = serde_json::from_str(&call.function.arguments).unwrap_or(serde_json::json!({}));
            let result = handler(&call.function.name, &args);
            if stop_now() {
                return Err(DeliberationError(STOPPED_ERROR.to_string()));
            }
            if ABANDON.with(|a| a.get()) {
                return Err(DeliberationError("abandoned: this answer needs to act, and this run may not".to_string()));
            }
            println!("[ask] tool {}({}) -> {} chars", call.function.name, args, result.len());
            messages.push(serde_json::json!({
                "role": "tool", "tool_call_id": call.id, "content": crate::scrub::for_model(&result),
            }));
        }
        let offered = OFFERED.with(|o| std::mem::take(&mut *o.borrow_mut()));
        for t in offered {
            if !tools.iter().any(|have| tool_name(have) == tool_name(&t)) {
                tools.push(t);
            }
        }
        // A round spent only opening tools is not a lookup: it does not
        // count against the rounds the answer has (at most once per group).
        if calls.iter().all(|c| c.function.name == crate::memory_tools::MORE_TOOLS) && opened_rounds < crate::memory_tools::TOOL_GROUPS.len() {
            opened_rounds += 1;
            last += 1;
        }
        round += 1;
    }
    Err(DeliberationError("the model kept asking for more and never answered".to_string()))
}

/// Same shape as `deliberation.rs::generate_with`'s JSON-mode path: a
/// system prompt, a user prompt, JSON-constrained output, one string back.
/// Same `reqwest::Client` + `tauri::async_runtime::block_on` bridge
/// `deliberation.rs` already uses to call Ollama from these sync call
/// sites -- no new HTTP-client dependency, no new async-runtime plumbing.
/// As `generate_json`, without the JSON response constraint -- for
/// prose outputs (the briefing).
/// Jelly's own prose with no em or en dash in it (the
/// dash is the tell of machine-written text). A spaced dash becomes a
/// comma; an en dash between digits becomes a hyphen; any other dash
/// becomes a comma. Only for what Jelly writes itself: words copied from
/// the reader's screen as a quote keep their exact characters, so this
/// never runs on an extraction's quotes.
pub fn plain_dashes(s: &str) -> String {
    if !s.contains(['\u{2014}', '\u{2013}']) {
        return s.to_string();
    }
    let chars: Vec<char> = s.chars().collect();
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c != '\u{2014}' && c != '\u{2013}' {
            out.push(c);
            i += 1;
            continue;
        }
        let tight = i > 0 && !chars[i - 1].is_whitespace() && chars.get(i + 1).is_some_and(|n| !n.is_whitespace());
        let prev = out.trim_end().chars().last();
        let next = chars[i + 1..].iter().find(|n| !n.is_whitespace()).copied();
        if c == '\u{2013}' && tight && prev.is_some_and(|p| p.is_ascii_digit()) && next.is_some_and(|n| n.is_ascii_digit()) {
            out.push('-');
            i += 1;
            continue;
        }
        while out.ends_with(' ') {
            out.pop();
        }
        match prev {
            None => {}
            Some(p) if matches!(p, ',' | ':' | ';' | '.' | '(' | '"') => out.push(' '),
            Some(_) if next.is_some() => out.push_str(", "),
            Some(_) => {}
        }
        i += 1;
        while i < chars.len() && chars[i].is_whitespace() {
            i += 1;
        }
    }
    out
}

/// A tool call's arguments with every string in them through
/// `plain_dashes`: what a tool keeps or sends (a note, a task, a draft) is
/// Jelly's own words, written by the model as arguments, never seen by the
/// answer's own cleaning (a note Jelly wrote in Talk once kept its
/// dashes).
pub fn plain_args(v: &serde_json::Value) -> serde_json::Value {
    match v {
        serde_json::Value::String(s) => serde_json::Value::String(plain_dashes(s)),
        serde_json::Value::Array(a) => serde_json::Value::Array(a.iter().map(plain_args).collect()),
        serde_json::Value::Object(o) => serde_json::Value::Object(o.iter().map(|(k, x)| (k.clone(), plain_args(x))).collect()),
        other => other.clone(),
    }
}

/// A question about a picture (the window on screen, 2026-10-30: WhatsApp
/// shows its accessibility tree only a few rows, so "what's on my screen"
/// is read from a picture of it). `jpeg` is the image's bytes.
pub fn generate_with_image(system: &str, prompt: &str, jpeg: &[u8], purpose: &'static str) -> Result<String, DeliberationError> {
    image_call(system, prompt, jpeg, purpose, false)
}

/// The same, answering in JSON (look and explain's drawing plan).
pub fn generate_json_with_image(system: &str, prompt: &str, jpeg: &[u8], purpose: &'static str) -> Result<String, DeliberationError> {
    image_call(system, prompt, jpeg, purpose, true)
}

fn image_call(system: &str, prompt: &str, jpeg: &[u8], purpose: &'static str, json: bool) -> Result<String, DeliberationError> {
    use base64::Engine;
    if crate::own_engine::chosen().is_some() {
        if outage_for(purpose) {
            return Err(DeliberationError("a simulated outage (self-test)".into()));
        }
        return crate::own_engine::complete_with_image(system, prompt, jpeg, purpose, json);
    }
    let model = model_for(purpose);
    // A timing test asks the same reading of another model or effort.
    #[cfg(test)]
    let model: &'static str = std::env::var("JELLY_TEST_IMAGE_MODEL").ok().map(|m| &*Box::leak(m.into_boxed_str())).unwrap_or(model);
    let key = api_key();
    if outage_for(purpose) {
        return Err(DeliberationError("failed to reach OpenAI: a simulated outage (self-test)".into()));
    }
    let client = reqwest::Client::builder().timeout(deadline_for(purpose)).build().unwrap_or_else(|_| reqwest::Client::new());
    let image = format!("data:image/jpeg;base64,{}", base64::engine::general_purpose::STANDARD.encode(jpeg));
    let mut body = serde_json::json!({
        "model": model,
        "messages": [
            { "role": "system", "content": system },
            { "role": "user", "content": [ { "type": "text", "text": prompt }, { "type": "image_url", "image_url": { "url": image, "detail": "high" } } ] }
        ],
    });
    if let Some(effort) = reasoning_for(purpose) {
        body["reasoning_effort"] = serde_json::json!(effort);
    }
    #[cfg(test)]
    if let Ok(effort) = std::env::var("JELLY_TEST_IMAGE_EFFORT") {
        body["reasoning_effort"] = serde_json::json!(effort);
    }
    if json {
        body["response_format"] = serde_json::json!({ "type": "json_object" });
    }
    let response = crate::rt::block_on(async {
        let routed = crate::backend::route(crate::backend::Endpoint::Chat, OPENAI_URL, key.clone())?;
        crate::egress::note_text(purpose, routed.hosted, "openai", &format!("{system}\n{prompt}\n[a picture of the window on screen]"));
        let resp = client
            .post(&routed.url)
            .bearer_auth(&routed.bearer)
            .header("x-jelly-purpose", wire_purpose(purpose))
            .header("content-type", "application/json").body(crate::prompts::wire(&body, routed.hosted))
            .send()
            .await
            .map_err(|e| DeliberationError(format!("failed to reach OpenAI: {}", why(&e))))?;
        if !resp.status().is_success() {
            let status = resp.status();
            if status == reqwest::StatusCode::UNAUTHORIZED {
                crate::backend::session_rejected(routed.hosted);
            }
            let text = resp.text().await.unwrap_or_default();
            if status == reqwest::StatusCode::TOO_MANY_REQUESTS {
                crate::backend::note_limit_body(&text);
            }
            if let Some(words) = crate::backend::refusal_words(&text) {
                return Err(DeliberationError(words));
            }
            return Err(DeliberationError(format!("OpenAI returned HTTP {status}: {}", text.chars().take(300).collect::<String>())));
        }
        resp.json::<ChatResponse>().await.map_err(|e| DeliberationError(format!("bad response from OpenAI: {e}")))
    })?;
    let answered = response.model.as_deref().unwrap_or(model).to_string();
    if let Some(u) = &response.usage {
        let cached = u.prompt_tokens_details.as_ref().map_or(0, |d| d.cached_tokens);
        crate::usage::log_cache(purpose, &answered, u.prompt_tokens, cached, u.completion_tokens);
        crate::usage::record("cloud", purpose, u.prompt_tokens, cached, u.completion_tokens);
    }
    response
        .choices
        .into_iter()
        .next()
        // A prose answer about a picture is Jelly's own words too.
        .map(|c| {
            let t = c.message.content.unwrap_or_default().trim().to_string();
            if json { t } else { plain_dashes(&t) }
        })
        .filter(|t| !t.is_empty())
        .ok_or_else(|| DeliberationError("OpenAI returned no answer for the picture".to_string()))
}

pub fn generate_text(system: &str, prompt: &str, purpose: &'static str) -> Result<String, DeliberationError> {
    generate_inner(system, prompt, purpose, None)
}

pub fn generate_json(system: &str, prompt: &str, purpose: &'static str) -> Result<String, DeliberationError> {
    generate_inner(system, prompt, purpose, Some(serde_json::json!({ "type": "json_object" })))
}


/// Same call, against a named model. For comparing two models on identical
/// input -- the only way to answer "would the cheap one do" without
/// guessing.
#[cfg(test)]
pub fn generate_json_with_model(
    system: &str,
    prompt: &str,
    purpose: &'static str,
    model: &'static str,
) -> Result<String, DeliberationError> {
    generate_inner_with_model(system, prompt, purpose, Some(serde_json::json!({"type": "json_object"})), model)
}

fn generate_inner(system: &str, prompt: &str, purpose: &'static str, response_format: Option<serde_json::Value>) -> Result<String, DeliberationError> {
    generate_inner_with_model(system, prompt, purpose, response_format, model_for(purpose))
}

fn generate_inner_with_model(
    system: &str,
    prompt: &str,
    purpose: &'static str,
    response_format: Option<serde_json::Value>,
    model: &'static str,
) -> Result<String, DeliberationError> {
    if outage_for(purpose) {
        return Err(DeliberationError("failed to reach OpenAI: a simulated outage (self-test)".into()));
    }
    // A live meeting card with no account and a saved OpenAI key goes
    // straight to it, never in the AI app's one-at-a-time line.
    let card_key = crate::backend::live_card_key(purpose);
    // An AI app on this computer thinks (`own_engine.rs`); it has its own
    // models, so the one named here is not used.
    if card_key.is_none() && crate::own_engine::chosen().is_some() {
        // Background work on their own key when they turned that on
        // (`backend::background_key`), beside the app rather than in its
        // line; should the key fail, the app does it after all.
        if let Some(key) = crate::backend::background_key(purpose) {
            match generate_direct(system, prompt, purpose, response_format.clone(), model, Ok(key)) {
                Ok(text) => return Ok(text),
                Err(e) => println!("[reasoning] {purpose} on their key did not answer ({}); their AI app does it", e.0.chars().take(160).collect::<String>()),
            }
        }
        return crate::own_engine::complete(system, prompt, purpose, response_format.is_some());
    }
    // Not `?` -- route() decides whether a provider key is needed at all.
    // With `?` here, a signed-in reader with no key of their own never
    // reached the proxy: the error fired one line too early.
    generate_direct(system, prompt, purpose, response_format, model, card_key.map(Ok).unwrap_or_else(api_key))
}

/// One chat request straight to the key, or the relay `route` picks.
fn generate_direct(
    system: &str,
    prompt: &str,
    purpose: &'static str,
    response_format: Option<serde_json::Value>,
    model: &'static str,
    key: Result<String, DeliberationError>,
) -> Result<String, DeliberationError> {
    // Bounded for the same reason the local path is (see
    // `deliberation::GENERATE_TIMEOUT`): an unbounded request that never
    // returns leaves its job wedged in `running` and stalls the whole
    // single-slot job queue behind it.
    let client = reqwest::Client::builder()
        .timeout(deadline_for(purpose))
        .build()
        .unwrap_or_else(|_| reqwest::Client::new());
    let prompt_scrubbed = crate::scrub::for_model(prompt);
    let prompt = prompt_scrubbed.as_str();
    let wants_json = response_format.is_some();
    let started_ms = crate::jobs::now_ms() as i64;
    let started = std::time::Instant::now();
    let body = ChatRequest {
        model,
        messages: [ChatMessage { role: "system", content: system }, ChatMessage { role: "user", content: prompt }],
        prompt_cache_key: purpose,
        // Deterministic 0 where allowed; omitted for GPT-5.x/6.x, which only
        // accept their default -- sending 0 there is a hard 400.
        temperature: if supports_temperature(model) { Some(0.0) } else { None },
        response_format,
        reasoning_effort: reasoning_for(purpose),
    };

    let response = crate::rt::block_on(async {
        let routed = crate::backend::route(
            crate::backend::Endpoint::Chat, OPENAI_URL, key.clone())?;
        crate::egress::note_text(purpose, routed.hosted, "openai", &crate::egress::render_simple(system, prompt));
        let send = || {
            client
                .post(&routed.url)
                .bearer_auth(&routed.bearer)
                // Metadata, not content: it is what lets the proxy's dashboard
                // say which purpose the spend came from without seeing any of it.
                .header("x-jelly-purpose", wire_purpose(purpose))
                .header("content-type", "application/json").body(crate::prompts::wire(&body, routed.hosted))
                .send()
        };
        // A request that could not be sent at all is tried once more: the
        // connection, not the model, failed (2026-11-06: bursts of "error
        // sending request" left Talk silent).
        let resp = match send().await {
            Err(e) if !e.is_timeout() && (e.is_connect() || e.is_request()) => {
                println!("[reasoning] {purpose}: {}; trying once more", why(&e));
                send().await
            }
            r => r,
        }
        .map_err(|e| DeliberationError(format!("failed to reach OpenAI: {}", why(&e))))?;

        if !resp.status().is_success() {
            let status = resp.status();
            // A 401 from OUR proxy means the session died, not that the
            // model refused. Drop it so the app reads as signed out rather
            // than quietly failing every call from here on.
            if status == reqwest::StatusCode::UNAUTHORIZED {
                crate::backend::session_rejected(routed.hosted);
            }
            let text = resp.text().await.unwrap_or_default();
            if status == reqwest::StatusCode::TOO_MANY_REQUESTS {
                crate::backend::note_limit_body(&text);
            }
            if let Some(words) = crate::backend::refusal_words(&text) {
                return Err(DeliberationError(words));
            }
            let msg = format!("OpenAI returned HTTP {status}: {text}");
            crate::usage::note_reasoning_failure(&msg);
            return Err(DeliberationError(msg));
        }

        resp.json::<ChatResponse>().await.map_err(|e| DeliberationError(format!("bad response from OpenAI: {e}")))
    })?;

    let answered = response.model.as_deref().unwrap_or(model);
    if answered != model {
        println!("[reasoning] asked for {model}, answered by {answered} (the proxy's flagship setting)");
    }
    if let Some(u) = &response.usage {
        let cached = u.prompt_tokens_details.as_ref().map_or(0, |d| d.cached_tokens);
        crate::usage::log_cache(purpose, answered, u.prompt_tokens, cached, u.completion_tokens);
        crate::usage::record("cloud", purpose, u.prompt_tokens, cached, u.completion_tokens);
    }
    crate::usage::note_reasoning_success();
    crate::usage::note_last_backend("cloud", answered, purpose);
    let answered = answered.to_string();
    let usage = response.usage.as_ref().map(|u| {
        (
            u.prompt_tokens,
            u.prompt_tokens_details.as_ref().map_or(0, |d| d.cached_tokens),
            u.completion_tokens,
            u.completion_tokens_details.as_ref().map_or(0, |d| d.reasoning_tokens),
        )
    });
    let text = response
        .choices
        .into_iter()
        .next()
        .map(|c| c.message.content.unwrap_or_default().trim().to_string())
        .ok_or_else(|| DeliberationError("OpenAI returned no choices".to_string()))?;
    // Prose is Jelly's own words; JSON may carry quotes that must stay exact.
    let text = if wants_json { text } else { plain_dashes(&text) };
    // Staging builds only: the exact exchange is kept.
    if crate::answers::enabled() {
        let (p, c, o, r) = usage.unwrap_or((0, 0, 0, 0));
        crate::answers::note(crate::answers::Answer {
            purpose: purpose.to_string(),
            at_ms: started_ms,
            model_asked: model.to_string(),
            model_answered: answered,
            system_sha: crate::answers::sha(system),
            user_prompt: prompt.to_string(),
            ok: crate::answers::usable(&text, wants_json),
            response: text.clone(),
            prompt_tokens: p,
            cached_tokens: c,
            completion_tokens: o,
            reasoning_tokens: r,
            latency_ms: started.elapsed().as_millis() as i64,
            ..Default::default()
        });
    }
    Ok(text)
}

/// One chat call with exactly these messages -- no system prompt added --
/// to a named model at temperature 0 where the model allows it. For
/// replaying another harness's calls as that harness sends them (BEAM's
/// judge sends its prompt as a lone user message).
#[cfg(test)]
pub fn chat_with_model(
    messages: &[(&str, &str)],
    purpose: &'static str,
    model: &'static str,
    response_format: Option<serde_json::Value>,
    reasoning_effort: &'static str,
) -> Result<String, DeliberationError> {
    let key = api_key();
    let client = reqwest::Client::builder()
        .timeout(crate::deliberation::GENERATE_TIMEOUT)
        .build()
        .unwrap_or_else(|_| reqwest::Client::new());
    // The last pass before anything leaves: every message but ours.
    let messages: Vec<(String, String)> = messages
        .iter()
        .map(|(role, content)| {
            let role: &str = role.as_ref();
            let content: &str = content.as_ref();
            let content = if role == "system" { content.to_string() } else { crate::scrub::for_model(content) };
            (role.to_string(), content)
        })
        .collect();
    let mut body = serde_json::json!({
        "model": model,
        "messages": messages.iter().map(|(role, content)| serde_json::json!({"role": role, "content": content})).collect::<Vec<_>>(),
    });
    if supports_temperature(model) {
        body["temperature"] = serde_json::json!(0.0);
    } else {
        // Reasoning models take an effort instead of a temperature: "none"
        // for a judge, the caller's choice for an answer.
        body["reasoning_effort"] = serde_json::json!(reasoning_effort);
    }
    if let Some(format) = response_format {
        body["response_format"] = format;
    }
    let response = crate::rt::block_on(async {
        let routed = crate::backend::route(crate::backend::Endpoint::Chat, OPENAI_URL, key.clone())?;
        crate::egress::note_text(
            purpose,
            routed.hosted,
            "openai",
            &messages.iter().map(|(role, content)| crate::egress::render_role(role.as_ref(), content.as_ref())).collect::<Vec<_>>().join("\n\n"),
        );
        let resp = client
            .post(&routed.url)
            .bearer_auth(&routed.bearer)
            .header("x-jelly-purpose", wire_purpose(purpose))
            .header("content-type", "application/json").body(crate::prompts::wire(&body, routed.hosted))
            .send()
            .await
            .map_err(|e| DeliberationError(format!("failed to reach OpenAI: {}", why(&e))))?;
        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            if let Some(words) = crate::backend::refusal_words(&text) {
                return Err(DeliberationError(words));
            }
            return Err(DeliberationError(format!("OpenAI returned HTTP {status}: {text}")));
        }
        resp.json::<ChatResponse>().await.map_err(|e| DeliberationError(format!("bad response from OpenAI: {e}")))
    })?;
    let answered = response.model.as_deref().unwrap_or(model);
    if let Some(u) = &response.usage {
        let cached = u.prompt_tokens_details.as_ref().map_or(0, |d| d.cached_tokens);
        crate::usage::log_cache(purpose, answered, u.prompt_tokens, cached, u.completion_tokens);
        crate::usage::record("cloud", purpose, u.prompt_tokens, cached, u.completion_tokens);
    }
    response
        .choices
        .into_iter()
        .next()
        .map(|c| c.message.content.unwrap_or_default().trim().to_string())
        .ok_or_else(|| DeliberationError("OpenAI returned no choices".to_string()))
}

#[cfg(test)]
mod tests {

    /// Nothing the app asks for is a model OpenAI shuts down (2026-11-16:
    /// gpt-5-nano on 11 Dec 2026, gpt-4o-mini-transcribe on 26 Feb 2027).
    #[test]
    fn no_purpose_asks_for_a_shut_down_model() {
        for p in ["classify_mail", "needs_reply", "person_kind", "review", "status_kind", "route", "look_answered", "session_title", "progress_judge", "eval"] {
            let m = model_for(p);
            assert!(!m.starts_with("gpt-5-nano") && !m.starts_with("gpt-5-mini") && m != "gpt-5", "{p} asks for {m}");
        }
        assert_eq!(TRANSCRIBE_MODEL, "gpt-transcribe");
        // gpt-6-luna refuses "minimal".
        for p in ["route", "look_answered"] {
            assert_ne!(reasoning_for(p), Some("minimal"), "{p}");
        }
    }

    #[test]
    fn transcripts_read_from_json_or_plain_text() {
        assert_eq!(transcript_text("{\"text\": \" hello there \", \"languages\": [{\"code\": \"en\"}]}"), "hello there");
        assert_eq!(transcript_text(" plain words \n"), "plain words");
        assert_eq!(language_field("gpt-transcribe"), "languages[]");
        assert_eq!(language_field("gpt-4o-transcribe"), "language");
    }

    /// OpenAI answers with the dated snapshot it resolved an alias to, and
    /// the ledger prices whatever the response called itself. Until
    /// 2026-09-24 no snapshot matched a row, so every one of them was
    /// priced at the flagship fallback -- measured live, a nano session
    /// title billed at $0.0189 instead of $0.0005.
    #[test]
    fn dated_snapshots_price_as_their_base_model() {
        assert_eq!(rates_for_model("gpt-5-nano-2025-08-07"), (0.05, 0.40));
        assert_eq!(rates_for_model("gpt-5-nano"), (0.05, 0.40));
        // gpt-4o is a prefix of gpt-4o-mini: longest match, not first.
        assert_eq!(rates_for_model("gpt-4o-mini-2024-07-18"), (0.15, 0.60));
        assert_eq!(rates_for_model("gpt-4o-2024-11-20"), (2.50, 10.00));
        // A genuinely unknown model still overstates rather than hides.
        assert_eq!(rates_for_model("gpt-9-whatever"), (2.00, 12.00));
        // Only on a `-` boundary: this is not a gpt-4o snapshot.
        assert_eq!(rates_for_model("gpt-4oxide"), (2.00, 12.00));
    }
    use super::*;

    /// Staging and production must route every purpose to the same model.
    /// The only thing that ever made them differ was the economy tier,
    /// and that is now opt-in by environment variable, never by build.
    /// This pins it: nothing about the build enters `model_for`.
    #[test]
    fn an_answers_model_calls_go_out_as_steps_and_nothing_else_is_renamed() {
        assert_eq!(wire_purpose("ask"), "ask_step");
        assert_eq!(wire_purpose("meeting_assist"), "meeting_assist");
        assert_eq!(model_for("ask"), model_for_full("ask"), "the model is still chosen by the real purpose");
    }

    #[test]
    fn routing_is_identical_in_every_build_unless_economy_is_opted_into() {
        const PURPOSES: &[&str] = &[
            "classify_mail", "needs_reply", "person_kind", "review", "status_kind", "session_title",
            "entity_merge", "entity_edges", "extraction", "meeting_summary", "world", "hype", "briefing",
            "verdict", "fact_attribution", "fact_canonical", "episode", "day_narrative", "profile",
            "reconcile", "tastes", "is_broadcast", "resolution", "reply_settles", "mail_resolves",
            "commitment_merge", "ask", "addressed", "intent", "cleanup", "journal", "eval",
            "meeting_commitments", "progress_assistant", "meeting_assist", "meeting_assist_web", "meeting_call_kind",
        ];
        if economy() {
            // A shell with JELLY_ECONOMY=1 set is running this test on
            // purpose; the invariant below is about the default.
            return;
        }
        for p in PURPOSES {
            assert_eq!(model_for(p), model_for_full(p), "{p} must route identically with economy off");
        }
        // The build environment is not consulted on the way: `model_for`
        // and `model_for_full` take only the purpose. (A source-text check
        // for the call was tried here and found itself -- the test is part
        // of the file -- so the signature is the evidence.)
    }

    #[test]
    fn shipped_model_has_explicit_cloud_rates() {
        // The cost dashboard prices off cloud_rates_usd_per_mtok(), matched on
        // MODEL. If MODEL is pinned to a model with no explicit row it silently
        // falls back -- the exact drift that left the dashboard at gpt-4o-mini
        // rates after the terra swap. Force a row to exist for whatever ships.
        const KNOWN: &[&str] = &["gpt-6.1-terra", "gpt-5.6-terra", "gpt-4o-mini", "gpt-4o"];
        assert!(
            KNOWN.contains(&MODEL),
            "openai::MODEL '{MODEL}' has no explicit rate row in cloud_rates_usd_per_mtok -- add one",
        );
        // And the shipped model's rates must be non-zero (never bill/save $0).
        let (i, o) = cloud_rates_usd_per_mtok();
        assert!(i > 0.0 && o > 0.0, "cloud rates must be non-zero");
    }

    #[test]
    fn gpt5_and_gpt6_families_omit_temperature_older_ones_keep_it() {
        // GPT-5.x/6.x hard-400 on any non-default temperature (verified live:
        // "does not support 0 with this model"), so we must omit it.
        assert!(!supports_temperature("gpt-5.6-terra"));
        assert!(!supports_temperature("gpt-5.6-luna"));
        assert!(!supports_temperature("gpt-5"));
        assert!(!supports_temperature("gpt-6-whatever"));
        // Older families still accept our deterministic 0.
        assert!(supports_temperature("gpt-4o-mini"));
        assert!(supports_temperature("gpt-4o"));
        assert!(supports_temperature("gpt-3.5-turbo"));
        // The shipping default must be a temperature-omitting model.
        assert!(!supports_temperature(MODEL), "MODEL must match the temperature rule it ships with");
    }
}

#[cfg(test)]
mod plain_dash_tests {
    /// Look moved to GPT-6.2 Sol (2026-11-18). One small call, to
    /// see the model that answers (the log line names it).
    #[test]
    #[ignore]
    fn live_look_is_answered_by_the_model_it_asks_for() {
        if !super::prime_key_from_settings_for_tests() {
            return;
        }
        let out = super::generate_json("Answer with a JSON object {\"ok\": true} and nothing else.", "Say ok.", "look_pins");
        println!("look_pins answered: {:?}", out.as_ref().map(|s| s.chars().take(80).collect::<String>()).map_err(|e| e.0.chars().take(300).collect::<String>()));
        assert!(out.is_ok());
    }

    /// How long the smallest possible call takes on each model, through
    /// the server (2026-11-19: every Ask Jelly reply waited 5 s).
    #[test]
    #[ignore]
    fn live_how_long_a_tiny_call_takes() {
        if !super::prime_key_from_settings_for_tests() {
            return;
        }
        for purpose in ["ask_plan", "talk_addressee", "ask_plan", "talk_addressee", "ask_plan", "talk_addressee"] {
            let t = std::time::Instant::now();
            let out = super::generate_json("Answer with a JSON object {\"ok\": true} and nothing else.", "Say ok.", purpose);
            println!("=== {purpose} ({}): {} ms {}", super::model_for(purpose), t.elapsed().as_millis(), if out.is_ok() { "ok" } else { "failed" });
        }
    }

    use super::plain_dashes;

    #[test]
    fn dashes_become_commas_hyphens_or_nothing() {
        assert_eq!(plain_dashes("Same as before \u{2014} it's on screen."), "Same as before, it's on screen.");
        assert_eq!(plain_dashes("Ready\u{2014}finally"), "Ready, finally");
        assert_eq!(plain_dashes("Pages 10\u{2013}12 and 3 \u{2013} 4"), "Pages 10-12 and 3, 4");
        assert_eq!(plain_dashes("Note: \u{2014} the rest"), "Note: the rest");
        assert_eq!(plain_dashes("\u{2014} leading and trailing \u{2014}"), "leading and trailing");
        assert_eq!(plain_dashes("kal 11 am"), "kal 11 am");
        // A tool's arguments: every string, however deep, and nothing else.
        let args = serde_json::json!({ "title": "Smart Jelly \u{2014} script", "text": "One \u{2014} it remembers.", "items": ["a \u{2013} b"], "limit": 3, "ref": "note:7079ae84-fecf" });
        assert_eq!(
            super::plain_args(&args),
            serde_json::json!({ "title": "Smart Jelly, script", "text": "One, it remembers.", "items": ["a, b"], "limit": 3, "ref": "note:7079ae84-fecf" })
        );
    }
}


/// Staging self-test only (`@checks-down`): every quick check fails as in
/// an outage, to prove a clear request is still done (2026-11-06).
pub static CHECKS_DOWN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// Staging self-test only (`@all-down`): every model call fails, the
/// reading of their screen included.
pub static ALL_DOWN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

fn outage_for(purpose: &str) -> bool {
    use std::sync::atomic::Ordering::SeqCst;
    ALL_DOWN.load(SeqCst) || (CHECKS_DOWN.load(SeqCst) && deadline_for(purpose) <= std::time::Duration::from_secs(10))
}

/// How long a call may take before it counts as failed. A check that a
/// person is waiting on gets seconds, not the 180 s a background job may
/// take (2026-11-06: the "did they ask to be shown?" check waited 180 s,
/// then refused a clear "draw a black hole"; the addressee check did the
/// same, and Talk went silent).
fn deadline_for(purpose: &str) -> std::time::Duration {
    let secs = match purpose {
        "type_check" | "talk_addressee" | "agent_fit" | "act_check" => 10,
        "screen_read" | "photo_read" => 45,
        "voice_rewrite" | "look_picture_brief" => 20,
        _ => return crate::deliberation::GENERATE_TIMEOUT,
    };
    std::time::Duration::from_secs(secs)
}

/// A request's failure with its causes: "error sending request" alone
/// hid why (2026-11-06: failures inside the app, none from outside it).
fn why(e: &reqwest::Error) -> String {
    let mut s = e.to_string();
    let mut src = std::error::Error::source(e);
    while let Some(x) = src {
        s.push_str(&format!(": {x}"));
        src = x.source();
    }
    if e.is_timeout() {
        s.push_str(" (timed out)");
    }
    s
}

#[cfg(test)]
mod meeting_key_tests {
    use crate::own_ai::{test_mode, ThinksWith};

    /// No account: only the voice key writes a call down in pieces (an
    /// OpenAI or ElevenLabs one); the key that thinks never does, and with
    /// no voice key nothing does (owner, 2026-12-12).
    #[test]
    fn with_no_account_only_the_voice_key_writes_a_meeting_down() {
        use crate::voice_key::VoiceService;
        let _g = crate::backend::test_lock();
        crate::backend::set_session_token(None);
        test_mode(Some(Some(ThinksWith::Claude)));
        crate::backend::set_own_voice_key(None);
        assert!(!super::can_transcribe_meetings(), "no voice key: no notes");
        crate::backend::set_own_openai_key(Some("sk-thinks".into()));
        assert!(!super::can_transcribe_meetings(), "the thinking key is not a voice key");
        let err = super::transcribe_audio_full(vec![0; 64], None, super::TRANSCRIBE_MODEL, None).unwrap_err();
        assert_eq!(err.0, crate::backend::NOTES_NEED_A_KEY);
        for service in [VoiceService::OpenAi, VoiceService::ElevenLabs, VoiceService::FishAudio] {
            crate::backend::set_own_voice_key(Some((service, "k-voice".into())));
            assert!(super::can_transcribe_meetings(), "{service:?}");
        }
        crate::backend::set_own_voice_key(Some((VoiceService::Deepgram, "dg".into())));
        assert!(!super::can_transcribe_meetings(), "Deepgram streams or sends its own pieces");
        crate::backend::set_own_voice_key(None);
        crate::backend::set_own_openai_key(None);
        test_mode(None);
    }
}
