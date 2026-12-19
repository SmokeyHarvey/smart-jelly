//! The open app's one voice key.
//!
//! Owner, 2026-12-12: "open app uses Deepgram only if a person saves their
//! own key & no need to use apple in built or any in built voice for
//! windows. Keep that off by default unless key added & do not name it
//! deepgram key instead make it a general voice model key where user can
//! add any key of his choice for voice."
//!
//! So: one key, from Deepgram, OpenAI, ElevenLabs or Fish Audio (owner,
//! 2026-12-12: "There is fish audio as well which people can prefer").
//! The person never sees the service's name: it is "your voice AI key"
//! (owner, 2026-12-12: "Do not name the voice key by any brand"). Which
//! service it
//! belongs to is found by asking each service's own API whether it takes
//! the key (the key's shape only decides who is asked first, so a key is
//! sent to as few services as possible). Each service then powers every
//! voice feature on its own, end to end: never two services inside Talk
//! (owner, 2026-11-26: "no combination of Deepgram and OpenAI").
//!
//! Kept in the Keychain (Credential Manager on Windows) as "service:key".

use crate::deliberation::DeliberationError;
use std::future::Future;

const DEEPGRAM_CHECK_URL: &str = "https://api.deepgram.com/v1/projects";
const OPENAI_CHECK_URL: &str = "https://api.openai.com/v1/models";
const ELEVENLABS_CHECK_URL: &str = "https://api.elevenlabs.io/v1/models";
const OPENAI_SPEECH_URL: &str = "https://api.openai.com/v1/audio/speech";
const OPENAI_TRANSCRIBE_URL: &str = "https://api.openai.com/v1/audio/transcriptions";
const ELEVENLABS_SPEECH_URL: &str = "https://api.elevenlabs.io/v1/text-to-speech/";
const ELEVENLABS_TRANSCRIBE_URL: &str = "https://api.elevenlabs.io/v1/speech-to-text";
const FISH_CHECK_URL: &str = "https://api.fish.audio/apikey/self";
const FISH_SPEECH_URL: &str = "https://api.fish.audio/v1/tts";
const FISH_TRANSCRIBE_URL: &str = "https://api.fish.audio/v1/asr";

/// OpenAI's real-time voice: speech in, speech out, its own thinking.
pub const OPENAI_REALTIME_URL: &str = "wss://api.openai.com/v1/realtime?model=gpt-realtime";
/// OpenAI's voice for anything said outside a conversation.
const OPENAI_SPEECH_MODEL: &str = "gpt-4o-mini-tts";
/// What OpenAI's real-time voice writes the person's words down with.
pub const OPENAI_REALTIME_TRANSCRIBE: &str = "gpt-4o-mini-transcribe";
/// ElevenLabs' low-latency voice.
const ELEVENLABS_SPEECH_MODEL: &str = "eleven_flash_v2_5";
/// ElevenLabs' speech to text.
const ELEVENLABS_TRANSCRIBE_MODEL: &str = "scribe_v2";
/// Fish Audio's voice, named in a `model` header.
const FISH_SPEECH_MODEL: &str = "s3-pro";
/// Fish Audio's speech to text (an unknown name quietly falls back to its
/// retiring model, so this is exact).
const FISH_TRANSCRIBE_MODEL: &str = "transcribe-2-pro";
/// Fish Audio's own default voice: no `reference_id` is sent.
pub const FISH_DEFAULT_VOICE: &str = "default";

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum VoiceService {
    Deepgram,
    OpenAi,
    ElevenLabs,
    FishAudio,
}

impl VoiceService {
    pub const ALL: [VoiceService; 4] = [VoiceService::Deepgram, VoiceService::OpenAi, VoiceService::ElevenLabs, VoiceService::FishAudio];

