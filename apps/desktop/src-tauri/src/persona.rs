//! Jelly's identity -- how it SOUNDS and how it WORDS things.
//!
//! Adapted from the two patterns people love most in the leading local voice
//! apps: the **voice picker** (VoiceStudio, 21.8k stars) and the **persona ->
//! in-character delivery** pipeline (Voicebox, 52.8k stars, MIT). We word
//! answers in-character in the SAME reasoning pass we already run (no extra
//! call), and drive the voice from the same identity.
//!
//! Three persisted settings, cached here, loaded at startup and updated live
//! from Settings:
//!  - `voice`       -- the Aura-2 voice Jelly speaks with when signed in
//!                     (`agent::VOICES`). One voice for everything said:
//!                     the live conversation, a reminder, the briefing.
//!  - `local_voice` -- the macOS voice used offline, chosen by name.
//!  - `persona`     -- free-form character guidance woven into the answer
//!                     wording.
//!
//! Keeping `persona` STABLE per user matters for prompt caching: it rides in
//! the answer system prefix, so a constant persona still caches (same bytes
//! every call). Nothing per-request goes here.

use std::sync::{Mutex, OnceLock};

#[derive(Default, Clone)]
struct Identity {
    voice: Option<String>,       // Aura-2 voice (signed in)
    local_voice: Option<String>, // a macOS AVSpeechSynthesis voice, chosen by name in Settings
    persona: Option<String>,
}

fn cell() -> &'static Mutex<Identity> {
    static C: OnceLock<Mutex<Identity>> = OnceLock::new();
    C.get_or_init(|| Mutex::new(Identity::default()))
}

fn norm(s: String) -> Option<String> {
    let s = s.trim().to_string();
    (!s.is_empty()).then_some(s)
}

pub fn set_voice(v: Option<String>) {
    cell().lock().unwrap().voice = v.and_then(norm);
}
pub fn set_local_voice(v: Option<String>) {
    cell().lock().unwrap().local_voice = v.and_then(norm);
}

/// The on-device macOS voice chosen in Settings, or None for the system
/// default. Resolved by name in `voice_out::preferred_voice`, which falls
/// back to the default voice rather than to silence if it no longer exists.
pub fn local_voice() -> Option<String> {
    cell().lock().unwrap().local_voice.clone()
}
pub fn set_persona(v: Option<String>) {
    cell().lock().unwrap().persona = v.and_then(norm);
}

/// The chosen cloud voice, as stored. `JELLYSYNC_VOICE` is a dev override.
/// Callers that need a voice Deepgram will actually accept go through
/// `agent::voice_model`, which validates this against the known list --
/// a stored name from an earlier provider must not reach the wire.
pub fn voice() -> Option<String> {
    if let Ok(v) = std::env::var("JELLYSYNC_VOICE") {
        let v = v.trim().to_string();
        if !v.is_empty() {
            return Some(v);
        }
    }
    cell().lock().unwrap().voice.clone()
}

/// The persona clause to append to the answer system prompt so replies are
/// worded in-character -- WITHOUT changing the facts or the strict rules.
/// Empty string when no persona is set, which keeps the default cached prefix
/// byte-identical (so prompt caching is undisturbed for users who never set
/// a persona).
pub fn persona_clause() -> String {
    match cell().lock().unwrap().persona.clone() {
        Some(p) => clause_for(&p),
        None => String::new(),
    }
}

/// The clause for one persona, with its name (see `prompts`).
fn clause_for(p: &str) -> String {
    crate::prompts::named(
        "persona.persona_clause",
        &[("p", p)],
        &format!(
            "\n\nYOUR PERSONA: {p}\nWord your reply in this persona -- its tone, warmth, and phrasing -- but never let the persona change the facts or override the rules above."
        ),
    )
}

/// Every named prompt in this file, for the registry test.
#[cfg(test)]
pub(crate) fn named_prompts() -> Vec<String> {
    vec![clause_for("{p}")]
}