    pub fn id(self) -> &'static str {
        match self {
            VoiceService::Deepgram => "deepgram",
            VoiceService::OpenAi => "openai",
            VoiceService::ElevenLabs => "elevenlabs",
            VoiceService::FishAudio => "fishaudio",
        }
    }

    /// The service's name, for logs only: the person reads "your voice AI
    /// key" (owner, 2026-12-12).
    pub fn name(self) -> &'static str {
        match self {
            VoiceService::Deepgram => "Deepgram",
            VoiceService::OpenAi => "OpenAI",
            VoiceService::ElevenLabs => "ElevenLabs",
            VoiceService::FishAudio => "Fish Audio",
        }
    }

    pub fn parse(word: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|s| s.id() == word.trim())
    }

    /// Whether Talk is one real-time conversation on this service (its own
    /// voice agent), or takes turns: ElevenLabs or Fish Audio hears, the
    /// person's own AI answers, the same service speaks. Fish Audio has no
    /// voice agent that calls Jelly's tools. ElevenLabs' agents need every one of
    /// Jelly's forty-odd tools made as a separate object in the person's
    /// ElevenLabs workspace, and an agent made there too, before a word is
    /// said; that is not done to someone's account behind their back.
    pub fn talks_in_real_time(self) -> bool {
        !matches!(self, VoiceService::ElevenLabs | VoiceService::FishAudio)
    }
}

// ---- keeping it ----------------------------------------------------------------

pub fn encode(service: VoiceService, key: &str) -> String {
    format!("{}:{}", service.id(), key.trim())
}

pub fn decode(stored: &str) -> Option<(VoiceService, String)> {
    let (service, key) = stored.trim().split_once(':')?;
    let key = key.trim();
    (!key.is_empty()).then(|| VoiceService::parse(service).map(|s| (s, key.to_string()))).flatten()
}

/// The saved voice key. A Deepgram key saved before there was one voice key
/// is moved into it, with no account only: signed in, the old item is what
/// the account's own Deepgram row reads, so it is left alone.
pub fn load_saved() -> Option<(VoiceService, String)> {
    let voice = crate::keychain::get_item(crate::keychain::VOICE_KEY_ACCOUNT).as_deref().and_then(decode);
    let old = crate::keychain::get_item(crate::keychain::DEEPGRAM_KEY_ACCOUNT);
    // Signed in, the account's Deepgram row is what counts.
    if !crate::own_ai::server_off() {
        if let Some(old) = old {
            return Some((VoiceService::Deepgram, old));
        }
    }
    if voice.is_some() {
        return voice;
    }
    let old = old?;
    if crate::own_ai::server_off() && crate::keychain::set_item(crate::keychain::VOICE_KEY_ACCOUNT, &encode(VoiceService::Deepgram, &old)).is_ok() {
        crate::keychain::delete_item(crate::keychain::DEEPGRAM_KEY_ACCOUNT);
        println!("[keys] the saved Deepgram key is now the voice key");
    }
    Some((VoiceService::Deepgram, old))
}

pub fn save(service: VoiceService, key: &str) -> Result<(), String> {
    crate::keychain::set_item(crate::keychain::VOICE_KEY_ACCOUNT, &encode(service, key))?;
    // One voice key: the old Deepgram item never comes back over it.
    crate::keychain::delete_item(crate::keychain::DEEPGRAM_KEY_ACCOUNT);
    Ok(())
}

pub fn forget() {
    crate::keychain::delete_item(crate::keychain::VOICE_KEY_ACCOUNT);
    crate::keychain::delete_item(crate::keychain::DEEPGRAM_KEY_ACCOUNT);
}

// ---- which service a key belongs to ----------------------------------------------

/// What one service said about the key.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Probe {
    Accepted,
    Refused,
    Unreachable,
    Failed,
}

pub const KEY_REFUSED: &str = "None of the voice services took that key. Check it and try again.";
pub const KEY_UNCHECKED: &str = "The key couldn't be checked just now. Check your internet and try again.";

/// Who is asked first. The shape only orders the questions, so a key goes
/// to as few services as possible; each service's own answer decides.
pub fn ask_order(key: &str) -> [VoiceService; 4] {
    use VoiceService::*;
    let key = key.trim();
    if key.starts_with("sk-fish-") {
        [FishAudio, OpenAi, ElevenLabs, Deepgram]
    } else if key.starts_with("sk_") {
        [ElevenLabs, OpenAi, FishAudio, Deepgram]
    } else if key.starts_with("sk-") {
        [OpenAi, ElevenLabs, FishAudio, Deepgram]
    } else if key.len() == 40 && key.chars().all(|c| c.is_ascii_hexdigit()) {
        [Deepgram, ElevenLabs, FishAudio, OpenAi]
    } else {
        [Deepgram, FishAudio, OpenAi, ElevenLabs]
    }
}

/// A service's answer to the check. An ElevenLabs key limited to some of
/// its features is refused this one check with "missing_permissions": it is
/// still an ElevenLabs key.
pub fn probe_from_response(service: VoiceService, status: u16, body: &str) -> Probe {
    match status {
        200..=299 => Probe::Accepted,
        401 | 403 if service == VoiceService::ElevenLabs && body.contains("missing_permissions") => Probe::Accepted,
        400 | 401 | 403 | 404 => Probe::Refused,
        _ => Probe::Failed,
    }
}

/// Asks the services in order and stops at the first that takes the key.
pub async fn detect_with<F, Fut>(key: &str, mut ask: F) -> Result<VoiceService, &'static str>
where
    F: FnMut(VoiceService) -> Fut,
    Fut: Future<Output = Probe>,
{
    let mut all_refused = true;
    for service in ask_order(key) {
        match ask(service).await {
            Probe::Accepted => return Ok(service),
            Probe::Refused => {}
            Probe::Unreachable | Probe::Failed => all_refused = false,
        }
    }
    Err(if all_refused { KEY_REFUSED } else { KEY_UNCHECKED })
}

fn check_request(service: VoiceService, key: &str) -> (&'static str, &'static str, String) {
    match service {
        VoiceService::Deepgram => (DEEPGRAM_CHECK_URL, "authorization", format!("Token {key}")),
        VoiceService::OpenAi => (OPENAI_CHECK_URL, "authorization", format!("Bearer {key}")),
        VoiceService::ElevenLabs => (ELEVENLABS_CHECK_URL, "xi-api-key", key.to_string()),
        VoiceService::FishAudio => (FISH_CHECK_URL, "authorization", format!("Bearer {key}")),
    }
}

async fn ask_service(service: VoiceService, key: String) -> Probe {
    let (url, header, value) = check_request(service, &key);
    let Ok(client) = reqwest::Client::builder().timeout(std::time::Duration::from_secs(12)).build() else {
        return Probe::Failed;
    };
    match client.get(url).header(header, value).send().await {
        Ok(resp) => {
            let status = resp.status().as_u16();
            let body: String = resp.text().await.unwrap_or_default().chars().take(400).collect();
            let probe = probe_from_response(service, status, &body);
            println!("[keys] voice key check: {} answered {status}", service.id());
            probe
        }
        Err(e) => {
            println!("[keys] voice key check: {} unreachable ({e})", service.id());
            Probe::Unreachable
        }
    }
}

/// Which service the key belongs to, asked of the services themselves.
pub async fn detect(key: &str) -> Result<VoiceService, &'static str> {
    let key = key.trim().to_string();
    detect_with(&key.clone(), |s| ask_service(s, key.clone())).await
}

// ---- the voices ----------------------------------------------------------------------

/// OpenAI's voices that both its real-time voice and its speech take.
pub const OPENAI_VOICES: &[(&str, &str)] = &[
    ("marin", "Marin, natural"),
    ("cedar", "Cedar, natural"),
    ("coral", "Coral, warm"),
    ("sage", "Sage, calm"),
    ("shimmer", "Shimmer, bright"),
    ("alloy", "Alloy, even"),
    ("ash", "Ash, clear"),
    ("ballad", "Ballad, soft"),
    ("echo", "Echo, steady"),
    ("verse", "Verse, lively"),
];

/// ElevenLabs' ready-made voices, there on every account.
pub const ELEVENLABS_VOICES: &[(&str, &str)] = &[
    ("EXAVITQu4vr4xnSDxMaL", "Sarah, confident"),
    ("cgSgspJ2msm6clMCkdW9", "Jessica, bright"),
    ("FGY2WhTYpPnrIDTdsKH5", "Laura, upbeat"),
    ("Xb7hH8MSUJpSbSDYk0k2", "Alice, clear"),
    ("XrExE9yKIg1WjnnlVkGX", "Matilda, warm"),
    ("pFZP5JQG7iQjIQuC4Bku", "Lily, gentle"),
    ("JBFqnCBsd6RMkjVDRZzb", "George, warm"),
    ("nPczCjzI2devNBz1zQrb", "Brian, deep"),
    ("onwK4e9ZLuTAKqWW03F9", "Daniel, steady"),
    ("cjVigY5qzO86Huf0OWal", "Eric, smooth"),
    ("iP95p4xoKVk53GoZ742B", "Chris, easygoing"),
    ("bIHbv24MWmeRgasZH58o", "Will, relaxed"),
];

/// Fish Audio's own default voice; other voices there are ids from its
/// library that nothing here lists without a request.
pub const FISH_VOICES: &[(&str, &str)] = &[(FISH_DEFAULT_VOICE, "Default voice, natural")];

/// The voices a service speaks with, `None` for Deepgram (its own list in
/// `agent.rs`).
pub fn voices(service: VoiceService) -> Option<&'static [(&'static str, &'static str)]> {
    match service {
        VoiceService::Deepgram => None,
        VoiceService::OpenAi => Some(OPENAI_VOICES),
        VoiceService::ElevenLabs => Some(ELEVENLABS_VOICES),
        VoiceService::FishAudio => Some(FISH_VOICES),
    }
}

// ---- speaking and hearing on OpenAI, ElevenLabs and Fish Audio ----------------------

/// What the ledger and a refusal call the voice key's service: never its
/// name (owner, 2026-12-12: "Do not name the voice key by any brand").
const VOICE_WORD: &str = "voice";
const VOICE_REFUSED: &str = "your voice AI key was refused";

/// The request that says `text` in `voice`: URL, headers and body, with raw
/// 24 kHz 16-bit mono PCM back, the same as Deepgram's, so the same player
/// plays it.
pub fn speech_request(service: VoiceService, key: &str, text: &str, voice: &str) -> Option<(String, Vec<(&'static str, String)>, serde_json::Value)> {
    match service {
        VoiceService::Deepgram => None,
        VoiceService::OpenAi => Some((
            OPENAI_SPEECH_URL.to_string(),
            vec![("authorization", format!("Bearer {key}"))],
            serde_json::json!({ "model": OPENAI_SPEECH_MODEL, "voice": voice, "input": text, "response_format": "pcm" }),
        )),
        VoiceService::ElevenLabs => Some((
            format!("{ELEVENLABS_SPEECH_URL}{voice}?output_format=pcm_24000"),
            vec![("xi-api-key", key.to_string())],
            serde_json::json!({ "text": text, "model_id": ELEVENLABS_SPEECH_MODEL }),
        )),
        VoiceService::FishAudio => {
            let mut body = serde_json::json!({ "text": text, "format": "pcm", "sample_rate": 24000, "latency": "balanced" });
            if voice != FISH_DEFAULT_VOICE && !voice.trim().is_empty() {
                body["reference_id"] = serde_json::json!(voice);
            }
            Some((FISH_SPEECH_URL.to_string(), vec![("authorization", format!("Bearer {key}")), ("model", FISH_SPEECH_MODEL.to_string())], body))
        }
    }
}

/// Says `text` on OpenAI, ElevenLabs or Fish Audio: PCM16 at 24 kHz. Each
/// is asked a sentence or so at a time (`agent::speak_worker`, whose first
/// piece is one short sentence), so the voice starts without waiting for
/// the whole answer.
pub fn fetch_speech(service: VoiceService, key: &str, text: &str, voice: &str) -> Result<Vec<u8>, DeliberationError> {
    let (url, headers, body) = speech_request(service, key, text, voice).ok_or_else(|| DeliberationError("not this service".into()))?;
    crate::egress::note_text("speak", false, VOICE_WORD, text);
    crate::rt::block_on(async move {
        let client = reqwest::Client::builder().timeout(std::time::Duration::from_secs(30)).build().map_err(|e| DeliberationError(e.to_string()))?;
        let mut req = client.post(&url).json(&body);
        for (name, value) in headers {
            req = req.header(name, value);
        }
        let resp = req.send().await.map_err(|e| DeliberationError(format!("failed to reach the voice: {e}")))?;
        let status = resp.status();
        if !status.is_success() {
            let snippet: String = resp.text().await.unwrap_or_default().chars().take(200).collect();
            if status.as_u16() == 401 {
                crate::backend::note_own_key_refused(VOICE_WORD, VOICE_REFUSED);
            }
            return Err(DeliberationError(format!("voice returned HTTP {status}: {snippet}")));
        }
        Ok(resp.bytes().await.map_err(|e| DeliberationError(format!("bad audio response: {e}")))?.to_vec())
    })
}

/// The words out of ElevenLabs' or OpenAI's speech-to-text answer.
pub fn transcript_of(body: &str) -> String {
    serde_json::from_str::<serde_json::Value>(body)
        .ok()
        .and_then(|v| v.get("text").and_then(|t| t.as_str()).map(str::to_string))
        .unwrap_or_default()
        .trim()
        .to_string()
}

/// Writes down a WAV recording on OpenAI, ElevenLabs or Fish Audio. `language` is an
/// ISO-639-1 hint; `context` the end of what came before (OpenAI only).
pub fn transcribe(service: VoiceService, key: &str, wav: Vec<u8>, language: Option<&str>, model: Option<&str>, context: Option<&str>) -> Result<String, DeliberationError> {
    let seconds = wav.len() as f64 / (16_000.0 * 2.0);
    let part = reqwest::multipart::Part::bytes(wav).file_name("audio.wav").mime_str("audio/wav").map_err(|e| DeliberationError(format!("bad audio part: {e}")))?;
    let mut file_field = "file";
    let mut extra: Option<(&'static str, String)> = None;
    let (url, header, value, mut form) = match service {
        VoiceService::Deepgram => return Err(DeliberationError("not this service".into())),
        VoiceService::OpenAi => {
            let model = model.unwrap_or(crate::openai::TRANSCRIBE_MODEL).to_string();
            let mut form = reqwest::multipart::Form::new().text("model", model.clone()).text("response_format", "json");
            if let Some(ctx) = context {
                let tail: String = ctx.chars().rev().take(400).collect::<Vec<_>>().into_iter().rev().collect();
                form = form.text("prompt", tail);
            }
            if let Some(lang) = language {
                form = form.text(if model.starts_with("gpt-transcribe") { "languages[]" } else { "language" }, lang.to_string());
            }
            (OPENAI_TRANSCRIBE_URL, "authorization", format!("Bearer {key}"), form)
        }
        VoiceService::ElevenLabs => {
            let mut form = reqwest::multipart::Form::new().text("model_id", ELEVENLABS_TRANSCRIBE_MODEL);
            if let Some(lang) = language {
                form = form.text("language_code", lang.to_string());
            }
            (ELEVENLABS_TRANSCRIBE_URL, "xi-api-key", key.to_string(), form)
        }
        VoiceService::FishAudio => {
            file_field = "audio";
            extra = Some(("model", FISH_TRANSCRIBE_MODEL.to_string()));
            let mut form = reqwest::multipart::Form::new().text("ignore_timestamps", "true");
            if let Some(lang) = language {
                form = form.text("language", lang.to_string());
            }
            (FISH_TRANSCRIBE_URL, "authorization", format!("Bearer {key}"), form)
        }
    };
    form = form.part(file_field, part);
    crate::egress::note_audio("transcribe", false, VOICE_WORD, seconds, "A recording sent to be written down.");
    crate::rt::block_on(async move {
        let client = reqwest::Client::builder().timeout(crate::deliberation::GENERATE_TIMEOUT).build().map_err(|e| DeliberationError(e.to_string()))?;
        let mut req = client.post(url).header(header, value).multipart(form);
        if let Some((name, v)) = extra {
            req = req.header(name, v);
        }
        let resp = req.send().await.map_err(|e| DeliberationError(format!("failed to reach the voice service: {e}")))?;
        let status = resp.status();
        let body = resp.text().await.unwrap_or_default();
        if !status.is_success() {
            if status.as_u16() == 401 {
                crate::backend::note_own_key_refused(VOICE_WORD, VOICE_REFUSED);
            }
            return Err(DeliberationError(format!("transcription returned HTTP {status}: {}", body.chars().take(300).collect::<String>())));
        }
        Ok(transcript_of(&body))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use VoiceService::*;

    fn run<F: Future>(f: F) -> F::Output {
        tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(f)
    }

    /// Stubbed answers: the service that takes the key is the answer, and
    /// nobody after it is asked.
    #[test]
    fn the_service_that_takes_the_key_is_the_one_it_belongs_to() {
        for (key, takes, want_asked) in [
            ("sk_abc123elevenlabs", ElevenLabs, vec![ElevenLabs]),
            ("sk-proj-abc", OpenAi, vec![OpenAi]),
            ("sk-fish-abc", FishAudio, vec![FishAudio]),
            ("0123456789abcdef0123456789abcdef01234567", Deepgram, vec![Deepgram]),
            // The shape is only who is asked first: a key that looks like
            // OpenAI's but is Deepgram's is still found.
            ("sk-looks-like-openai", Deepgram, vec![OpenAi, ElevenLabs, FishAudio, Deepgram]),
            ("plainkey", ElevenLabs, vec![Deepgram, FishAudio, OpenAi, ElevenLabs]),
            ("plainkey", FishAudio, vec![Deepgram, FishAudio]),
        ] {
            let mut asked = Vec::new();
            let got = run(detect_with(key, |s| {
                asked.push(s);
                async move { if s == takes { Probe::Accepted } else { Probe::Refused } }
            }));
            assert_eq!(got, Ok(takes), "{key}");
            assert_eq!(asked, want_asked, "{key}");
        }
    }

    #[test]
    fn a_key_nobody_takes_is_refused_and_an_outage_is_not_called_a_bad_key() {
        assert_eq!(run(detect_with("x", |_| async { Probe::Refused })), Err(KEY_REFUSED));
        let mut n = 0;
        let got = run(detect_with("x", |_| {
            n += 1;
            async move { if n == 2 { Probe::Unreachable } else { Probe::Refused } }
        }));
        assert_eq!(got, Err(KEY_UNCHECKED));
        assert_eq!(run(detect_with("x", |_| async { Probe::Failed })), Err(KEY_UNCHECKED));
    }

    #[test]
    fn answers_are_read_per_service() {
        assert_eq!(probe_from_response(OpenAi, 200, ""), Probe::Accepted);
        assert_eq!(probe_from_response(OpenAi, 401, "{\"error\":\"invalid_api_key\"}"), Probe::Refused);
        assert_eq!(probe_from_response(Deepgram, 403, ""), Probe::Refused);
        assert_eq!(probe_from_response(ElevenLabs, 401, "{\"detail\":{\"status\":\"missing_permissions\"}}"), Probe::Accepted);
        assert_eq!(probe_from_response(OpenAi, 401, "missing_permissions"), Probe::Refused, "only ElevenLabs says that of a real key");
        assert_eq!(probe_from_response(ElevenLabs, 500, ""), Probe::Failed);
        assert_eq!(probe_from_response(Deepgram, 429, ""), Probe::Failed);
        // Fish Audio answers a bad key with 401.
        assert_eq!(probe_from_response(FishAudio, 401, "{\"status\":401,\"message\":\"Invalid token\"}"), Probe::Refused);
        assert_eq!(probe_from_response(FishAudio, 200, "{\"_id\":\"k\"}"), Probe::Accepted);
    }

    #[test]
    fn the_key_is_kept_with_its_service() {
        for s in VoiceService::ALL {
            assert_eq!(decode(&encode(s, " k-1 ")), Some((s, "k-1".to_string())));
            assert_eq!(VoiceService::parse(s.id()), Some(s));
        }
        assert_eq!(decode("nonsense"), None);
        assert_eq!(decode("deepgram:"), None);
        assert_eq!(decode("other:k"), None);
    }

    #[test]
    fn a_saved_deepgram_key_becomes_the_voice_key_with_no_account() {
        let _g = crate::backend::test_lock();
        crate::own_ai::test_mode(Some(Some(crate::own_ai::ThinksWith::Claude)));
        crate::backend::set_session_token(None);
        forget();
        crate::keychain::set_item(crate::keychain::DEEPGRAM_KEY_ACCOUNT, "dg-old").unwrap();
        assert_eq!(load_saved(), Some((Deepgram, "dg-old".to_string())));
        assert_eq!(crate::keychain::get_item(crate::keychain::VOICE_KEY_ACCOUNT).as_deref(), Some("deepgram:dg-old"));
        assert!(crate::keychain::get_item(crate::keychain::DEEPGRAM_KEY_ACCOUNT).is_none());
        save(ElevenLabs, "sk_new").unwrap();
        assert_eq!(load_saved(), Some((ElevenLabs, "sk_new".to_string())));
        forget();
        assert_eq!(load_saved(), None);
        crate::own_ai::test_mode(None);
    }

    #[test]
    fn each_service_speaks_raw_pcm_at_the_players_rate() {
        let (url, h, body) = speech_request(OpenAi, "sk-1", "Hi.", "marin").unwrap();
        assert!(url.ends_with("/v1/audio/speech") && h == vec![("authorization", "Bearer sk-1".to_string())]);
        assert_eq!((body["response_format"].as_str(), body["voice"].as_str()), (Some("pcm"), Some("marin")));
        let (url, h, body) = speech_request(ElevenLabs, "sk_1", "Hi.", "EXAVITQu4vr4xnSDxMaL").unwrap();
        assert!(url.ends_with("/EXAVITQu4vr4xnSDxMaL?output_format=pcm_24000"), "{url}");
        assert_eq!((h, body["text"].as_str()), (vec![("xi-api-key", "sk_1".to_string())], Some("Hi.")));
        // Fish Audio: its model in a header, raw PCM at the player's rate, and
        // its own default voice when none is picked.
        let (url, h, body) = speech_request(FishAudio, "sk-fish-1", "Hi.", FISH_DEFAULT_VOICE).unwrap();
        assert!(url.ends_with("/v1/tts"), "{url}");
        assert!(h.contains(&("authorization", "Bearer sk-fish-1".to_string())) && h.iter().any(|(n, _)| *n == "model"));
        assert_eq!((body["format"].as_str(), body["sample_rate"].as_i64()), (Some("pcm"), Some(24000)));
        assert!(body.get("reference_id").is_none());
        let (_, _, body) = speech_request(FishAudio, "sk-fish-1", "Hi.", "voice-123").unwrap();
        assert_eq!(body["reference_id"], "voice-123");
        assert_eq!(voices(FishAudio).unwrap()[0].0, FISH_DEFAULT_VOICE);
        assert!(speech_request(Deepgram, "k", "Hi.", "x").is_none());
        assert_eq!(transcript_of("{\"text\":\" hello \",\"words\":[]}"), "hello");
        for (_, label) in OPENAI_VOICES.iter().chain(ELEVENLABS_VOICES).chain(FISH_VOICES) {
            assert!(!label.contains('\u{2014}') && !label.contains('\u{2013}'), "{label}");
        }
        assert!(!ElevenLabs.talks_in_real_time() && !FishAudio.talks_in_real_time() && OpenAi.talks_in_real_time() && Deepgram.talks_in_real_time());
        for s in [KEY_REFUSED, KEY_UNCHECKED] {
            assert!(!s.contains('\u{2014}') && !s.contains('\u{2013}'), "{s}");
        }
    }
}
